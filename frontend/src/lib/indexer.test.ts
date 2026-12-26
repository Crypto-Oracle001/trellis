import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { http, HttpResponse } from 'msw'
import { setupServer } from 'msw/node'
import { openIndexerStream, fetchIndexedEvents } from './indexer'
import * as config from './config'

// Mock the config module
vi.mock('./config', () => ({
  getIndexerUrl: vi.fn(),
}))

const mockGetIndexerUrl = vi.mocked(config.getIndexerUrl)

describe('openIndexerStream', () => {
  let mockEventSource: {
    addEventListener: ReturnType<typeof vi.fn>
    close: ReturnType<typeof vi.fn>
    readyState: number
    onopen: (() => void) | null
    onerror: (() => void) | null
  }
  let eventSourceConstructor: ReturnType<typeof vi.fn>

  beforeEach(() => {
    vi.useFakeTimers()
    mockEventSource = {
      addEventListener: vi.fn(),
      close: vi.fn(),
      readyState: 0,
      onopen: null,
      onerror: null,
    }
    eventSourceConstructor = vi.fn(() => mockEventSource)
    // @ts-expect-error - Mocking global EventSource
    global.EventSource = eventSourceConstructor
  })

  afterEach(() => {
    vi.useRealTimers()
    vi.clearAllMocks()
  })

  it('calls onUnavailable immediately when indexer URL is not configured', () => {
    mockGetIndexerUrl.mockReturnValue(null)
    const onUnavailable = vi.fn()
    const handlers = { event1: vi.fn() }

    const cleanup = openIndexerStream('/stream', handlers, onUnavailable)

    expect(onUnavailable).toHaveBeenCalledTimes(1)
    expect(eventSourceConstructor).not.toHaveBeenCalled()
    cleanup()
  })

  it('calls onUnavailable when EventSource is undefined', () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    // @ts-expect-error - Simulating browser without EventSource
    global.EventSource = undefined
    const onUnavailable = vi.fn()
    const handlers = { event1: vi.fn() }

    const cleanup = openIndexerStream('/stream', handlers, onUnavailable)

    expect(onUnavailable).toHaveBeenCalledTimes(1)
    cleanup()
  })

  it('opens an EventSource with the correct URL', () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const onUnavailable = vi.fn()
    const handlers = { event1: vi.fn() }

    const cleanup = openIndexerStream('/stream', handlers, onUnavailable)

    expect(eventSourceConstructor).toHaveBeenCalledWith('http://indexer.local/stream')
    cleanup()
  })

  it('registers event handlers for each handler in the map', () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const onUnavailable = vi.fn()
    const handler1 = vi.fn()
    const handler2 = vi.fn()
    const handlers = { event1: handler1, event2: handler2 }

    const cleanup = openIndexerStream('/stream', handlers, onUnavailable)

    expect(mockEventSource.addEventListener).toHaveBeenCalledWith('event1', expect.any(Function))
    expect(mockEventSource.addEventListener).toHaveBeenCalledWith('event2', expect.any(Function))
    cleanup()
  })

  it('clears the timeout and does not call onUnavailable when stream opens successfully', () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const onUnavailable = vi.fn()
    const handlers = { event1: vi.fn() }

    openIndexerStream('/stream', handlers, onUnavailable)

    // Simulate successful open
    mockEventSource.onopen?.()

    vi.advanceTimersByTime(10_000)
    expect(onUnavailable).not.toHaveBeenCalled()
  })

  it('calls onUnavailable after timeout if stream does not open', () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const onUnavailable = vi.fn()
    const handlers = { event1: vi.fn() }
    const consoleWarnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})

    openIndexerStream('/stream', handlers, onUnavailable)

    expect(onUnavailable).not.toHaveBeenCalled()

    vi.advanceTimersByTime(5_000)

    expect(onUnavailable).toHaveBeenCalledTimes(1)
    expect(mockEventSource.close).toHaveBeenCalled()
    expect(consoleWarnSpy).toHaveBeenCalledWith(
      expect.stringContaining('relay unavailable'),
    )

    consoleWarnSpy.mockRestore()
  })

  it('calls onUnavailable when EventSource fires error with CLOSED state', () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const onUnavailable = vi.fn()
    const handlers = { event1: vi.fn() }
    const consoleWarnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})

    openIndexerStream('/stream', handlers, onUnavailable)

    mockEventSource.readyState = 2 // EventSource.CLOSED
    mockEventSource.onerror?.()

    expect(onUnavailable).toHaveBeenCalledTimes(1)
    expect(mockEventSource.close).toHaveBeenCalled()
    consoleWarnSpy.mockRestore()
  })

  it('restarts timeout on error when EventSource is retrying', () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const onUnavailable = vi.fn()
    const handlers = { event1: vi.fn() }

    openIndexerStream('/stream', handlers, onUnavailable)

    // Simulate error but not closed (EventSource will retry)
    mockEventSource.readyState = 1 // EventSource.OPEN or CONNECTING
    mockEventSource.onerror?.()

    expect(onUnavailable).not.toHaveBeenCalled()

    // Advance to new timeout
    vi.advanceTimersByTime(5_000)
    expect(onUnavailable).toHaveBeenCalledTimes(1)
  })

  it('dispatches parsed JSON payload to the correct handler', () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const onUnavailable = vi.fn()
    const handler1 = vi.fn()
    const handlers = { milestone: handler1 }

    openIndexerStream('/stream', handlers, onUnavailable)

    const addEventListenerCall = mockEventSource.addEventListener.mock.calls.find(
      (call) => call[0] === 'milestone',
    )
    expect(addEventListenerCall).toBeDefined()

    const eventHandler = addEventListenerCall![1] as (event: MessageEvent) => void
    const mockEvent = { data: JSON.stringify({ id: 1, status: 'approved' }) } as MessageEvent

    eventHandler(mockEvent)

    expect(handler1).toHaveBeenCalledWith({ id: 1, status: 'approved' })
  })

  it('logs error and does not throw when payload is invalid JSON', () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const onUnavailable = vi.fn()
    const handler1 = vi.fn()
    const handlers = { milestone: handler1 }
    const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})

    openIndexerStream('/stream', handlers, onUnavailable)

    const addEventListenerCall = mockEventSource.addEventListener.mock.calls.find(
      (call) => call[0] === 'milestone',
    )
    const eventHandler = addEventListenerCall![1] as (event: MessageEvent) => void
    const mockEvent = { data: 'invalid json{' } as MessageEvent

    expect(() => eventHandler(mockEvent)).not.toThrow()
    expect(consoleErrorSpy).toHaveBeenCalledWith(
      expect.stringContaining('bad "milestone" payload'),
      expect.any(Error),
    )
    expect(handler1).not.toHaveBeenCalled()

    consoleErrorSpy.mockRestore()
  })

  it('closes the EventSource and clears timeout when cleanup is called', () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const onUnavailable = vi.fn()
    const handlers = { event1: vi.fn() }

    const cleanup = openIndexerStream('/stream', handlers, onUnavailable)
    cleanup()

    expect(mockEventSource.close).toHaveBeenCalledTimes(1)

    // Timeout should not fire after cleanup
    vi.advanceTimersByTime(10_000)
    expect(onUnavailable).not.toHaveBeenCalled()
  })

  it('does not call onUnavailable multiple times if already given up', () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const onUnavailable = vi.fn()
    const handlers = { event1: vi.fn() }

    openIndexerStream('/stream', handlers, onUnavailable)

    // Trigger give up via timeout
    vi.advanceTimersByTime(5_000)
    expect(onUnavailable).toHaveBeenCalledTimes(1)

    // Try to trigger error after already closed
    mockEventSource.readyState = 2
    mockEventSource.onerror?.()

    expect(onUnavailable).toHaveBeenCalledTimes(1) // Should still be 1
  })
})

