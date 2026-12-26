import { useCallback, useEffect, useRef, useState } from 'react'
import { Link } from 'react-router-dom'
import { useToastActions } from '../hooks/useToast'
import { formatRelativeTime, truncateAgreementId } from '../lib/format'
import {
  clearHistory,
  exportHistoryJson,
  getHistory,
  importHistory,
  parseHistoryJson,
  removeFromHistory,
  type AgreementRole,
  type HistoryEntry,
} from '../lib/history'
import { ExplorerLink } from '../components/ExplorerLink'
import CopyButton from '../components/CopyButton'

const ROLE_STYLES: Record<AgreementRole, string> = {
  payer: 'border-cyan-400/40 text-cyan-400',
  payee: 'border-emerald-400/40 text-emerald-400',
  resolver: 'border-gold-400/40 text-gold-400',
  observer: 'border-navy-700 text-gray-400',
}

function AgreementHistoryPage() {
  const [entries, setEntries] = useState<HistoryEntry[]>([])
  const [confirmingClear, setConfirmingClear] = useState(false)
  const toast = useToastActions()

  useEffect(() => {
    setEntries(getHistory())
  }, [])

  const handleRemove = useCallback((agreementId: string) => {
    removeFromHistory(agreementId)
    setEntries(getHistory())
  }, [])

  const handleClearAll = useCallback(() => {
    clearHistory()
    setEntries([])
    setConfirmingClear(false)
    toast.info({ title: 'History cleared' })
  }, [toast])

  const fileInputRef = useRef<HTMLInputElement>(null)

  const handleExport = useCallback(() => {
    const blob = new Blob([exportHistoryJson()], { type: 'application/json' })
    const url = URL.createObjectURL(blob)
    const link = document.createElement('a')
    link.href = url
    link.download = 'trellis-agreement-history.json'
    link.click()
    URL.revokeObjectURL(url)
    toast.info({ title: 'History exported' })
  }, [toast])

  const handleImportFile = useCallback(
    async (file: File) => {
      const parsed = parseHistoryJson(await file.text())
      if (parsed === null) {
        toast.error({ title: 'Import failed', message: 'File is not a valid history JSON array.' })
        return
      }
      setEntries(importHistory(parsed))
      toast.info({ title: `Imported ${parsed.length} ${parsed.length === 1 ? 'entry' : 'entries'}` })
    },
    [toast],
  )

  return (
    <main className="px-6 pt-16 pb-32 max-w-3xl mx-auto">
      <div className="flex items-start justify-between gap-4">
        <div>
          <h1 className="text-3xl font-bold text-white dark:text-white light:text-gray-900">Agreement History</h1>
          <p className="mt-2 text-gray-400 dark:text-gray-400 light:text-gray-600">
            Agreements you've recently viewed or created, stored on this device.
          </p>
        </div>

        <div className="flex shrink-0 flex-wrap items-center justify-end gap-2">
          <button
            type="button"
            onClick={handleExport}
            disabled={entries.length === 0}
            className="min-h-[44px] rounded-lg border border-navy-700 px-4 text-sm text-gray-400 transition-colors hover:border-cyan-400/40 hover:text-cyan-400 disabled:cursor-not-allowed disabled:opacity-40"
          >
            Export
          </button>
          <button
            type="button"
            onClick={() => fileInputRef.current?.click()}
            className="min-h-[44px] rounded-lg border border-navy-700 px-4 text-sm text-gray-400 transition-colors hover:border-cyan-400/40 hover:text-cyan-400"
          >
            Import
          </button>
          <input
            ref={fileInputRef}
            type="file"
            accept="application/json,.json"
            className="hidden"
            onChange={(event) => {
              const file = event.target.files?.[0]
              event.target.value = ''
              if (file) void handleImportFile(file)
            }}
          />
        </div>

        {entries.length > 0 &&
          (confirmingClear ? (
            <div className="flex shrink-0 items-center gap-2">
              <button
                type="button"
                onClick={handleClearAll}
                className="min-h-[44px] rounded-lg bg-red-500 px-4 text-sm font-semibold text-white transition-colors hover:bg-red-400"
              >
                Confirm
              </button>
              <button
                type="button"
                onClick={() => setConfirmingClear(false)}
                className="min-h-[44px] rounded-lg border border-navy-700 px-4 text-sm text-gray-400 transition-colors hover:text-gray-200"
              >
                Cancel
              </button>
            </div>
          ) : (
            <button
              type="button"
              onClick={() => setConfirmingClear(true)}
              className="min-h-[44px] shrink-0 rounded-lg border border-navy-700 px-4 text-sm text-gray-400 transition-colors hover:border-red-400/40 hover:text-red-400"
            >
              Clear All
            </button>
          ))}
      </div>

      {entries.length === 0 ? (
        <div className="mt-10 rounded-xl border border-navy-700 dark:border-navy-700 light:border-gray-200 bg-navy-800/60 dark:bg-navy-800/60 light:bg-gray-50 p-10 text-center">
          <p className="text-gray-400 dark:text-gray-400 light:text-gray-600">
            No agreements viewed yet — <Link to="/create" className="text-cyan-400 dark:text-cyan-400 light:text-cyan-600 hover:underline">create one</Link>{' '}
            or <Link to="/status" className="text-cyan-400 dark:text-cyan-400 light:text-cyan-600 hover:underline">check an existing agreement</Link> to get
            started
          </p>
        </div>
      ) : (
        <ul className="mt-10 space-y-3">
          {entries.map((entry) => (
            <li
              key={entry.agreementId}
              className="rounded-xl border border-navy-700 dark:border-navy-700 light:border-gray-200 bg-navy-800/60 dark:bg-navy-800/60 light:bg-gray-50 p-5 sm:flex sm:items-center sm:justify-between sm:gap-4"
            >
              <div className="min-w-0">
                <div className="flex items-center gap-2">
                  <p className="truncate font-semibold text-white dark:text-white light:text-gray-900">
                    {entry.label || 'Unnamed Agreement'}
                  </p>
                  {entry.role && (
                    <span
                      className={`rounded-full border px-2 py-0.5 text-xs capitalize ${ROLE_STYLES[entry.role]}`}
                    >
                      {entry.role}
                    </span>
                  )}
                </div>

                <div className="mt-2 flex items-center gap-2">
                  <code className="font-mono text-sm text-gray-400 dark:text-gray-400 light:text-gray-600">
                    {truncateAgreementId(entry.agreementId)}
                  </code>
                  <ExplorerLink type="agreement" value={entry.agreementId} />
                  <CopyButton text={entry.agreementId} label={`Copy agreement ID ${entry.agreementId}`} />
                </div>

                <p className="mt-1 text-xs text-gray-500 dark:text-gray-500 light:text-gray-600">
                  {formatRelativeTime(entry.lastViewed)}
                </p>
              </div>

              <div className="mt-4 flex shrink-0 gap-2 sm:mt-0">
                <Link
                  to={`/agreement/${entry.agreementId}`}
                  className="min-h-[44px] flex items-center rounded-lg bg-cyan-400 px-4 text-sm font-semibold text-navy-900 transition-colors hover:bg-cyan-300"
                >
                  View
                </Link>
                <button
                  type="button"
                  onClick={() => handleRemove(entry.agreementId)}
                  className="min-h-[44px] rounded-lg border border-navy-700 px-4 text-sm text-gray-400 transition-colors hover:border-red-400/40 hover:text-red-400"
                >
                  Remove
                </button>
              </div>
            </li>
          ))}
        </ul>
      )}
    </main>
  )
}

export default AgreementHistoryPage
