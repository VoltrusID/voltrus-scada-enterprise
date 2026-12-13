import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { btnStyle, inputStyle } from '@voltrus/core/styles'
import { PRODUCTION_BASE, useProductionReport } from '../queries/production'
import type { LineReport } from '../queries/production'
import { browserTz, clock, fmtCell } from '../batch/model'
import { figure, fmtNum, tableRows } from '../production/model'
import type { Row } from '../production/model'
import { cardStyle } from '../energy/styles'

const th: React.CSSProperties = {
  textAlign: 'right', padding: '6px 8px', fontSize: 11, color: 'var(--muted)', textTransform: 'uppercase',
  letterSpacing: '.05em', fontWeight: 600, borderBottom: '1px solid var(--border)', whiteSpace: 'nowrap',
}
const td: React.CSSProperties = { padding: '6px 8px', fontSize: 13, borderBottom: '1px solid var(--border)' }
const num: React.CSSProperties = { ...td, textAlign: 'right', fontVariantNumeric: 'tabular-nums', whiteSpace: 'nowrap' }

/** The key figures shown as cards for the day, when the line has them. */
const CARD_FIGURES = ['RBD oil produced', 'Refining loss', 'FFA reduction', 'Bleaching earth per tonne',
  'Steam per tonne', 'Electricity per tonne', 'Vacuum above 4 mbar']

/** Production reports (Integrator): shift and daily figures of continuous lines. */
export function ProductionReportsPanel() {
  const { t } = useTranslation('enterprise')
  const [date, setDate] = useState('')
  const tz = useMemo(() => browserTz(), [])
  const query = `${date ? `date=${encodeURIComponent(date)}&` : ''}tz=${encodeURIComponent(tz)}`
  const report = useProductionReport(query)
  const r = report.data

  return (
    <div style={{ padding: 24, display: 'flex', flexDirection: 'column', gap: 16, maxWidth: 1400 }}>
      <div style={{ display: 'flex', alignItems: 'center', gap: 12, flexWrap: 'wrap' }}>
        <h1 style={{ fontSize: 20, fontWeight: 700, marginRight: 'auto' }}>{t('production.title')}</h1>
        <label style={{ fontSize: 13, color: 'var(--muted)' }}>
          {t('production.day')}{' '}
          <input type="date" value={date || r?.date || ''} onChange={e => setDate(e.target.value)}
            style={{ ...inputStyle, width: 160 }} data-testid="production-date" />
        </label>
        <a href={`${PRODUCTION_BASE}/report.pdf?${query}`} style={{ ...btnStyle, textDecoration: 'none' }} data-testid="production-pdf">{t('production.dailyPdf')}</a>
        <a href={`${PRODUCTION_BASE}/report.csv?${query}`} style={{ ...btnStyle, textDecoration: 'none' }}>{t('production.csv')}</a>
      </div>
      {report.isLoading && <div style={{ color: 'var(--muted)' }}>{t('production.computing')}</div>}
      {report.error && <div style={{ color: 'var(--crit)' }}>{String(report.error)}</div>}
      {r && r.lines.length === 0 && (
        <div style={cardStyle}>
          <div style={{ fontWeight: 600, marginBottom: 6 }}>{t('production.emptyTitle')}</div>
          <div style={{ fontSize: 13, color: 'var(--muted)' }}>{t('production.emptyBody')}</div>
        </div>
      )}
      {r && r.lines.map(l => <Line key={l.line} l={l} offset={r.offset_secs} tz={r.tz} date={r.date} />)}
      {r && r.meters.length > 0 && (
        <div style={cardStyle}>
          <div style={{ fontSize: 12, color: 'var(--muted)', textTransform: 'uppercase', letterSpacing: '.05em', marginBottom: 6 }}>{t('production.meters')}</div>
          {r.meters.map(m => (
            <div key={m.reference} style={{ display: 'flex', justifyContent: 'space-between', fontSize: 13, padding: '3px 0' }}>
              <span style={{ color: 'var(--muted)' }}>{m.label}</span>
              <span style={{ fontVariantNumeric: 'tabular-nums', fontWeight: 600 }}>{m.delta == null ? '–' : `${Math.round(m.delta).toLocaleString()} ${m.unit}`}</span>
            </div>
          ))}
        </div>
      )}
      {r && r.warnings.length > 0 && (
        <ul style={{ fontSize: 12, color: 'var(--muted)', margin: 0, paddingLeft: 18 }}>
          {r.warnings.map(w => <li key={w}>{w}</li>)}
        </ul>
      )}
    </div>
  )
}

