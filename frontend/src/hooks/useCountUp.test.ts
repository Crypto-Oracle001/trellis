import { act, renderHook } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useCountUp } from './useCountUp'

describe('useCountUp', () => {
  beforeEach(() => {
    vi.useFakeTimers()
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('returns the initial target value immediately', () => {
    const { result } = renderHook(() => useCountUp(100))
    expect(result.current).toBe(100)
  })

  it('animates towards a new target value over the given duration', () => {
    const { result, rerender } = renderHook(
      ({ value }: { value: number }) => useCountUp(value, { duration: 1000 }),
      { initialProps: { value: 0 } },
    )

    expect(result.current).toBe(0)

    rerender({ value: 100 })

    act(() => {
      vi.advanceTimersByTime(500)
    })
    expect(result.current).toBeGreaterThan(0)
    expect(result.current).toBeLessThan(100)

    act(() => {
      vi.advanceTimersByTime(1000)
    })
    expect(result.current).toBe(100)
  })

  it('snaps to the target when the change is below minThreshold', () => {
    const { result, rerender } = renderHook(
      ({ value }: { value: number }) => useCountUp(value, { minThreshold: 5 }),
      { initialProps: { value: 10 } },
    )

    rerender({ value: 12 })

    expect(result.current).toBe(12)
  })

  it('clamps invalid and out-of-range targets', () => {
    const { result: nan } = renderHook(() => useCountUp(Number.NaN))
    expect(nan.current).toBe(0)

    const { result: negative } = renderHook(() => useCountUp(-50))
    expect(negative.current).toBe(0)

    const { result: huge } = renderHook(() => useCountUp(1e12))
    expect(huge.current).toBe(1e9)
  })
})
