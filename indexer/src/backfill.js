'use strict';

const path = require('path');

const { EventStore } = require('./eventStore');
const { normalizeEvent } = require('./ingest');

function parseArgs(argv) {
  const args = {};
  for (let i = 0; i < argv.length; i++) {
    const token = argv[i];
    if (!token.startsWith('--')) continue;
    const key = token.slice(2);
    const next = argv[i + 1];
    if (next === undefined || next.startsWith('--')) {
      args[key] = true;
    } else {
      args[key] = next;
      i++;
    }
  }
  return args;
}

function usage() {
  return [
    'Usage: npm run backfill -- --rpc <url> --from <ledger> --to <ledger> [--contract <id>] [--db <path>]',
    '',
    'Options:',
    '  --rpc       Soroban RPC URL (default: RPC_URL env)',
    '  --from      First ledger to backfill (inclusive)',
    '  --to        Last ledger to backfill (inclusive)',
    '  --contract  Contract ID to filter events (default: CONTRACT_ID env)',
    '  --db        SQLite database path (default: DB_PATH env or ./indexer.db)',
    '  --page-size Events per RPC page (default: 100)',
  ].join('\n');
}

function toInt(value, name) {
  const n = Number(value);
  if (!Number.isInteger(n) || n < 0) {
    throw new Error(`Invalid --${name} value: ${value}`);
  }
  return n;
}

async function rpcCall(rpcUrl, method, params) {
  const res = await fetch(rpcUrl, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }),
  });
  if (!res.ok) {
    throw new Error(`RPC ${method} failed: HTTP ${res.status}`);
  }
  const body = await res.json();
  if (body.error) {
    throw new Error(`RPC ${method} error: ${body.error.message || JSON.stringify(body.error)}`);
  }
  return body.result;
}

async function fetchEventsPage(rpcUrl, contractId, startLedger, endLedger, limit, cursor) {
  const params = {
    startLedger,
    endLedger,
    limit,
    filters: contractId ? [{ type: 'contract', contractIds: [contractId] }] : [],
  };
  if (cursor) params.cursor = cursor;
  const result = await rpcCall(rpcUrl, 'getEvents', params);
  return {
    events: (result && result.events) || [],
    cursor: result && result.cursor,
    latestLedger: result && result.latestLedger,
  };
}

async function backfill({ rpcUrl, fromLedger, toLedger, contractId, dbPath, pageSize }) {
  const store = new EventStore(dbPath);
  await store.init();

  let cursor;
  let inserted = 0;
  let skipped = 0;
  let startLedger = fromLedger;

  try {
    while (startLedger <= toLedger) {
      const page = await fetchEventsPage(
        rpcUrl,
        contractId,
        startLedger,
        toLedger,
        pageSize,
        cursor,
      );

      if (page.events.length === 0) break;

      let maxLedger = startLedger;
      for (const raw of page.events) {
        const event = normalizeEvent(raw);
        const ledger = Number(event.ledger);
        if (Number.isFinite(ledger) && ledger > maxLedger) maxLedger = ledger;

        const result = await store.insertEvent(event);
        if (result && result.inserted) inserted++;
        else skipped++;
      }

      if (page.cursor) {
        cursor = page.cursor;
      } else {
        cursor = undefined;
      }

      if (page.events.length < pageSize) break;

      // Advance past the last ledger seen to avoid re-fetching the same page
      // when the RPC does not return a cursor.
      if (!cursor) {
        if (maxLedger <= startLedger) break;
        startLedger = maxLedger + 1;
      }
    }

    await store.setMeta('last_gap', null);
    await store.setMeta('last_gap_cleared_at', new Date().toISOString());
  } finally {
    await store.close();
  }

  return { inserted, skipped };
}

async function main() {
  const args = parseArgs(process.argv.slice(2));

  if (args.help || args.h) {
    console.log(usage());
    return;
  }

  const rpcUrl = args.rpc || process.env.RPC_URL;
  const contractId = args.contract || process.env.CONTRACT_ID || null;
  const dbPath = args.db || process.env.DB_PATH || path.join(process.cwd(), 'indexer.db');
  const pageSize = args['page-size'] ? toInt(args['page-size'], 'page-size') : 100;

  if (!rpcUrl) {
    console.error('Error: --rpc <url> is required (or set RPC_URL)');
    console.error(usage());
    process.exitCode = 1;
    return;
  }
  if (args.from === undefined || args.to === undefined) {
    console.error('Error: --from and --to are required');
    console.error(usage());
    process.exitCode = 1;
    return;
  }

  const fromLedger = toInt(args.from, 'from');
  const toLedger = toInt(args.to, 'to');
  if (fromLedger > toLedger) {
    console.error('Error: --from must be <= --to');
    process.exitCode = 1;
    return;
  }

  console.log(
    `Backfilling ledgers ${fromLedger}..${toLedger} from ${rpcUrl} into ${dbPath}` +
      (contractId ? ` (contract ${contractId})` : ''),
  );

  const { inserted, skipped } = await backfill({
    rpcUrl,
    fromLedger,
    toLedger,
    contractId,
    dbPath,
    pageSize,
  });

  console.log(`Backfill complete: ${inserted} inserted, ${skipped} already present.`);
  console.log('Cleared last_gap meta key.');
}

if (require.main === module) {
  main().catch((err) => {
    console.error('Backfill failed:', err && err.message ? err.message : err);
    process.exitCode = 1;
  });
}

module.exports = { backfill, parseArgs, fetchEventsPage };