import { Fragment, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { btnStyle, inputStyle } from '@voltrus/core/styles'
import { useRole } from '@voltrus/core/RoleContext'
import {
  reportUrl, useDemo, useHmi, useOrderEvents, useOrdersReport, useOrdersSetup,
} from '../queries/energyOrders'
import {
  baselineTone, dateOf, fmt, fmtHours, fmtMoney, fmtPct, fmtPerUnit, fmtTime, offsetOf, reportQuery, totals,
  type OrderRow, type Report, type Setup,
} from '../energy/ordersModel'
import { cardStyle } from '../energy/styles'
import { EnergyOrdersSetup } from './EnergyOrdersSetup'

const th: React.CSSProperties = {
  textAlign: 'left', padding: '6px 8px', fontSize: 11, color: 'var(--muted)', textTransform: 'uppercase',
  letterSpacing: '.05em', fontWeight: 600, borderBottom: '1px solid var(--border)', whiteSpace: 'nowrap',
}
const td: React.CSSProperties = { padding: '6px 8px', fontSize: 13, borderBottom: '1px solid var(--border)' }
const num: React.CSSProperties = { ...td, textAlign: 'right', fontVariantNumeric: 'tabular-nums', whiteSpace: 'nowrap' }
const thNum: React.CSSProperties = { ...th, textAlign: 'right' }
const sectionTitle: React.CSSProperties = { fontSize: 14, fontWeight: 600, marginBottom: 10 }

function useLang() {
  const { t, i18n } = useTranslation('enterprise')
  return { t, lang: i18n.resolvedLanguage ?? i18n.language ?? 'en' }
}

const QUALITY_COLOR: Record<string, string> = { ok: 'var(--green)', estimated: 'var(--warn)', incomplete: 'var(--crit)' }

/** "Energy per order": kWh, cost and kWh per unit of every work order. */
export function EnergyOrdersPanel() {
  const { t } = useLang()
  const role = useRole()
  const setup = useOrdersSetup()
  const [view, setView] = useState<'report' | 'control' | 'setup'>('report')

  if (setup.isLoading) return <div style={{ padding: 24, color: 'var(--muted)' }}>{t('orders.loading')}</div>
  if (setup.error || !setup.data) return <div style={{ padding: 24, color: 'var(--crit)' }}>{String(setup.error ?? '')}</div>
  const s = setup.data

  const tab = (id: typeof view, label: string) => (
    <button type="button" onClick={() => setView(id)} aria-pressed={view === id}
      style={{ ...btnStyle, borderColor: view === id ? 'var(--green)' : 'var(--border)', color: view === id ? 'var(--green)' : undefined }}>
      {label}
    </button>
  )

  return (
    <div style={{ padding: 24, display: 'flex', flexDirection: 'column', gap: 16, maxWidth: 1400 }}>
      <div style={{ display: 'flex', alignItems: 'center', gap: 12, flexWrap: 'wrap' }}>
        <h1 style={{ fontSize: 20, fontWeight: 700, marginRight: 'auto' }}>{t('orders.title')}</h1>
        {s.lines.length > 0 && tab('report', t('orders.tabReport'))}
        {s.lines.length > 0 && role.canOperate && tab('control', t('orders.tabControl'))}
        {role.canConfigure && tab('setup', t('orders.tabSetup'))}
      </div>
      {view === 'setup' && role.canConfigure ? (
        <EnergyOrdersSetup setup={s} />
      ) : s.lines.length === 0 ? (
        <Empty setup={s} onSetup={() => setView('setup')} />
      ) : view === 'control' && role.canOperate ? (
        <LineControl setup={s} />
      ) : (
        <ReportView setup={s} />
      )}
    </div>
  )
}

function Empty({ setup, onSetup }: { setup: Setup; onSetup: () => void }) {
  const { t } = useLang()
  const role = useRole()
  const demo = useDemo()
  return (
    <div style={{ ...cardStyle, display: 'flex', flexDirection: 'column', gap: 12, maxWidth: 720 }}>
      <div style={sectionTitle}>{t('orders.emptyTitle')}</div>
      <p style={{ fontSize: 13, color: 'var(--muted)', lineHeight: 1.5 }}>{t('orders.emptyBody')}</p>
      {role.canConfigure ? (
        <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
          <button type="button" style={btnStyle} onClick={onSetup}>{t('orders.setUpLine')}</button>
          <button type="button" style={btnStyle} disabled={demo.isPending || setup.demo} onClick={() => demo.mutate(true)}>
            {demo.isPending ? t('orders.demoLoading') : t('orders.loadDemo')}
          </button>
        </div>
      ) : (
        <p style={{ fontSize: 13 }}>{t('orders.emptyReadOnly')}</p>
      )}
      {demo.error && <div role="alert" style={{ color: 'var(--crit)', fontSize: 13 }}>{String(demo.error.message)}</div>}
    </div>
  )
}

function ReportView({ setup }: { setup: Setup }) {
  const { t, lang } = useLang()
  const tz = setup.tariffs.find(x => setup.lines.some(l => l.tariff_id === x.id))?.timezone ?? 'UTC'
  const offset = offsetOf(tz)
  const now = Math.floor(Date.now() / 1000)
  const [from, setFrom] = useState(dateOf(now - 6 * 86_400, offset))
  const [to, setTo] = useState(dateOf(now, offset))
  const [line, setLine] = useState<number | null>(null)
  const [open, setOpen] = useState<number | null>(null)
  const query = from && to && from <= to ? reportQuery(from, to, offset, line) : null
  const report = useOrdersReport(query)
  const r = report.data

  return (
    <>
      <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
        <label style={{ fontSize: 12, color: 'var(--muted)' }}>{t('orders.from')}
          <input type="date" value={from} onChange={e => setFrom(e.target.value)} style={{ ...inputStyle, width: 150, marginLeft: 6 }} />
        </label>
        <label style={{ fontSize: 12, color: 'var(--muted)' }}>{t('orders.to')}
          <input type="date" value={to} onChange={e => setTo(e.target.value)} style={{ ...inputStyle, width: 150, marginLeft: 6 }} />
        </label>
        <select aria-label={t('orders.line')} value={line ?? ''} style={{ ...inputStyle, width: 220 }}
          onChange={e => setLine(e.target.value === '' ? null : Number(e.target.value))}>
          <option value="">{t('orders.allLines')}</option>
          {setup.lines.map(l => <option key={l.id} value={l.id}>{l.name}</option>)}
        </select>
        <span style={{ fontSize: 12, color: 'var(--muted)', marginRight: 'auto' }}>{t('orders.timesIn', { tz })}</span>
        {query && <a href={reportUrl(query, 'csv')} style={{ ...btnStyle, textDecoration: 'none' }} download>{t('orders.csv')}</a>}
        {query && <a href={reportUrl(query, 'pdf')} style={{ ...btnStyle, textDecoration: 'none' }} download>{t('orders.pdf')}</a>}
      </div>
      {!query && <div style={{ color: 'var(--crit)', fontSize: 13 }}>{t('orders.badRange')}</div>}
      {report.isLoading && <div style={{ color: 'var(--muted)' }}>{t('orders.computing')}</div>}
      {report.error && <div role="alert" style={{ color: 'var(--crit)' }}>{String(report.error)}</div>}
      {r && (
        <>
          <LineCards report={r} lang={lang} />
          <OrdersTable report={r} offset={offset} open={open} setOpen={setOpen} lang={lang} />
          <MeterCheck report={r} lang={lang} />
        </>
      )}
    </>
  )
}

function LineCards({ report, lang }: { report: Report; lang: string }) {
  const { t } = useLang()
  return (
    <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(300px, 1fr))', gap: 12 }}>
      {report.lines.map(l => {
        const total = l.order_kwh + l.paused_kwh + l.changeover_kwh + l.idle_kwh
        const share = (v: number) => (total > 0 ? `${Math.round((v / total) * 100)}%` : '-')
        return (
          <div key={l.id} style={cardStyle}>
            <div style={{ fontWeight: 600, marginBottom: 8 }}>{l.name}</div>
            <div style={{ display: 'flex', gap: 18, flexWrap: 'wrap', marginBottom: 10 }}>
              <Stat label={t('orders.kwhPerUnit', { unit: l.unit })} value={fmtPerUnit(l.kwh_per_good_unit, lang)} />
              <Stat label={t('orders.ordersKwh')} value={fmt(l.order_kwh, lang, 0)} />
              <Stat label={t('orders.good', { unit: l.unit })} value={fmt(l.qty_good, lang, 0)} />
              {l.co2_kg != null && <Stat label={t('orders.co2Line')} value={`${fmt(l.co2_kg / 1000, lang, 2)} t`} />}
            </div>
            <div style={{ fontSize: 12, color: 'var(--muted)', display: 'grid', gridTemplateColumns: 'auto 1fr auto auto', gap: '2px 10px' }}>
              {([
                ['orders.inOrders', l.order_kwh, null],
                ['orders.paused', l.paused_kwh, null],
                ['orders.changeover', l.changeover_kwh, l.changeover_cost],
                ['orders.idle', l.idle_kwh, l.idle_cost],
              ] as const).map(([k, v, c]) => (
                <Fragment key={k}>
                  <span>{t(k)}</span>
                  <span style={{ textAlign: 'right', fontVariantNumeric: 'tabular-nums' }}>{fmt(v, lang, 0)} kWh</span>
                  <span style={{ textAlign: 'right' }}>{share(v)}</span>
                  <span style={{ textAlign: 'right' }}>{c != null ? fmtMoney(c, l.currency, lang) : ''}</span>
                </Fragment>
              ))}
            </div>
          </div>
        )
      })}
    </div>
  )
}

