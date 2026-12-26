import { render, screen } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { describe, expect, it, vi } from 'vitest';
import AgreementStatusPage from '../AgreementStatusPage';

vi.mock('../../api/agreements', () => ({
  fetchAgreementStatus: vi.fn().mockRejectedValue(new Error('Invalid agreement ID')),
}));

describe('AgreementStatusPage', () => {
  it('shows the invalid agreement ID message for /agreement/abc', async () => {
    render(
      <MemoryRouter initialEntries={['/agreement/abc']}>
        <Routes>
          <Route path="/agreement/:agreementId" element={<AgreementStatusPage />} />
        </Routes>
      </MemoryRouter>,
    );

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent('Invalid agreement ID');
  });
});
