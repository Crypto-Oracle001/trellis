import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import MilestoneAmount from './MilestoneAmount'
import type { Milestone } from '../lib/soroban'

const baseMilestone: Milestone = {
  id: 1,
  amount: '1000',
  status: 'pending',
  proof_uri: null,
}

describe('<MilestoneAmount />', () => {
  it('renders the milestone amount without a released breakdown when nothing is released', () => {
    render(<MilestoneAmount milestone={baseMilestone} />)

    expect(screen.getByText('1000')).toBeInTheDocument()
    expect(screen.queryByTestId('milestone-released')).not.toBeInTheDocument()
  })

  it('renders released and remaining amounts when a partial release has happened', () => {
    render(<MilestoneAmount milestone={{ ...baseMilestone, released: '400' }} />)

    const released = screen.getByTestId('milestone-released')
    expect(released).toHaveTextContent('Released 400')
    expect(released).toHaveTextContent('Remaining 600')
  })

  it('clamps remaining to zero when released exceeds the amount', () => {
    render(<MilestoneAmount milestone={{ ...baseMilestone, released: '1500' }} />)

    const released = screen.getByTestId('milestone-released')
    expect(released).toHaveTextContent('Released 1500')
    expect(released).toHaveTextContent('Remaining 0')
  })

  it('applies a custom className', () => {
    const { container } = render(
      <MilestoneAmount milestone={baseMilestone} className="custom-class" />,
    )

    expect(container.firstChild).toHaveClass('custom-class')
  })
})