function Stat({ label, value }: { label: string; value: string }) {
  return (
    <div>
      <div style={{ fontSize: 11, color: 'var(--muted)' }}>{label}</div>
      <div style={{ fontSize: 18, fontWeight: 700, fontVariantNumeric: 'tabular-nums' }}>{value}</div>
    </div>
  )
}

function OrdersTable({ report, offset, open, setOpen, lang }: {
  report: Report; offset: number; open: number | null; setOpen: (id: number | null) => void; lang: string
}) {
  const { t } = useLang()
  const sum = useMemo(() => totals(report.orders), [report.orders])
  const currency = report.orders.find(o => o.currency)?.currency ?? null
  const hasCo2 = report.orders.some(o => o.co2_kg != null)
  if (report.orders.length === 0) {
    return <div style={{ ...cardStyle, color: 'var(--muted)', fontSize: 13 }}>{t('orders.noOrders')}</div>
  }
  return (
    <div style={{ ...cardStyle, padding: 0, overflowX: 'auto' }}>
      <table style={{ width: '100%', borderCollapse: 'collapse' }}>
        <thead>
          <tr>
            <th style={th}>{t('orders.colOrder')}</th>
            <th style={th}>{t('orders.colProduct')}</th>
            <th style={th}>{t('orders.colStart')}</th>
            <th style={thNum}>{t('orders.colRun')}</th>
            <th style={thNum}>{t('orders.colGood')}</th>
            <th style={thNum}>kWh</th>
            <th style={thNum}>{t('orders.colPerUnit')}</th>
            <th style={thNum}>{t('orders.colPeak')}</th>
            <th style={thNum}>{t('orders.colCost')}</th>
            {hasCo2 && <th style={thNum}>CO2 kg</th>}
            <th style={thNum}>{t('orders.colVsBase')}</th>
            <th style={th}>{t('orders.colQuality')}</th>
          </tr>
        </thead>
        <tbody>
          {report.orders.map(o => (
            <Fragment key={o.id}>
              <tr onClick={() => setOpen(open === o.id ? null : o.id)} style={{ cursor: 'pointer' }}
                aria-expanded={open === o.id}>
                <td style={{ ...td, fontWeight: 600, whiteSpace: 'nowrap' }}>
                  <button type="button" onClick={e => { e.stopPropagation(); setOpen(open === o.id ? null : o.id) }}
                    style={{ all: 'unset', cursor: 'pointer' }} aria-label={t('orders.details', { order: o.ext_id })}>
                    {open === o.id ? '▾' : '▸'} {o.ext_id}
                  </button>
                  {report.lines.length > 1 && <div style={{ fontSize: 11, color: 'var(--muted)', fontWeight: 400 }}>{o.line}</div>}
                </td>
                <td style={td}>{o.product || '-'}</td>
                <td style={{ ...td, whiteSpace: 'nowrap' }}>{fmtTime(o.start, offset)}</td>
                <td style={num}>{fmtHours(o.runtime_secs)}</td>
                <td style={num}>{fmt(o.qty_good, lang, 0)}</td>
                <td style={num}>{fmt(o.kwh, lang, 1)}</td>
                <td style={num}>{fmtPerUnit(o.kwh_per_good_unit, lang)}</td>
                <td style={num}>{fmt(o.peak_kw, lang, 0)}</td>
                <td style={num}>{fmtMoney(o.cost, o.currency, lang)}</td>
                {hasCo2 && <td style={num}>{fmt(o.co2_kg, lang, 0)}</td>}
                <td style={{ ...num, color: { bad: 'var(--crit)', good: 'var(--green)', neutral: undefined }[baselineTone(o.vs_baseline_pct)] }}>
                  {fmtPct(o.vs_baseline_pct)}
                </td>
                <td style={td}>
                  {o.running ? (
                    <span style={{ color: 'var(--green)', fontSize: 12 }}>● {t('orders.running')}</span>
                  ) : (
                    <span style={{ color: QUALITY_COLOR[o.quality], fontSize: 12 }}>{t(`orders.q_${o.quality}`)}</span>
                  )}
                </td>
              </tr>
              {open === o.id && (
                <tr><td colSpan={hasCo2 ? 12 : 11} style={{ ...td, background: 'var(--bg)' }}>
                  <OrderDetails o={o} offset={offset} lang={lang} />
                </td></tr>
              )}
            </Fragment>
          ))}
          <tr>
            <td style={{ ...td, fontWeight: 600 }} colSpan={4}>{t('orders.total', { n: report.orders.length })}</td>
            <td style={{ ...num, fontWeight: 600 }}>{fmt(sum.good, lang, 0)}</td>
            <td style={{ ...num, fontWeight: 600 }}>{fmt(sum.kwh, lang, 1)}</td>
            <td style={num} />
            <td style={num} />
            <td style={{ ...num, fontWeight: 600 }}>{sum.hasCost ? fmtMoney(sum.cost, currency, lang) : '-'}</td>
            {hasCo2 && <td style={{ ...num, fontWeight: 600 }}>{fmt(sum.co2, lang, 0)}</td>}
            <td style={num} colSpan={2} />
          </tr>
        </tbody>
      </table>
    </div>
  )
}

