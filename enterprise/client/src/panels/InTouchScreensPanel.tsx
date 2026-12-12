import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { btnStyle, inputStyle } from '@voltrus/core/styles'
import { useConvertScreens } from '../queries/intouchScreens'
import { cardStyle } from '../energy/styles'
import { mappedPct, optionsBody, reasonRows, type ConvertResult } from '../intouch/model'

const th: React.CSSProperties = {
  textAlign: 'left', padding: '6px 8px', fontSize: 11, color: 'var(--muted)', textTransform: 'uppercase',
  letterSpacing: '.05em', fontWeight: 600, borderBottom: '1px solid var(--border)', whiteSpace: 'nowrap',
}
const td: React.CSSProperties = { padding: '6px 8px', fontSize: 13, borderBottom: '1px solid var(--border)' }
const num: React.CSSProperties = { ...td, textAlign: 'right', fontVariantNumeric: 'tabular-nums' }
const label: React.CSSProperties = { display: 'flex', flexDirection: 'column', gap: 6, fontSize: 13 }
const check: React.CSSProperties = { fontSize: 13, display: 'flex', gap: 6, alignItems: 'center' }

/** Most windows listed on screen; the downloaded report has all of them. */
const MAX_ROWS = 300

function download(name: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type: 'text/markdown' }))
  const a = document.createElement('a')
  a.href = url
  a.download = name
  a.click()
  URL.revokeObjectURL(url)
}

