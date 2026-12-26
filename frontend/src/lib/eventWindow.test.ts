import { afterEach, describe, expect, it, vi } from 'vitest'
import { RPC_URL } from './config'
import {
  EVENT_LOOKBACK_LEDGERS,
  RETENTION_WINDOW_MESSAGE,
  getRecentStartLedger,
  isRetentionWindowError,
} from './eventWindow'

function mockFetch(response: Response | Error) {
  const fetchMock = vi.fn(() =>
    response instanceof Error ? Promise.reject(response) : Promise.resolve(response),
  )
  vi.stubGlobal('fetch', fetchMock)
  return fetchMock
}

describe('getRecentStartLedger', () => {
  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('posts a getLatestLedger request to the RPC url', async () => {
    const fetchMock = mockFetch(Response.json({ result: { sequence: 500_000 } }))

    await getRecentStartLedger()

    expect(fetchMock).toHaveBeenCalledTimes(1)
    const [url, init] = fetchMock.mock.calls[0] as unknown as [string, RequestInit]
    expect(url).toBe(RPC_URL)
    expect(init.method).toBe('POST')
    expect(init.headers).toEqual({ 'Content-Type': 'application/json' })
    expect(JSON.parse(init.body as string)).toEqual({
      jsonrpc: '2.0',
      id: 1,
      method: 'getLatestLedger',
    })
  })

  it('forwards the abort signal to fetch', async () => {
    const fetchMock = mockFetch(Response.json({ result: { sequence: 500_000 } }))
    const controller = new AbortController()

    await getRecentStartLedger(controller.signal)

    const [, init] = fetchMock.mock.calls[0] as unknown as [string, RequestInit]
    expect(init.signal).toBe(controller.signal)
  })

  it('subtracts the lookback window from the latest ledger', async () => {
    mockFetch(Response.json({ result: { sequence: 500_000 } }))

    await expect(getRecentStartLedger()).resolves.toBe(500_000 - EVENT_LOOKBACK_LEDGERS)
  })

  it('clamps to ledger 1 when the chain is younger than the lookback window', async () => {
    mockFetch(Response.json({ result: { sequence: 42 } }))

    await expect(getRecentStartLedger()).resolves.toBe(1)
  })

  it('clamps to ledger 1 when the latest ledger equals the lookback window', async () => {
    mockFetch(Response.json({ result: { sequence: EVENT_LOOKBACK_LEDGERS } }))

    await expect(getRecentStartLedger()).resolves.toBe(1)
  })

  it('throws on a non-ok HTTP response', async () => {
    mockFetch(new Response('nope', { status: 503 }))

    await expect(getRecentStartLedger()).rejects.toThrow('RPC HTTP 503')
  })

  it('throws the RPC error message when the response carries an error', async () => {
    mockFetch(Response.json({ error: { code: -32600, message: 'bad request' } }))

    await expect(getRecentStartLedger()).rejects.toThrow('bad request')
  })

  it('throws when the result has no sequence', async () => {
    mockFetch(Response.json({ result: {} }))

    await expect(getRecentStartLedger()).rejects.toThrow(
      'RPC getLatestLedger returned no ledger sequence',
    )
  })

  it('throws when the sequence is not a finite number', async () => {
    mockFetch(Response.json({ result: { sequence: 'not-a-number' } }))

    await expect(getRecentStartLedger()).rejects.toThrow(
      'RPC getLatestLedger returned no ledger sequence',
    )
  })

  it('throws when the sequence is below 1', async () => {
    mockFetch(Response.json({ result: { sequence: 0 } }))

    await expect(getRecentStartLedger()).rejects.toThrow(
      'RPC getLatestLedger returned no ledger sequence',
    )
  })

  it('propagates fetch rejections', async () => {
    mockFetch(new Error('network down'))

    await expect(getRecentStartLedger()).rejects.toThrow('network down')
  })
})

describe('isRetentionWindowError', () => {
  it('matches the "startLedger must be between" provider message', () => {
    expect(
      isRetentionWindowError(
        'startLedger must be between the oldest ledger: 100 and the latest ledger: 200',
      ),
    ).toBe(true)
  })

  it('matches messages mentioning the oldest ledger', () => {
    expect(isRetentionWindowError('requested ledger is older than the oldest ledger')).toBe(true)
  })

  it('is case-insensitive', () => {
    expect(isRetentionWindowError('OLDEST LEDGER is 100')).toBe(true)
  })

  it('does not match unrelated errors', () => {
    expect(isRetentionWindowError('RPC HTTP 500')).toBe(false)
    expect(isRetentionWindowError('')).toBe(false)
  })
})

describe('constants', () => {
  it('exposes the lookback window and retention message', () => {
    expect(EVENT_LOOKBACK_LEDGERS).toBe(100_000)
    expect(RETENTION_WINDOW_MESSAGE).toMatch(/no longer retains events/)
  })
})
