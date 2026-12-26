import { act, renderHook } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it } from 'vitest'
import { ToastProvider } from '../components/toast/ToastProvider'
import { useToast } from './useToast'

const wrapper = ({ children }: { children: ReactNode }) => (
  <ToastProvider>{children}</ToastProvider>
)

describe('useToast', () => {
  it('throws when used outside of a ToastProvider', () => {
    expect(() => renderHook(() => useToast())).toThrow(
      'useToast must be used within a ToastProvider',
    )
  })

  it('exposes the toast list and actions inside a ToastProvider', () => {
    const { result } = renderHook(() => useToast(), { wrapper })

    expect(result.current.toasts).toEqual([])

    act(() => {
      result.current.success({ title: 'Saved', message: 'All good' })
    })

    expect(result.current.toasts).toHaveLength(1)
    expect(result.current.toasts[0]).toMatchObject({
      type: 'success',
      title: 'Saved',
      message: 'All good',
    })
  })

  it('updates and dismisses a toast by id', () => {
    const { result } = renderHook(() => useToast(), { wrapper })

    let id = ''
    act(() => {
      id = result.current.pending({ title: 'Locking funds…' })
    })
    expect(result.current.toasts[0].type).toBe('pending')

    act(() => {
      result.current.update(id, 'error', { title: 'Transaction failed' })
    })
    expect(result.current.toasts[0]).toMatchObject({
      type: 'error',
      title: 'Transaction failed',
    })

    act(() => {
      result.current.dismiss(id)
    })
    expect(result.current.toasts).toEqual([])
  })

  it('dismisses all toasts at once', () => {
    const { result } = renderHook(() => useToast(), { wrapper })

    act(() => {
      result.current.info({ title: 'One' })
      result.current.info({ title: 'Two' })
    })
    expect(result.current.toasts).toHaveLength(2)

    act(() => {
      result.current.dismissAll()
    })
    expect(result.current.toasts).toEqual([])
  })
})
