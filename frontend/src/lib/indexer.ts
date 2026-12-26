/**
 * Client for the Trellis indexer/relay service (indexer/ at the repo root).
 *
 * The relay polls Soroban RPC once server-side and fans updates out over
 * Server-Sent Events, and its SQLite store keeps history past the RPC node's
 * retention window. Hooks use it when VITE_INDEXER_URL is set and fall back
 * to polling RPC directly whenever it is unset or unreachable.
 */

import { getIndexerUrl } from './config'

/** How long to wait for the stream to (re)open before giving up on the relay. */
const CONNECT_TIMEOUT_MS = 5_000

export type StreamHandlers = Record<string, (data: unknown) => void>

/**
 * Opens an SSE stream on the indexer and dispatches each named event to its
 * handler with the parsed JSON payload.
 *
 * `onUnavailable` fires at most once, when the relay is not configured, the
 * browser has no EventSource, or the stream fails to open (or re-open after a
 * drop) within CONNECT_TIMEOUT_MS. The caller should switch to direct RPC
 * polling at that point. Returns a cleanup function that closes the stream.
 */
export function openIndexerStream(
  path: string,
  handlers: StreamHandlers,
  onUnavailable: () => void,
): () => void {
  const baseUrl = getIndexerUrl()
  if (!baseUrl || typeof EventSource === 'undefined') {
    onUnavailable()
    return () => {}
  }

  let closed = false
  const source = new EventSource(`${baseUrl}${path}`)

  const giveUp = () => {
    if (closed) return
    closed = true
    clearTimeout(connectTimer)
    source.close()
    console.warn(`[indexer] relay unavailable at ${baseUrl}; falling back to direct RPC polling`)
    onUnavailable()
  }

  let connectTimer = setTimeout(giveUp, CONNECT_TIMEOUT_MS)

  source.onopen = () => clearTimeout(connectTimer)
  source.onerror = () => {
    if (source.readyState === EventSource.CLOSED) {
      giveUp()
      return
    }
    // EventSource retries on its own; give it one window to reconnect.
    clearTimeout(connectTimer)
    connectTimer = setTimeout(giveUp, CONNECT_TIMEOUT_MS)
  }

  for (const [name, handler] of Object.entries(handlers)) {
    source.addEventListener(name, (e) => {
      try {
        handler(JSON.parse((e as MessageEvent<string>).data))
      } catch (err) {
        console.error(`[indexer] bad "${name}" payload:`, err)
      }
    })
  }

  return () => {
    closed = true
    clearTimeout(connectTimer)
    source.close()
  }
}

/** Shape of a single page returned by the indexer's `/events` query API. */
interface IndexedEventsPage {
  events?: unknown[]
  /** Opaque cursor to pass back to fetch the next page, if more history exists. */
  cursor?: string | null
  /** Alternative cursor field used by some indexer builds. */
  nextCursor?: string | null
  /** Ledger-based cursor used by some indexer builds. */
  beforeLedger?: number | string | null
}

/** Hard cap on pages fetched, as a last-resort guard against runaway paging. */
const MAX_EVENT_PAGES = 1_000

/**
 * Fetches stored history for one agreement from the indexer's query API,
 * following the paging cursor until the indexer reports no more pages.
 */
export async function fetchIndexedEvents(
  agreementId: string,
  signal: AbortSignal,
): Promise<unknown[]> {
  const baseUrl = getIndexerUrl()
  if (!baseUrl) throw new Error('VITE_INDEXER_URL is not set')

  const allEvents: unknown[] = []
  const seenCursors = new Set<string>()
  let cursor: string | null = null

  for (let page = 0; page < MAX_EVENT_PAGES; page++) {
    if (signal.aborted) throw new DOMException('Aborted', 'AbortError')

    const params = new URLSearchParams({ agreementId })
    if (cursor !== null) params.set('cursor', cursor)

    const response = await fetch(`${baseUrl}/events?${params.toString()}`, { signal })
    if (!response.ok) throw new Error(`Indexer HTTP ${response.status}`)

    const json = (await response.json()) as IndexedEventsPage
    const events = json.events ?? []
    allEvents.push(...events)

    const nextCursor =
      json.cursor ?? json.nextCursor ?? (json.beforeLedger != null ? String(json.beforeLedger) : null)

    // Stop when the indexer signals the end of history, returns an empty page,
    // or repeats a cursor we have already followed (guards against loops).
    if (!nextCursor || events.length === 0 || seenCursors.has(nextCursor)) break
    seenCursors.add(nextCursor)
    cursor = nextCursor
  }

  return allEvents
}