describe('fetchIndexedEvents', () => {
  const server = setupServer()

  beforeEach(() => {
    server.listen({ onUnhandledRequest: 'error' })
  })

  afterEach(() => {
    server.resetHandlers()
    server.close()
    vi.clearAllMocks()
  })

  it('fetches events from the indexer API', async () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const agreementId = 'abc123'
    const mockEvents = [{ type: 'created' }, { type: 'approved' }]

    server.use(
      http.get('http://indexer.local/events', ({ request }) => {
        const url = new URL(request.url)
        expect(url.searchParams.get('agreementId')).toBe(agreementId)
        return HttpResponse.json({ events: mockEvents })
      }),
    )

    const controller = new AbortController()
    const result = await fetchIndexedEvents(agreementId, controller.signal)

    expect(result).toEqual(mockEvents)
  })

  it('returns empty array when events field is missing', async () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const agreementId = 'abc123'

    server.use(
      http.get('http://indexer.local/events', () => {
        return HttpResponse.json({})
      }),
    )

    const controller = new AbortController()
    const result = await fetchIndexedEvents(agreementId, controller.signal)

    expect(result).toEqual([])
  })

  it('throws error when indexer URL is not set', async () => {
    mockGetIndexerUrl.mockReturnValue(null)
    const controller = new AbortController()

    await expect(fetchIndexedEvents('abc123', controller.signal)).rejects.toThrow(
      'VITE_INDEXER_URL is not set',
    )
  })

  it('throws error when HTTP request fails', async () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')

    server.use(
      http.get('http://indexer.local/events', () => {
        return new HttpResponse(null, { status: 500 })
      }),
    )

    const controller = new AbortController()

    await expect(fetchIndexedEvents('abc123', controller.signal)).rejects.toThrow(
      'Indexer HTTP 500',
    )
  })

  it('properly encodes the agreementId in the query parameter', async () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const agreementId = 'abc/123+special chars'

    server.use(
      http.get('http://indexer.local/events', ({ request }) => {
        const url = new URL(request.url)
        expect(url.searchParams.get('agreementId')).toBe(agreementId)
        return HttpResponse.json({ events: [] })
      }),
    )

    const controller = new AbortController()
    await fetchIndexedEvents(agreementId, controller.signal)
  })

  it('respects the abort signal', async () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const controller = new AbortController()

    server.use(
      http.get('http://indexer.local/events', async () => {
        await new Promise((resolve) => setTimeout(resolve, 100))
        return HttpResponse.json({ events: [] })
      }),
    )

    const promise = fetchIndexedEvents('abc123', controller.signal)
    controller.abort()

    await expect(promise).rejects.toThrow()
  })

  it('follows the paging cursor until it is exhausted and returns the full history', async () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const agreementId = 'abc123'
    const page1 = [{ id: 1 }, { id: 2 }]
    const page2 = [{ id: 3 }, { id: 4 }]
    const page3 = [{ id: 5 }]
    const requestedCursors: Array<string | null> = []

    server.use(
      http.get('http://indexer.local/events', ({ request }) => {
        const url = new URL(request.url)
        expect(url.searchParams.get('agreementId')).toBe(agreementId)
        const cursor = url.searchParams.get('cursor')
        requestedCursors.push(cursor)

        if (cursor === null) {
          return HttpResponse.json({ events: page1, cursor: 'page-2' })
        }
        if (cursor === 'page-2') {
          return HttpResponse.json({ events: page2, cursor: 'page-3' })
        }
        if (cursor === 'page-3') {
          return HttpResponse.json({ events: page3 })
        }
        return HttpResponse.json({ events: [] })
      }),
    )

    const controller = new AbortController()
    const result = await fetchIndexedEvents(agreementId, controller.signal)

    expect(result).toEqual([...page1, ...page2, ...page3])
    expect(requestedCursors).toEqual([null, 'page-2', 'page-3'])
  })

  it('returns a single page when no cursor is present', async () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const mockEvents = [{ id: 1 }, { id: 2 }]
    let requestCount = 0

    server.use(
      http.get('http://indexer.local/events', () => {
        requestCount += 1
        return HttpResponse.json({ events: mockEvents })
      }),
    )

    const controller = new AbortController()
    const result = await fetchIndexedEvents('abc123', controller.signal)

    expect(result).toEqual(mockEvents)
    expect(requestCount).toBe(1)
  })

  it('stops paging when the abort signal fires between pages', async () => {
    mockGetIndexerUrl.mockReturnValue('http://indexer.local')
    const controller = new AbortController()
    let requestCount = 0

    server.use(
      http.get('http://indexer.local/events', async ({ request }) => {
        requestCount += 1
        const url = new URL(request.url)
        if (url.searchParams.get('cursor') === null) {
          return HttpResponse.json({ events: [{ id: 1 }], cursor: 'page-2' })
        }
        await new Promise((resolve) => setTimeout(resolve, 100))
        return HttpResponse.json({ events: [{ id: 2 }] })
      }),
    )

    const promise = fetchIndexedEvents('abc123', controller.signal)
    // Abort once the first page has been requested
    await new Promise((resolve) => setTimeout(resolve, 10))
    controller.abort()

    await expect(promise).rejects.toThrow()
    expect(requestCount).toBeLessThanOrEqual(2)
  })
})