function OrderDetails({ o, offset, lang }: { o: OrderRow; offset: number; lang: string }) {
  const { t } = useLang()
  const ev = useOrderEvents(o.id)
  return (
    <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(260px, 1fr))', gap: 16, fontSize: 12 }}>
      <div>
        <div style={{ fontWeight: 600, marginBottom: 4 }}>{t('orders.byBand')}</div>
        {Object.entries(o.bands).map(([k, b]) => (
          <div key={k}>{k}: {fmt(b.kwh, lang, 1)} kWh · {fmtMoney(b.cost, o.currency, lang)}</div>
        ))}
        {Object.keys(o.bands).length === 0 && <div style={{ color: 'var(--muted)' }}>{t('orders.noTariff')}</div>}
        <div style={{ marginTop: 6 }}>{t('orders.pausedKwh')}: {fmt(o.paused_kwh, lang, 1)} kWh</div>
        <div>{t('orders.changeoverBefore')}: {fmt(o.changeover_kwh, lang, 1)} kWh {o.changeover_cost != null ? `· ${fmtMoney(o.changeover_cost, o.currency, lang)}` : ''}</div>
        <div>{t('orders.reject')}: {fmt(o.qty_reject, lang, 0)}</div>
        <div>{t('orders.end')}: {o.running ? t('orders.running') : fmtTime(o.end, offset)}</div>
      </div>
      <div>
        <div style={{ fontWeight: 600, marginBottom: 4 }}>{t('orders.dataQuality')}</div>
        {o.flags.length === 0 && <div>{t('orders.flagNone')}</div>}
        {o.flags.map(f => <div key={f}>• {t(`orders.flag_${f}`, {
          gap: Math.round(o.gap_secs / 60), est: fmt(o.kwh_estimated, lang, 1), missing: Math.round(o.missing_secs / 60),
        })}</div>)}
        <div style={{ marginTop: 6 }}>
          {o.baseline_kwh_per_unit != null
            ? t(o.baseline_source === 'configured' ? 'orders.baselineConfigured' : 'orders.baselineBest', {
                v: fmtPerUnit(o.baseline_kwh_per_unit, lang), unit: o.unit,
              })
            : t('orders.baselineNone')}
        </div>
      </div>
      <div>
        <div style={{ fontWeight: 600, marginBottom: 4 }}>{t('orders.events', { source: t(`orders.src_${o.source}`) })}</div>
        {ev.data?.events.slice(0, 30).map(e => (
          <div key={e.key} style={{ fontVariantNumeric: 'tabular-nums' }}>
            {fmtTime(e.event.ts, offset)} {e.event.kind}{e.event.station ? ` · ${e.event.station}` : ''}
            {(e.event.qty_good || e.event.qty_reject) ? ` · +${e.event.qty_good}/${e.event.qty_reject}` : ''}
          </div>
        ))}
      </div>
    </div>
  )
}

