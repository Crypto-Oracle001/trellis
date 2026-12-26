import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import TruncatedAddress from './TruncatedAddress'

const ADDRESS = 'GAQAA5Z4K7FF5H66GEQXCWUBSBDZXY52B3Z5U42EB46BEOV6PC6YWRYE'

describe('<TruncatedAddress />', () => {
  it('truncates a long address using the default char count', () => {
    render(<TruncatedAddress address={ADDRESS} />)

    expect(screen.getByText(`${ADDRESS.slice(0, 8)}...${ADDRESS.slice(-8)}`)).toBeInTheDocument()
  })

  it('respects a custom char count', () => {
    render(<TruncatedAddress address={ADDRESS} chars={4} />)

    expect(screen.getByText(`${ADDRESS.slice(0, 4)}...${ADDRESS.slice(-4)}`)).toBeInTheDocument()
  })

  it('renders the full address when it is short enough', () => {
    render(<TruncatedAddress address="GABC" chars={8} />)

    expect(screen.getByText('GABC')).toBeInTheDocument()
  })

  it('renders an optional label and a copy button', () => {
    render(<TruncatedAddress address={ADDRESS} label="Payer" />)

    expect(screen.getByText('Payer')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Copy to clipboard' })).toBeInTheDocument()
  })
})
