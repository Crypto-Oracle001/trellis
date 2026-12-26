import { afterEach, describe, expect, it, vi } from 'vitest'
import { createAbortSignalWithTimeout } from './abort'

describe('createAbortSignalWithTimeout', () => {
  afterEach(() => {
    vi.useRealTimers()
    vi.restoreAllMocks()
  })

  it('returns a signal that is not aborted before the timeout elapses', () => {
    vi.useFakeTimers()

    const signal = createAbortSignalWithTimeout(1_000)

    expect(signal.aborted).toBe(false)
    vi.advanceTimersByTime(999)
    expect(signal.aborted).toBe(false)
  })

  it('aborts the signal once the timeout elapses', () => {
    vi.useFakeTimers()

    const signal = createAbortSignalWithTimeout(1_000)

    vi.advanceTimersByTime(1_000)
    expect(signal.aborted).toBe(true)
  })

  it('aborts immediately for a zero timeout', () => {
    vi.useFakeTimers()

    const signal = createAbortSignalWithTimeout(0)

    vi.advanceTimersByTime(0)
    expect(signal.aborted).toBe(true)
  })

  it('falls back to AbortController when AbortSignal.timeout is unavailable', () => {
    vi.useFakeTimers()
    const original = AbortSignal.timeout
    // Simulate an older browser without AbortSignal.timeout.
    Object.defineProperty(AbortSignal, 'timeout', { value: undefined, configurable: true })

    try {
      const signal = createAbortSignalWithTimeout(500)

      expect(signal.aborted).toBe(false)
      vi.advanceTimersByTime(500)
      expect(signal.aborted).toBe(true)
    } finally {
      Object.defineProperty(AbortSignal, 'timeout', { value: original, configurable: true })
    }
  })

  it('falls back when the native AbortSignal.timeout throws', () => {
    vi.useFakeTimers()
    vi.spyOn(AbortSignal, 'timeout').mockImplementation(() => {
      throw new RangeError('unsupported')
    })

    const signal = createAbortSignalWithTimeout(250)

    expect(signal.aborted).toBe(false)
    vi.advanceTimersByTime(250)
    expect(signal.aborted).toBe(true)
  })

  it('exposes the fallback timeout handle for cleanup', () => {
    vi.useFakeTimers()
    const original = AbortSignal.timeout
    Object.defineProperty(AbortSignal, 'timeout', { value: undefined, configurable: true })

    try {
      const signal = createAbortSignalWithTimeout(100) as AbortSignal & {
        _timeoutId?: ReturnType<typeof setTimeout>
      }

      expect(signal._timeoutId).toBeDefined()
      clearTimeout(signal._timeoutId)
      vi.advanceTimersByTime(1_000)
      expect(signal.aborted).toBe(false)
    } finally {
      Object.defineProperty(AbortSignal, 'timeout', { value: original, configurable: true })
    }
  })
})
