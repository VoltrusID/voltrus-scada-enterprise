import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { btnStyle, inputStyle } from '@voltrus/core/styles'
import { BATCH_BASE, useBatchReport } from '../queries/batch'
import type { BatchRow, UnitReport } from '../queries/batch'
import { browserTz, clock, fmtCell, localDate, mins } from '../batch/model'
import { cardStyle } from '../energy/styles'

const th: React.CSSProperties = {
  textAlign: 'left', padding: '6px 8px', fontSize: 11, color: 'var(--muted)', textTransform: 'uppercase',
  letterSpacing: '.05em', fontWeight: 600, borderBottom: '1px solid var(--border)', whiteSpace: 'nowrap',
}
const td: React.CSSProperties = { padding: '6px 8px', fontSize: 13, borderBottom: '1px solid var(--border)' }
const num: React.CSSProperties = { ...td, textAlign: 'right', fontVariantNumeric: 'tabular-nums', whiteSpace: 'nowrap' }

/** Batch reports (Integrator): per-batch records and the daily summary of batch equipment. */
export function BatchReportsPanel() {
  const { t } = useTranslation('enterprise')
  const [date, setDate] = useState(localDate())
  const tz = useMemo(() => browserTz(), [])
  const query = `date=${encodeURIComponent(date)}&tz=${encodeURIComponent(tz)}`
  const report = useBatchReport(query)
  const r = report.data

  return (
    <div style={{ padding: 24, display: 'flex', flexDirection: 'column', gap: 16, maxWidth: 1400 }}>
      <div style={{ display: 'flex', alignItems: 'center', gap: 12, flexWrap: 'wrap' }}>
        <h1 style={{ fontSize: 20, fontWeight: 700, marginRight: 'auto' }}>{t('batch.title')}</h1>
        <label style={{ fontSize: 13, color: 'var(--muted)' }}>
          {t('batch.day')}{' '}
          <input type="date" value={date} onChange={e => setDate(e.target.value)} style={{ ...inputStyle, width: 160 }} data-testid="batch-date" />
        </label>
        <a href={`${BATCH_BASE}/report.pdf?${query}`} style={{ ...btnStyle, textDecoration: 'none' }} data-testid="batch-pdf">{t('batch.dailyPdf')}</a>
        <a href={`${BATCH_BASE}/report.csv?${query}`} style={{ ...btnStyle, textDecoration: 'none' }}>{t('batch.csv')}</a>
      </div>
      {report.isLoading && <div style={{ color: 'var(--muted)' }}>{t('batch.computing')}</div>}
      {report.error && <div style={{ color: 'var(--crit)' }}>{String(report.error)}</div>}
      {r && r.units.length === 0 && (
        <div style={cardStyle}>
          <div style={{ fontWeight: 600, marginBottom: 6 }}>{t('batch.emptyTitle')}</div>
          <div style={{ fontSize: 13, color: 'var(--muted)' }}>{t('batch.emptyBody')}</div>
        </div>
      )}
      {r && r.units.length > 0 && (
        <>
          <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fill, minmax(280px, 1fr))', gap: 12 }}>
            {r.kinds.map(k => (
              <div key={k.kind} style={cardStyle} data-testid={`batch-kind-${k.kind}`}>
                <div style={{ fontSize: 12, color: 'var(--muted)', textTransform: 'uppercase', letterSpacing: '.05em' }}>{k.kind.replace(/_/g, ' ')}</div>
                <div style={{ fontSize: 26, fontWeight: 700, margin: '4px 0 8px' }}>{t('batch.batches', { count: k.batches })}</div>
                {k.values.map(c => (
                  <div key={c.name} style={{ display: 'flex', justifyContent: 'space-between', fontSize: 13, padding: '2px 0' }}>
                    <span style={{ color: 'var(--muted)' }}>{c.name}</span><span style={{ fontVariantNumeric: 'tabular-nums' }}>{fmtCell(c)}</span>
                  </div>
                ))}
              </div>
            ))}
            {r.meters.length > 0 && (
              <div style={cardStyle}>
                <div style={{ fontSize: 12, color: 'var(--muted)', textTransform: 'uppercase', letterSpacing: '.05em' }}>{t('batch.utilities')}</div>
                {r.meters.map(m => (
                  <div key={m.reference} style={{ display: 'flex', justifyContent: 'space-between', fontSize: 13, padding: '4px 0' }}>
                    <span style={{ color: 'var(--muted)' }}>{m.label}</span>
                    <span style={{ fontVariantNumeric: 'tabular-nums', fontWeight: 600 }}>{m.delta == null ? '–' : `${Math.round(m.delta).toLocaleString()} ${m.unit}`}</span>
                  </div>
                ))}
              </div>
            )}
          </div>
          {r.units.map(u => <UnitTable key={u.unit} u={u} offset={r.offset_secs} tz={r.tz} />)}
          {r.warnings.length > 0 && (
            <ul style={{ fontSize: 12, color: 'var(--muted)', margin: 0, paddingLeft: 18 }}>
              {r.warnings.map(w => <li key={w}>{w}</li>)}
            </ul>
          )}
        </>
      )}
    </div>
  )
}