/** InTouch windows → Voltrus screens: upload, dry run, import. */
export function InTouchScreensPanel() {
  const { t } = useTranslation('enterprise')
  const [app, setApp] = useState<File | null>(null)
  const [dbdump, setDbdump] = useState<File | null>(null)
  const [prefix, setPrefix] = useState('')
  const [markers, setMarkers] = useState(true)
  const [includeTags, setIncludeTags] = useState(false)
  const [preview, setPreview] = useState<ConvertResult | null>(null)
  const [done, setDone] = useState<ConvertResult | null>(null)
  const convert = useConvertScreens()

  const run = (apply: boolean) => {
    if (!app) return
    convert.mutate(
      { app, dbdump, apply, options: optionsBody({ prefix, markers, includeTags }) },
      { onSuccess: r => (apply ? setDone(r) : (setPreview(r), setDone(null))) },
    )
  }
  const shown = done ?? preview
  const r = shown?.report
  const plan = shown?.plan?.totals

  return (
    <div style={{ padding: 24, display: 'flex', flexDirection: 'column', gap: 16, maxWidth: 1200 }}>
      <h1 style={{ fontSize: 20, fontWeight: 700 }}>{t('intouch.title')}</h1>
      <div style={{ ...cardStyle, display: 'flex', flexDirection: 'column', gap: 14 }}>
        <div style={{ fontSize: 13, color: 'var(--muted)' }}>{t('intouch.intro')}</div>
        <label style={label}>
          {t('intouch.appZip')}
          <input type="file" accept=".zip,application/zip"
            onChange={e => { setApp(e.target.files?.[0] ?? null); setPreview(null); setDone(null) }} />
        </label>
        <label style={label}>
          {t('intouch.dbdump')}
          <input type="file" accept=".csv,text/csv" onChange={e => { setDbdump(e.target.files?.[0] ?? null); setPreview(null) }} />
        </label>
        <div style={{ display: 'flex', gap: 16, flexWrap: 'wrap', alignItems: 'flex-end' }}>
          <label style={label}>
            {t('intouch.prefix')}
            <input style={{ ...inputStyle, width: 140 }} value={prefix} placeholder="it_"
              onChange={e => { setPrefix(e.target.value); setPreview(null) }} />
          </label>
          <label style={check}>
            <input type="checkbox" checked={markers} onChange={e => { setMarkers(e.target.checked); setPreview(null) }} />
            {t('intouch.markers')}
          </label>
          <label style={check}>
            <input type="checkbox" checked={includeTags} onChange={e => { setIncludeTags(e.target.checked); setPreview(null) }} />
            {t('intouch.includeTags')}
          </label>
        </div>
        <div style={{ display: 'flex', gap: 8, justifyContent: 'flex-end' }}>
          <button type="button" style={btnStyle} disabled={!app || convert.isPending} onClick={() => run(false)}>
            {convert.isPending && !preview ? t('intouch.reading') : t('intouch.preview')}
          </button>
          <button type="button" disabled={!preview || !!done || convert.isPending} onClick={() => run(true)}
            style={{ ...btnStyle, borderColor: 'var(--green)', color: 'var(--green)' }}>
            {convert.isPending && preview ? t('intouch.importing') : t('intouch.import')}
          </button>
        </div>
      </div>

      {convert.error && (
        <div role="alert" style={{ ...cardStyle, borderColor: 'var(--crit)', color: 'var(--crit)', fontSize: 13 }}>
          {convert.error.message}
        </div>
      )}

      {done && <div role="status" style={{ ...cardStyle, borderColor: 'var(--green)', fontSize: 13 }}>{t('intouch.imported')}</div>}

      {r && plan && (
        <>
          <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(170px, 1fr))', gap: 12 }}>
            {[
              [t('intouch.windows'), `${r.totals.windows}${r.totals.windows_failed ? ` (+${r.totals.windows_failed} ✗)` : ''}`],
              [t('intouch.mapped'), `${r.totals.mapped_pct} %`],
              [t('intouch.full'), `${r.totals.fully_converted_pct} %`],
              [t('intouch.placeholders'), String(r.totals.placeholders)],
              [t('intouch.stubs'), String(r.totals.script_stubs)],
              [t('intouch.plan'), t('intouch.planText', plan)],
            ].map(([k, v]) => (
              <div key={k} style={cardStyle}>
                <div style={{ fontSize: 11, color: 'var(--muted)', textTransform: 'uppercase', letterSpacing: '.05em' }}>{k}</div>
                <div style={{ fontSize: 18, fontWeight: 700, marginTop: 4 }}>{v}</div>
              </div>
            ))}
          </div>
          {r.notes.length > 0 && (
            <ul style={{ ...cardStyle, margin: 0, paddingLeft: 32, fontSize: 13 }}>
              {r.notes.map(n => <li key={n}>{n}</li>)}
            </ul>
          )}
          <div style={cardStyle}>
            <div style={{ display: 'flex', alignItems: 'center', marginBottom: 10 }}>
              <div style={{ fontSize: 14, fontWeight: 600, marginRight: 'auto' }}>{t('intouch.losses')}</div>
              <button type="button" style={btnStyle} onClick={() => download('intouch-conversion-report.md', shown!.report_markdown)}>
                {t('intouch.downloadReport')}
              </button>
            </div>
            <table style={{ width: '100%', borderCollapse: 'collapse' }}>
              <thead><tr><th style={th}>{t('intouch.reason')}</th><th style={{ ...th, textAlign: 'right' }}>{t('intouch.count')}</th><th style={{ ...th, textAlign: 'right' }}>{t('intouch.onScreen')}</th></tr></thead>
              <tbody>
                {reasonRows(r).map(x => (
                  <tr key={x.reason}>
                    <td style={td}>{t(`intouch.reasons.${x.reason}`, { defaultValue: x.reason })}</td>
                    <td style={num}>{x.all}</td>
                    <td style={num}>{x.shown}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <div style={{ ...cardStyle, overflowX: 'auto' }}>
            <table style={{ width: '100%', borderCollapse: 'collapse' }}>
              <thead>
                <tr>
                  {['#', t('intouch.window'), t('intouch.screen'), t('intouch.kind'), t('intouch.objects'), t('intouch.mapped'), t('intouch.placeholders')].map(h => <th key={h} style={th}>{h}</th>)}
                </tr>
              </thead>
              <tbody>
                {r.windows.slice(0, MAX_ROWS).map(w => (
                  <tr key={w.number}>
                    <td style={num}>{w.number}</td>
                    <td style={td}>{w.name}</td>
                    <td style={{ ...td, fontFamily: 'var(--font-mono)' }}>{w.screen}</td>
                    <td style={td}>{w.kind}</td>
                    <td style={num}>{w.objects}</td>
                    <td style={num}>{mappedPct(w)} %</td>
                    <td style={num}>{w.placeholders}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            {r.windows.length > MAX_ROWS && (
              <div style={{ fontSize: 12, color: 'var(--muted)', marginTop: 8 }}>{t('intouch.moreInReport', { n: r.windows.length - MAX_ROWS })}</div>
            )}
          </div>
        </>
      )}
    </div>
  )
}
