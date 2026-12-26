import { useEffect, useMemo, useState } from 'react'
import { nativeToScVal, scValToNative, type xdr } from '@stellar/stellar-sdk'
import { useContractRead } from './useContractRead'
import { hexToBytes } from '../lib/format'

/**
 * One shared 1-second clock for every milestone countdown. Subscribers are
 * notified only while at least one of them is active, so a page with many
 * milestone rows still runs a single interval.
 */
type ClockListener = (now: number) => void

const clockListeners = new Set<ClockListener>()
let clockTimer: ReturnType<typeof setInterval> | null = null

function currentSecond() {
  return Math.floor(Date.now() / 1000)
}

function startClock() {
  if (clockTimer !== null) return
  clockTimer = setInterval(() => {
    const now = currentSecond()
    clockListeners.forEach((listener) => listener(now))
  }, 1000)
}

function stopClock() {
  if (clockTimer === null) return
  clearInterval(clockTimer)
  clockTimer = null
}

function subscribeToClock(listener: ClockListener) {
  clockListeners.add(listener)
  startClock()
  return () => {
    clockListeners.delete(listener)
    if (clockListeners.size === 0) stopClock()
  }
}

/**
 * Reads a milestone's deadline via `get_milestone_deadline` and keeps a
 * once-per-second clock running while one is set, so countdowns and the
 * Expire action update without a refetch.
 *
 * `deadline` is a Unix timestamp in seconds (the contract compares it against
 * the ledger timestamp), or `null` when no deadline has been set.
 */
export function useMilestoneDeadline(agreementId: string, milestoneId: number | undefined, enabled = true) {
  const args = useMemo(() => {
    if (milestoneId === undefined) return []
    return [
      nativeToScVal(hexToBytes(agreementId), { type: 'bytes' }),
      nativeToScVal(milestoneId, { type: 'u32' }),
    ]
  }, [agreementId, milestoneId])

  const { data, refetch } = useContractRead<xdr.ScVal>(
    'get_milestone_deadline',
    args,
    enabled && milestoneId !== undefined,
  )

  const deadline = useMemo<number | null>(() => {
    if (!data) return null
    try {
      const native: unknown = scValToNative(data)
      if (typeof native === 'bigint' || typeof native === 'number') return Number(native)
    } catch {
      // Malformed result — treat as "no deadline".
    }
    return null
  }, [data])

  const [now, setNow] = useState(currentSecond)
  useEffect(() => {
    if (deadline === null) return
    setNow(currentSecond())
    return subscribeToClock(setNow)
  }, [deadline])

  return {
    deadline: enabled ? deadline : null,
    now,
    /** True once the deadline is strictly in the past, matching `expire_milestone`. */
    isPastDeadline: enabled && deadline !== null && now > deadline,
    refetch,
  }
}
