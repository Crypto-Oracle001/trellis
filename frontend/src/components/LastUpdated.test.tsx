import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import LastUpdated, { formatTimestamp } from './LastUpdated'

describe('formatTimestamp', () => {
  it('returns only the time for a date on the same day as now', () => {
    const date = new Date('2024-05-01T13:45:30.000Z')
    const now = new Date('2024-05-01T20:00:00.000Z')

    expect(formatTimestamp(date, now)).toBe(
      date.toLocaleTimeString('en-US', {
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit',
        hour12: false,
      }),
    )
  })

  it('prefixes the date when the timestamp is from another day', () => {
    const date = new Date('2024-05-01T13:45:30.000Z')
    const now = new Date('2024-05-02T20:00:00.000Z')

    expect(formatTimestamp(date, now)).toContain('2024-05-01')
  })
})

describe('<LastUpdated />', () => {
  it('renders the default label and a time element with the ISO timestamp', () => {
    const date = new Date('2024-05-01T13:45:30.000Z')
    render(<LastUpdated lastUpdated={date} />)

    expect(screen.getByText('Last updated:')).toBeInTheDocument()
    const time = screen.getByText(formatTimestamp(date))
    expect(time.tagName).toBe('TIME')
    expect(time).toHaveAttribute('dateTime', date.toISOString())
  })

  it('renders a custom label', () => {
    const date = new Date('2024-05-01T13:45:30.000Z')
    render(<LastUpdated lastUpdated={date} label="Synced" />)

    expect(screen.getByText('Synced:')).toBeInTheDocument()
  })
})