function Line({ l, offset, tz, date }: { l: LineReport; offset: number; tz: string; date: string }) {
  const { t } = useTranslation('enterprise')
  const periods = [...l.shifts, l.day]
  const cards = CARD_FIGURES.map(n => figure(l.day, n)).filter(c => c != null)
  const head = (
    <tr>
      <th style={{ ...th, textAlign: 'left' }} />
      <th style={{ ...th, textAlign: 'left' }}>{t('production.unit')}</th>
      {periods.map((p, i) => (
        <th key={p.name} style={th}>
          <div>{i < l.shifts.length ? p.name : t('production.wholeDay')}{p.partial ? ' *' : ''}</div>
          <div style={{ fontWeight: 400, textTransform: 'none', letterSpacing: 0 }}>{clock(p.from, offset)}–{clock(p.to, offset)}</div>
          {i < l.shifts.length && (
            <a style={{ fontWeight: 400, textTransform: 'none', letterSpacing: 0, color: 'var(--cyan)' }}
              href={`${PRODUCTION_BASE}/shift.pdf?line=${encodeURIComponent(l.line)}&shift=${i + 1}&date=${encodeURIComponent(date)}&tz=${encodeURIComponent(tz)}`}>
              {t('production.shiftPdf')}
            </a>
          )}
        </th>
      ))}
    </tr>
  )
  const body = (rows: Row[]) => rows.map(row => (
    <tr key={row.name}>
      <td style={td}>{row.name}</td>
      <td style={{ ...td, color: 'var(--muted)', fontSize: 12 }}>{row.unit}</td>
      {row.cells.map((c, i) => <td key={i} style={{ ...num, fontWeight: i === row.cells.length - 1 ? 600 : 400 }}>{fmtNum(c)}</td>)}
    </tr>
  ))
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 12 }} data-testid={`production-line-${l.line}`}>
      <div style={{ display: 'flex', gap: 16, alignItems: 'baseline' }}>
        <div style={{ fontSize: 16, fontWeight: 700 }}>{l.line}</div>
        <div style={{ fontSize: 13, color: 'var(--muted)' }}>{l.kind.replace(/_/g, ' ')}</div>
        <a style={{ color: 'var(--cyan)', fontSize: 13, marginLeft: 'auto' }} data-testid={`production-line-pdf-${l.line}`}
          href={`${PRODUCTION_BASE}/report.pdf?line=${encodeURIComponent(l.line)}&date=${encodeURIComponent(date)}&tz=${encodeURIComponent(tz)}`}>
          {t('production.linePdf')}
        </a>
      </div>
      <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fill, minmax(190px, 1fr))', gap: 12 }}>
        {cards.map(c => (
          <div key={c.name} style={cardStyle}>
            <div style={{ fontSize: 12, color: 'var(--muted)' }}>{c.name}</div>
            <div style={{ fontSize: 22, fontWeight: 700, marginTop: 4, fontVariantNumeric: 'tabular-nums' }}>{fmtCell(c)}</div>
          </div>
        ))}
      </div>
      <div style={cardStyle}>
        <div style={{ overflowX: 'auto' }}>
          <table style={{ width: '100%', borderCollapse: 'collapse' }}>
            <thead>{head}</thead>
            <tbody>
              <tr><td colSpan={2 + periods.length} style={{ ...td, fontWeight: 600, fontSize: 12, color: 'var(--muted)', textTransform: 'uppercase' }}>{t('production.production')}</td></tr>
              {body(tableRows(l, 'values'))}
              <tr><td colSpan={2 + periods.length} style={{ ...td, fontWeight: 600, fontSize: 12, color: 'var(--muted)', textTransform: 'uppercase' }}>{t('production.keyFigures')}</td></tr>
              {body(tableRows(l, 'derived'))}
            </tbody>
          </table>
        </div>
        <div style={{ fontSize: 12, color: 'var(--muted)', marginTop: 8 }}>{t('production.note')}</div>
      </div>
    </div>
  )
}
