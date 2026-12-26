import { mkdirSync } from 'node:fs'
import { dirname } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { scValToNative, xdr } from '@stellar/stellar-sdk'

// Event symbols counted by /stats. The contract emits the prefixed `trls_*`
// names; the bare names are accepted too so stats stay correct against a
// contract instance deployed before the prefix was introduced.
const CREATED_SYMBOLS = ['trls_crte', 'created']
const LOCKED_SYMBOLS = ['trls_lckd', 'locked']

/**
 * Decodes the common payload fields (`milestone_id`, `amount`) out of a raw
 * event `value_xdr`. Returns nulls when the payload is missing or cannot be
 * decoded, so ingest never fails on an unexpected shape.
 */
export function decodePayload(valueXdr) {
  if (!valueXdr) return { milestoneId: null, amount: null }
  try {
    const native = scValToNative(xdr.ScVal.fromXDR(valueXdr, 'base64'))
    if (!native || typeof native !== 'object') return { milestoneId: null, amount: null }
    const milestoneRaw = native.milestone_id ?? native.milestoneId ?? null
    const amountRaw = native.amount ?? null
    const milestoneId =
      milestoneRaw === null || milestoneRaw === undefined ? null : String(milestoneRaw)
    let amount = null
    if (amountRaw !== null && amountRaw !== undefined) {
      const asNumber = typeof amountRaw === 'bigint' ? Number(amountRaw) : Number(amountRaw)
      amount = Number.isFinite(asNumber) ? asNumber : null
    }
    return { milestoneId, amount }
  } catch {
    return { milestoneId: null, amount: null }
  }
}

/**
 * SQLite-backed event store. Events are keyed by the RPC event `id`, which is
 * globally unique and stable, so re-ingesting an overlapping page is a no-op.
 */
export class EventStore {
  constructor(path) {
    if (path !== ':memory:') mkdirSync(dirname(path), { recursive: true })
    this.db = new DatabaseSync(path)
    this.db.exec(`
      PRAGMA journal_mode = WAL;
      CREATE TABLE IF NOT EXISTS events (
        id               TEXT PRIMARY KEY,
        ledger           INTEGER NOT NULL,
        ledger_closed_at TEXT,
        tx_hash          TEXT,
        contract_id      TEXT NOT NULL,
        event_type       TEXT,
        agreement_id     TEXT,
        topic_json       TEXT NOT NULL,
        value_xdr        TEXT,
        milestone_id     TEXT,
        amount           REAL
      );
      CREATE INDEX IF NOT EXISTS events_agreement ON events (agreement_id, ledger);
      CREATE INDEX IF NOT EXISTS events_type ON events (event_type);
      CREATE TABLE IF NOT EXISTS agreement_parties (
        address      TEXT NOT NULL,
        agreement_id TEXT NOT NULL,
        PRIMARY KEY (address, agreement_id)
      );
      CREATE INDEX IF NOT EXISTS agreement_parties_address ON agreement_parties (address);
      CREATE TABLE IF NOT EXISTS meta (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
      );
    `)

    this.migrate()

    this.insertStmt = this.db.prepare(`
      INSERT OR IGNORE INTO events
        (id, ledger, ledger_closed_at, tx_hash, contract_id, event_type, agreement_id, topic_json, value_xdr, milestone_id, amount)
      VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
    `)
    this.insertPartyStmt = this.db.prepare(
      'INSERT OR IGNORE INTO agreement_parties (address, agreement_id) VALUES (?, ?)',
    )
    this.getMetaStmt = this.db.prepare('SELECT value FROM meta WHERE key = ?')
    this.setMetaStmt = this.db.prepare(
      'INSERT INTO meta (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value',
    )
    this.deleteMetaStmt = this.db.prepare('DELETE FROM meta WHERE key = ?')
  }

  /**
   * Idempotent schema migration: adds the decoded payload columns when they
   * are missing and backfills them for rows stored before they existed.
   */
  migrate() {
    const columns = new Set(
      this.db.prepare('PRAGMA table_info(events)').all().map((c) => c.name),
    )
    if (!columns.has('milestone_id')) {
      this.db.exec('ALTER TABLE events ADD COLUMN milestone_id TEXT')
    }
    if (!columns.has('amount')) {
      this.db.exec('ALTER TABLE events ADD COLUMN amount REAL')
    }
    this.db.exec(
      'CREATE INDEX IF NOT EXISTS events_milestone ON events (milestone_id)',
    )

    const pending = this.db
      .prepare(
        'SELECT id, value_xdr FROM events WHERE milestone_id IS NULL AND amount IS NULL AND value_xdr IS NOT NULL',
      )
      .all()
    if (pending.length === 0) return

    const update = this.db.prepare(
      'UPDATE events SET milestone_id = ?, amount = ? WHERE id = ?',
    )
    this.db.exec('BEGIN')
    try {
      for (const row of pending) {
        const { milestoneId, amount } = decodePayload(row.value_xdr)
        if (milestoneId === null && amount === null) continue
        update.run(milestoneId, amount, row.id)
      }
      this.db.exec('COMMIT')
    } catch (err) {
      this.db.exec('ROLLBACK')
      throw err
    }
  }

