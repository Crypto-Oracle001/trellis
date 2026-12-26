import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it, vi } from 'vitest'
import CopyButton from './CopyButton'

describe('<CopyButton />', () => {
  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('renders with the default accessible label', () => {
    render(<CopyButton text="hello" />)

    expect(screen.getByRole('button', { name: 'Copy to clipboard' })).toBeInTheDocument()
  })

  it('uses a custom label when provided', () => {
    render(<CopyButton text="hello" label="Copy address" />)

    expect(screen.getByRole('button', { name: 'Copy address' })).toBeInTheDocument()
  })

  it('copies the text to the clipboard and shows the copied state', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    })

    render(<CopyButton text="copy-me" />)
    await userEvent.click(screen.getByRole('button'))

    expect(writeText).toHaveBeenCalledWith('copy-me')
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Copied!' })).toBeInTheDocument()
    })
  })

  it('shows a failure state when the clipboard write rejects', async () => {
    const writeText = vi.fn().mockRejectedValue(new Error('denied'))
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    })

    render(<CopyButton text="copy-me" />)
    await userEvent.click(screen.getByRole('button'))

    await waitFor(() => {
      expect(
        screen.getByRole('button', { name: 'Copy failed — check clipboard permissions' }),
      ).toBeInTheDocument()
    })
  })
})