function MeterCheck({ report, lang }: { report: Report; lang: string }) {
  const { t } = useLang()
  return (
    <div style={{ ...cardStyle, fontSize: 12, color: 'var(--muted)', display: 'flex', flexDirection: 'column', gap: 4 }}>
      <div style={{ fontWeight: 600, color: 'var(--text)' }}>{t('orders.meterCheck')}</div>
      {report.meters.map(m => (
        <div key={m.id}>{t('orders.meterLine', {
          name: m.name, metered: fmt(m.metered_kwh, lang, 1), allocated: fmt(m.allocated_kwh, lang, 1),
          est: fmt(m.kwh_estimated, lang, 1), missing: Math.round(m.missing_secs / 60),
        })}</div>
      ))}
      {report.warnings.map(w => <div key={w} style={{ color: 'var(--warn)' }}>{w}</div>)}
      <div>{t('orders.method')}</div>
    </div>
  )
}

/** Operator entry: start, pause, resume and end an order on a line. */
function LineControl({ setup }: { setup: Setup }) {
  const { t } = useLang()
  const hmi = useHmi()
  const [line, setLine] = useState(setup.lines[0]?.id ?? 0)
  const [order, setOrder] = useState('')
  const [product, setProduct] = useState('')
  const [good, setGood] = useState('')
  const [reject, setReject] = useState('')
  const now = Math.floor(Date.now() / 1000)
  const report = useOrdersReport(`from=${now - 86_400}&to=${now + 60}&line=${line}`)
  const running = report.data?.orders.find(o => o.running)
  const plc = setup.lines.find(l => l.id === line)?.plc != null
  const act = (action: string) => hmi.mutate({
    line, action, order_id: order || running?.ext_id, product: product || undefined,
    qty_good: good ? Number(good) : undefined, qty_reject: reject ? Number(reject) : undefined,
  }, { onSuccess: () => { if (action === 'end') { setOrder(''); setGood(''); setReject('') } } })

  return (
    <div style={{ ...cardStyle, display: 'flex', flexDirection: 'column', gap: 12, maxWidth: 640 }}>
      <select aria-label={t('orders.line')} value={line} onChange={e => setLine(Number(e.target.value))} style={inputStyle}>
        {setup.lines.map(l => <option key={l.id} value={l.id}>{l.name}</option>)}
      </select>
      {plc && <div role="note" style={{ fontSize: 12, color: 'var(--warn)' }}>{t('orders.plcNote')}</div>}
      <div style={{ fontSize: 13 }}>
        {running
          ? t('orders.nowRunning', { order: running.ext_id, product: running.product || '-', kwh: running.kwh.toFixed(1) })
          : t('orders.nothingRunning')}
      </div>
      <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 8 }}>
        <input aria-label={t('orders.orderNumber')} placeholder={t('orders.orderNumber')} value={order} onChange={e => setOrder(e.target.value)} style={inputStyle} />
        <input aria-label={t('orders.colProduct')} placeholder={t('orders.colProduct')} value={product} onChange={e => setProduct(e.target.value)} style={inputStyle} />
        <input aria-label={t('orders.goodQty')} placeholder={t('orders.goodQty')} inputMode="numeric" value={good} onChange={e => setGood(e.target.value)} style={inputStyle} />
        <input aria-label={t('orders.rejectQty')} placeholder={t('orders.rejectQty')} inputMode="numeric" value={reject} onChange={e => setReject(e.target.value)} style={inputStyle} />
      </div>
      <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
        <button type="button" style={btnStyle} disabled={hmi.isPending || (!order && !running)} onClick={() => act('start')}>{t('orders.start')}</button>
        <button type="button" style={btnStyle} disabled={hmi.isPending || !running} onClick={() => act('pause')}>{t('orders.pause')}</button>
        <button type="button" style={btnStyle} disabled={hmi.isPending || !order} onClick={() => act('resume')}>{t('orders.resume')}</button>
        <button type="button" style={btnStyle} disabled={hmi.isPending || !running} onClick={() => act('end')}>{t('orders.endOrder')}</button>
      </div>
      <div style={{ fontSize: 12, color: 'var(--muted)' }}>{t('orders.qtyNote')}</div>
      {hmi.error && <div role="alert" style={{ color: 'var(--crit)', fontSize: 13 }}>{hmi.error.message}</div>}
    </div>
  )
}