function UnitTable({ u, offset, tz }: { u: UnitReport; offset: number; tz: string }) {
  const { t } = useTranslation('enterprise')
  const cols = u.batches[0]?.values ?? u.running?.values ?? []
  const row = (b: BatchRow, running: boolean) => (
    <tr key={`${b.start}`} style={running ? { color: 'var(--muted)' } : undefined}>
      <td style={td}>{b.number ?? '–'}</td>
      <td style={num}>{clock(b.start, offset)}</td>
      <td style={num}>{b.end == null ? t('batch.running') : clock(b.end, offset)}</td>
      <td style={num}>{mins(b.duration_secs)}</td>
      <td style={{ ...td, fontSize: 12, color: 'var(--muted)' }}>{b.steps.map(s => `${s.name.split(' (')[0]} ${mins(s.secs)}`).join(' · ')}</td>
      {b.values.map(c => <td key={c.name} style={num}>{fmtCell(c)}</td>)}
      <td style={td}>
        {!running && (
          <a style={{ color: 'var(--cyan)' }} href={`${BATCH_BASE}/record.pdf?unit=${encodeURIComponent(u.unit)}&start=${b.start}&tz=${encodeURIComponent(tz)}`}>PDF</a>
        )}
      </td>
    </tr>
  )
  return (
    <div style={cardStyle} data-testid={`batch-unit-${u.unit}`}>
      <div style={{ display: 'flex', gap: 16, alignItems: 'baseline', marginBottom: 8, flexWrap: 'wrap' }}>
        <div style={{ fontSize: 15, fontWeight: 600 }}>{u.unit}</div>
        <div style={{ fontSize: 13, color: 'var(--muted)' }}>
          {t('batch.batches', { count: u.summary.batches })} · {t('batch.avgCycle')} {mins(u.summary.avg_cycle_secs)}
        </div>
      </div>
      <div style={{ overflowX: 'auto' }}>
        <table style={{ width: '100%', borderCollapse: 'collapse' }}>
          <thead>
            <tr>
              <th style={th}>{t('batch.batch')}</th>
              <th style={{ ...th, textAlign: 'right' }}>{t('batch.start')}</th>
              <th style={{ ...th, textAlign: 'right' }}>{t('batch.end')}</th>
              <th style={{ ...th, textAlign: 'right' }}>{t('batch.cycle')}</th>
              <th style={th}>{t('batch.steps')}</th>
              {cols.map(c => <th key={c.name} style={{ ...th, textAlign: 'right' }}>{c.name}</th>)}
              <th style={th} />
            </tr>
          </thead>
          <tbody>
            {u.running && row(u.running, true)}
            {[...u.batches].reverse().map(b => row(b, false))}
            {u.batches.length === 0 && !u.running && (
              <tr><td style={td} colSpan={6 + cols.length}>{t('batch.none')}</td></tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  )
}
