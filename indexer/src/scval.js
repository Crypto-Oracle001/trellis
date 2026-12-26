// Minimal ScVal XDR helpers — just enough to index Trellis events by
// (event symbol, agreement_id) without pulling in @stellar/stellar-sdk.
//
// Every Trellis event publishes topics `(Symbol, BytesN<32>)` (see
// contracts/trellis_core/src/events.rs), so the indexer only ever needs to
// decode an scvSymbol and an scvBytes. Payloads (`value.xdr`) are stored
// verbatim and decoded by the frontend, which already ships the SDK.
//
// In addition, a few common payload fields (amount, milestone_id) are
// decoded into nullable columns during ingest so the indexer can filter and
// aggregate on them. Those helpers below decode an ScVal map/struct and
// return null when the field is absent or the payload cannot be decoded.

const SCV_U32 = 4
const SCV_I32 = 5
const SCV_U64 = 6
const SCV_I64 = 7
const SCV_U128 = 10
const SCV_I128 = 11
const SCV_BYTES = 13
const SCV_SYMBOL = 15
const SCV_MAP = 17

function readVarOpaque(buf, discriminant) {
  if (buf.length < 8 || buf.readInt32BE(0) !== discriminant) return null
  const len = buf.readUInt32BE(4)
  if (buf.length < 8 + len) return null
  return buf.subarray(8, 8 + len)
}

/** Decodes a base64 scvSymbol topic, or returns null for any other ScVal. */
export function decodeSymbol(base64) {
  try {
    const bytes = readVarOpaque(Buffer.from(base64, 'base64'), SCV_SYMBOL)
    return bytes ? bytes.toString('utf8') : null
  } catch {
    return null
  }
}

/** Decodes a base64 scvBytes topic to lowercase hex, or returns null. */
export function decodeBytesHex(base64) {
  try {
    const bytes = readVarOpaque(Buffer.from(base64, 'base64'), SCV_BYTES)
    return bytes ? bytes.toString('hex') : null
  } catch {
    return null
  }
}

// ---------------------------------------------------------------------------
// ScVal decoding for payload fields
// ---------------------------------------------------------------------------

/**
 * Reads a single ScVal from `buf` starting at `offset`.
 * Returns `{ value, next }` where `value` is a JS value for the supported
 * scalar types (or `undefined` for unsupported ones), or null on failure.
 */
function readScVal(buf, offset) {
  if (offset + 4 > buf.length) return null
  const discriminant = buf.readInt32BE(offset)
  let pos = offset + 4

  switch (discriminant) {
    case SCV_U32: {
      if (pos + 4 > buf.length) return null
      return { value: buf.readUInt32BE(pos), next: pos + 4 }
    }
    case SCV_I32: {
      if (pos + 4 > buf.length) return null
      return { value: buf.readInt32BE(pos), next: pos + 4 }
    }
    case SCV_U64: {
      if (pos + 8 > buf.length) return null
      return { value: buf.readBigUInt64BE(pos), next: pos + 8 }
    }
    case SCV_I64: {
      if (pos + 8 > buf.length) return null
      return { value: buf.readBigInt64BE(pos), next: pos + 8 }
    }
    case SCV_U128: {
      if (pos + 16 > buf.length) return null
      const hi = buf.readBigUInt64BE(pos)
      const lo = buf.readBigUInt64BE(pos + 8)
      return { value: (hi << 64n) | lo, next: pos + 16 }
    }
    case SCV_I128: {
      if (pos + 16 > buf.length) return null
      const hi = buf.readBigInt64BE(pos)
      const lo = buf.readBigUInt64BE(pos + 8)
      return { value: (hi << 64n) | lo, next: pos + 16 }
    }
    case SCV_SYMBOL:
    case SCV_BYTES: {
      if (pos + 4 > buf.length) return null
      const len = buf.readUInt32BE(pos)
      pos += 4
      if (pos + len > buf.length) return null
      const bytes = buf.subarray(pos, pos + len)
      const value = discriminant === SCV_SYMBOL ? bytes.toString('utf8') : bytes
      return { value, next: pos + len }
    }
    case SCV_MAP: {
      if (pos + 4 > buf.length) return null
      const count = buf.readUInt32BE(pos)
      pos += 4
      const entries = []
      for (let i = 0; i < count; i++) {
        const key = readScVal(buf, pos)
        if (!key) return null
        pos = key.next
        const val = readScVal(buf, pos)
        if (!val) return null
        pos = val.next
        entries.push([key.value, val.value])
      }
      return { value: entries, next: pos }
    }
    default:
      // Unsupported ScVal type: we cannot know its encoded length, so bail.
      return null
  }
}

/**
 * Decodes a base64 ScVal map/struct into a plain object keyed by the
 * stringified map keys. Returns null if the payload is not a map or cannot
 * be decoded.
 */
export function decodeMap(base64) {
  try {
    const buf = Buffer.from(base64, 'base64')
    if (buf.length < 4 || buf.readInt32BE(0) !== SCV_MAP) return null
    const parsed = readScVal(buf, 0)
    if (!parsed || !Array.isArray(parsed.value)) return null
    const out = {}
    for (const [key, value] of parsed.value) {
      if (typeof key === 'string') out[key] = value
    }
    return out
  } catch {
    return null
  }
}

function toBigInt(value) {
  if (typeof value === 'bigint') return value
  if (typeof value === 'number' && Number.isInteger(value)) return BigInt(value)
  return null
}

/**
 * Decodes the `amount` field from a base64 ScVal map/struct payload.
 * Supports u64/i64/u128/i128. Returns a BigInt, or null when the field is
 * absent or the payload cannot be decoded.
 */
export function decodeAmount(base64) {
  const map = decodeMap(base64)
  if (!map) return null
  return toBigInt(map.amount)
}

/**
 * Decodes the `milestone_id` field from a base64 ScVal map/struct payload.
 * Supports u32/u64 (and i32/i64). Returns a Number, or null when the field is
 * absent or the payload cannot be decoded.
 */
export function decodeMilestoneId(base64) {
  const map = decodeMap(base64)
  if (!map) return null
  const value = toBigInt(map.milestone_id)
  if (value === null) return null
  if (value < 0n || value > BigInt(Number.MAX_SAFE_INTEGER)) return null
  return Number(value)
}
</｜｜DSML｜｜ parameter>
</｜｜DSML｜｜ invoke>
</｜｜DSML｜｜ calls>