  /** Inserts events and returns only the ones that were not already stored. */
  insertMany(events) {
    const inserted = []
    this.db.exec('BEGIN')
    try {
      for (const e of events) {
        const decoded =
          e.milestoneId !== undefined || e.amount !== undefined
            ? { milestoneId: e.milestoneId ?? null, amount: e.amount ?? null }
            : decodePayload(e.valueXdr)
        const { changes } = this.insertStmt.run(
          e.id,
          e.ledger,
          e.ledgerClosedAt ?? null,
          e.txHash ?? null,
          e.contractId,
          e.eventType ?? null,
          e.agreementId ?? null,
          JSON.stringify(e.topic ?? []),
          e.valueXdr ?? null,
          decoded.milestoneId,
          decoded.amount,
        )
        if (changes > 0) {
          inserted.push(e)
          if (
            e.agreementId &&
            CREATED_SYMBOLS.includes(e.eventType) &&
            (e.payer || e.payee)
          ) {
            for (const address of [e.payer, e.payee]) {
              if (address) this.insertPartyStmt.run(address, e.agreementId)
            }
          }
        }
      }
      this.db.exec('COMMIT')
    } catch (err) {
      this.db.exec('ROLLBACK')
      throw err
    }
    return inserted
  }

  /** Events for one agreement, newest first, in the RPC `getEvents` shape. */
  eventsForAgreement(agreementId, { limit = 500, beforeLedger } = {}) {
    const rows = beforeLedger
      ? this.db
          .prepare(
            'SELECT * FROM events WHERE agreement_id = ? AND ledger < ? ORDER BY ledger DESC, id DESC LIMIT ?',
          )
          .all(agreementId, beforeLedger, limit)
      : this.db
          .prepare('SELECT * FROM events WHERE agreement_id = ? ORDER BY ledger DESC, id DESC LIMIT ?')
          .all(agreementId, limit)
    return rows.map(toRpcShape)
  }

  /** Agreement IDs for one party address, newest first. */
  agreementsForAddress(address) {
    const rows = this.db
      .prepare(
        `SELECT ap.agreement_id AS agreement_id
           FROM agreement_parties ap
           LEFT JOIN (
             SELECT agreement_id, MAX(ledger) AS latest_ledger
               FROM events
              GROUP BY agreement_id
           ) ev ON ev.agreement_id = ap.agreement_id
          WHERE ap.address = ?
          ORDER BY ev.latest_ledger DESC, ap.agreement_id DESC`,
      )
      .all(address)
    return rows.map((r) => r.agreement_id)
  }

  stats() {
    const count = (symbols) =>
      this.db
        .prepare(`SELECT COUNT(*) AS n FROM events WHERE event_type IN (${symbols.map(() => '?').join(',')})`)
        .get(...symbols).n
    const { latest } = this.db.prepare('SELECT MAX(ledger) AS latest FROM events').get()
    const { total } = this.db
      .prepare(
        `SELECT COALESCE(SUM(amount), 0) AS total FROM events WHERE event_type IN (${LOCKED_SYMBOLS.map(() => '?').join(',')})`,
      )
      .get(...LOCKED_SYMBOLS)
    return {
      agreements: count(CREATED_SYMBOLS),
      milestonesLocked: count(LOCKED_SYMBOLS),
      latestIndexedLedger: latest ?? null,
      totalLockedAmount: total ?? 0,
    }
  }

  getMeta(key) {
    return this.getMetaStmt.get(key)?.value ?? null
  }

  setMeta(key, value) {
    this.setMetaStmt.run(key, String(value))
  }

  deleteMeta(key) {
    this.deleteMetaStmt.run(key)
  }

  /** Clears the recorded gap marker once the missing ledgers are backfilled. */
  clearGap() {
    this.deleteMeta('last_gap')
  }
}

/**
 * Converts a stored row back to the shape Soroban RPC returns from
 * `getEvents`, so the frontend can parse indexer and RPC results with the
 * same code path.
 */
export function toRpcShape(row) {
  const shape = {
    id: row.id,
    ledger: row.ledger,
    ledgerClosedAt: row.ledger_closed_at,
    txHash: row.tx_hash,
    contractId: row.contract_id,
    topic: JSON.parse(row.topic_json),
    value: { xdr: row.value_xdr },
  }
  if (row.payer != null) shape.payer = row.payer
  if (row.payee != null) shape.payee = row.payee
  return shape
}
