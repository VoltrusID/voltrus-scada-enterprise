import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { btnStyle, inputStyle, labelStyle, labelTextStyle } from '@voltrus/core/styles'
import {
  useDeleteLine, useDeleteMeter, useDeleteTariff, useDemo, useImportCsv, useSaveLine, useSaveMeter, useSaveTariff,
  useSetBaseline, useSetMesSecret,
} from '../queries/energyOrders'
import {
  fmtPerUnit, parseWindow, windowText, type PlcBinding, type Rule, type Setup, type TouTariff, type WoLine, type WoMeter,
} from '../energy/ordersModel'
import { cardStyle } from '../energy/styles'

const title: React.CSSProperties = { fontSize: 14, fontWeight: 600, marginBottom: 10 }
const row: React.CSSProperties = { display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap', fontSize: 13, padding: '4px 0' }
const grid: React.CSSProperties = { display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(200px, 1fr))', gap: 10 }
const hint: React.CSSProperties = { fontSize: 12, color: 'var(--muted)', lineHeight: 1.5 }

function useT() {
  const { t, i18n } = useTranslation('enterprise')
  return { t, lang: i18n.resolvedLanguage ?? i18n.language ?? 'en' }
}

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return <label style={labelStyle}><span style={labelTextStyle}>{label}</span>{children}</label>
}

function Err({ e }: { e: Error | null }) {
  return e ? <div role="alert" style={{ color: 'var(--crit)', fontSize: 13 }}>{e.message}</div> : null
}

const n = (s: string, d: number | null = null) => {
  const v = Number(s.replace(',', '.'))
  return s.trim() === '' || !Number.isFinite(v) ? d : v
}

export function EnergyOrdersSetup({ setup }: { setup: Setup }) {
  return (
    <>
      <Lines setup={setup} />
      <Meters setup={setup} />
      <Tariffs setup={setup} />
      <Connections setup={setup} />
      <Baselines setup={setup} />
    </>
  )
}

// ── Lines ──

const emptyLine = (): WoLine => ({
  id: 0, name: '', codes: [], tariff_id: null, rule: 'runtime', changeover_max_secs: 3600, demand_secs: 900,
  co2_kg_per_kwh: null, unit: 'unit', plc: null, meters: [],
})

function Lines({ setup }: { setup: Setup }) {
  const { t } = useT()
  const [edit, setEdit] = useState<WoLine | null>(null)
  const del = useDeleteLine()
  return (
    <div style={cardStyle}>
      <div style={title}>{t('orders.lines')}</div>
      <p style={hint}>{t('orders.linesHint')}</p>
      {setup.lines.map(l => (
        <div key={l.id} style={row}>
          <strong>{l.name}</strong>
          <span style={{ color: 'var(--muted)' }}>
            {l.codes.join(', ') || '-'} · {t(`orders.rule_${l.rule}`)} · {l.meters.length} {t('orders.metersShort')}
            {l.plc ? ` · PLC ${l.plc.device_id}` : ''}
          </span>
          <button type="button" style={btnStyle} onClick={() => setEdit(l)}>{t('orders.edit')}</button>
          <button type="button" style={btnStyle} onClick={() => confirm(t('orders.confirmDeleteLine', { name: l.name })) && del.mutate(l.id)}>{t('orders.delete')}</button>
        </div>
      ))}
      {!edit && <button type="button" style={{ ...btnStyle, marginTop: 8 }} onClick={() => setEdit(emptyLine())}>{t('orders.addLine')}</button>}
      {edit && <LineForm key={edit.id} setup={setup} line={edit} onDone={() => setEdit(null)} />}
      <Err e={del.error} />
    </div>
  )
}

function LineForm({ setup, line, onDone }: { setup: Setup; line: WoLine; onDone: () => void }) {
  const { t } = useT()
  const save = useSaveLine()
  const [name, setName] = useState(line.name)
  const [codes, setCodes] = useState(line.codes.join(', '))
  const [tariff, setTariff] = useState<number | null>(line.tariff_id)
  const [rule, setRule] = useState<Rule>(line.rule)
  const [changeover, setChangeover] = useState(String(line.changeover_max_secs / 60))
  const [demand, setDemand] = useState(String(line.demand_secs / 60))
  const [co2, setCo2] = useState(line.co2_kg_per_kwh == null ? '' : String(line.co2_kg_per_kwh))
  const [unit, setUnit] = useState(line.unit)
  const [meters, setMeters] = useState<Record<number, string>>(
    Object.fromEntries(line.meters.map(m => [m.meter_id, String(m.weight)])))
  const [plcOn, setPlcOn] = useState(line.plc != null)
  const [plc, setPlc] = useState<PlcBinding>(line.plc ?? { device_id: '', order_metric: '', running_metric: '', order_prefix: '' })
  const setP = (k: keyof PlcBinding, v: string) => setPlc(p => ({ ...p, [k]: v === '' && k !== 'device_id' && k !== 'order_metric' && k !== 'running_metric' ? null : v }))

  const submit = () => save.mutate({
    id: line.id, name, codes: codes.split(',').map(s => s.trim()).filter(Boolean), tariff_id: tariff, rule,
    changeover_max_secs: Math.round((n(changeover, 60) ?? 60) * 60), demand_secs: Math.round((n(demand, 15) ?? 15) * 60),
    co2_kg_per_kwh: n(co2), unit, plc: plcOn ? plc : null,
    meters: Object.entries(meters).map(([id, w]) => ({ meter_id: Number(id), weight: n(w, 1) ?? 1 })),
  }, { onSuccess: onDone })

  return (
    <div style={{ marginTop: 12, borderTop: '1px solid var(--border)', paddingTop: 12, display: 'flex', flexDirection: 'column', gap: 10 }}>
      <div style={grid}>
        <Field label={t('orders.name')}><input value={name} onChange={e => setName(e.target.value)} style={inputStyle} /></Field>
        <Field label={t('orders.codes')}><input value={codes} onChange={e => setCodes(e.target.value)} placeholder="L3, FIL-3" style={inputStyle} /></Field>
        <Field label={t('orders.tariff')}>
          <select value={tariff ?? ''} onChange={e => setTariff(e.target.value === '' ? null : Number(e.target.value))} style={inputStyle}>
            <option value="">{t('orders.noTariffOption')}</option>
            {setup.tariffs.map(x => <option key={x.id} value={x.id}>{x.name}</option>)}
          </select>
        </Field>
        <Field label={t('orders.rule')}>
          <select value={rule} onChange={e => setRule(e.target.value as Rule)} style={inputStyle}>
            {setup.rules.map(r => <option key={r} value={r}>{t(`orders.rule_${r}`)}</option>)}
          </select>
        </Field>
        <Field label={t('orders.changeoverMax')}><input value={changeover} inputMode="numeric" onChange={e => setChangeover(e.target.value)} style={inputStyle} /></Field>
        <Field label={t('orders.demandInterval')}><input value={demand} inputMode="numeric" onChange={e => setDemand(e.target.value)} style={inputStyle} /></Field>
        <Field label={t('orders.co2Factor')}><input value={co2} inputMode="decimal" placeholder="0.87" onChange={e => setCo2(e.target.value)} style={inputStyle} /></Field>
        <Field label={t('orders.unit')}><input value={unit} onChange={e => setUnit(e.target.value)} style={inputStyle} /></Field>
      </div>
      <p style={hint}>{t(`orders.ruleHint_${rule}`)} {t('orders.co2Hint')}</p>
      <div>
        <div style={{ ...labelTextStyle, marginBottom: 4 }}>{t('orders.lineMeters')}</div>
        {setup.meters.length === 0 && <div style={hint}>{t('orders.noMetersYet')}</div>}
        {setup.meters.map(m => (
          <div key={m.id} style={row}>
            <label style={{ display: 'flex', gap: 6, alignItems: 'center' }}>
              <input type="checkbox" checked={m.id in meters}
                onChange={e => setMeters(x => { const y = { ...x }; if (e.target.checked) y[m.id] = '1'; else delete y[m.id]; return y })} />
              {m.name} <span style={{ color: 'var(--muted)' }}>{m.device_id}.{m.kwh_metric}</span>
            </label>
            {m.id in meters && rule === 'fixed' && (
              <input aria-label={t('orders.weight')} value={meters[m.id]} onChange={e => setMeters(x => ({ ...x, [m.id]: e.target.value }))} style={{ ...inputStyle, width: 80 }} />
            )}
          </div>
        ))}
      </div>
      <label style={{ display: 'flex', gap: 6, alignItems: 'center', fontSize: 13 }}>
        <input type="checkbox" checked={plcOn} onChange={e => setPlcOn(e.target.checked)} /> {t('orders.plcBinding')}
      </label>
      {plcOn && (
        <>
          <p style={hint}>{t('orders.plcHint')}</p>
          <div style={grid}>
            <Field label={t('orders.plcDevice')}><input value={plc.device_id} onChange={e => setP('device_id', e.target.value)} style={inputStyle} /></Field>
            <Field label={t('orders.plcOrderTag')}><input value={plc.order_metric} onChange={e => setP('order_metric', e.target.value)} style={inputStyle} /></Field>
            <Field label={t('orders.plcRunningTag')}><input value={plc.running_metric} onChange={e => setP('running_metric', e.target.value)} style={inputStyle} /></Field>
            <Field label={t('orders.plcGoodTag')}><input value={plc.good_metric ?? ''} onChange={e => setP('good_metric', e.target.value)} style={inputStyle} /></Field>
            <Field label={t('orders.plcRejectTag')}><input value={plc.reject_metric ?? ''} onChange={e => setP('reject_metric', e.target.value)} style={inputStyle} /></Field>
            <Field label={t('orders.plcPrefix')}><input value={plc.order_prefix ?? ''} onChange={e => setPlc(p => ({ ...p, order_prefix: e.target.value }))} style={inputStyle} /></Field>
          </div>
        </>
      )}
      <div style={{ display: 'flex', gap: 8 }}>
        <button type="button" style={btnStyle} disabled={save.isPending || !name.trim()} onClick={submit}>{t('orders.save')}</button>
        <button type="button" style={btnStyle} onClick={onDone}>{t('orders.cancel')}</button>
      </div>
      <Err e={save.error} />
    </div>
  )
}

// ── Meters ──

const emptyMeter = (): WoMeter => ({ id: 0, name: '', device_id: '', kwh_metric: '', multiplier: 1, rollover: null, max_gap_secs: 300 })

function Meters({ setup }: { setup: Setup }) {
  const { t } = useT()
  const [edit, setEdit] = useState<WoMeter | null>(null)
  const del = useDeleteMeter()
  return (
    <div style={cardStyle}>
      <div style={title}>{t('orders.meters')}</div>
      <p style={hint}>{t('orders.metersHint')}</p>
      {setup.meters.map(m => (
        <div key={m.id} style={row}>
          <strong>{m.name}</strong>
          <span style={{ color: 'var(--muted)' }}>{m.device_id}.{m.kwh_metric} × {m.multiplier} · {t('orders.maxGapShort', { s: m.max_gap_secs })}</span>
          <button type="button" style={btnStyle} onClick={() => setEdit(m)}>{t('orders.edit')}</button>
          <button type="button" style={btnStyle} onClick={() => confirm(t('orders.confirmDeleteMeter', { name: m.name })) && del.mutate(m.id)}>{t('orders.delete')}</button>
        </div>
      ))}
      {!edit && <button type="button" style={{ ...btnStyle, marginTop: 8 }} onClick={() => setEdit(emptyMeter())}>{t('orders.addMeter')}</button>}
      {edit && <MeterForm key={edit.id} meter={edit} onDone={() => setEdit(null)} />}
      <Err e={del.error} />
    </div>
  )
}

function MeterForm({ meter, onDone }: { meter: WoMeter; onDone: () => void }) {
  const { t } = useT()
  const save = useSaveMeter()
  const [m, setM] = useState({
    name: meter.name, device_id: meter.device_id, kwh_metric: meter.kwh_metric, multiplier: String(meter.multiplier),
    rollover: meter.rollover == null ? '' : String(meter.rollover), max_gap_secs: String(meter.max_gap_secs),
  })
  const set = (k: keyof typeof m) => (e: React.ChangeEvent<HTMLInputElement>) => setM(x => ({ ...x, [k]: e.target.value }))
  return (
    <div style={{ marginTop: 12, borderTop: '1px solid var(--border)', paddingTop: 12, display: 'flex', flexDirection: 'column', gap: 10 }}>
      <div style={grid}>
        <Field label={t('orders.name')}><input value={m.name} onChange={set('name')} style={inputStyle} /></Field>
        <Field label={t('orders.device')}><input value={m.device_id} onChange={set('device_id')} style={inputStyle} /></Field>
        <Field label={t('orders.kwhTag')}><input value={m.kwh_metric} onChange={set('kwh_metric')} style={inputStyle} /></Field>
        <Field label={t('orders.multiplier')}><input value={m.multiplier} inputMode="decimal" onChange={set('multiplier')} style={inputStyle} /></Field>
        <Field label={t('orders.rollover')}><input value={m.rollover} inputMode="numeric" onChange={set('rollover')} style={inputStyle} /></Field>
        <Field label={t('orders.maxGap')}><input value={m.max_gap_secs} inputMode="numeric" onChange={set('max_gap_secs')} style={inputStyle} /></Field>
      </div>
      <div style={{ display: 'flex', gap: 8 }}>
        <button type="button" style={btnStyle} disabled={save.isPending}
          onClick={() => save.mutate({
            id: meter.id, name: m.name, device_id: m.device_id, kwh_metric: m.kwh_metric, multiplier: n(m.multiplier, 1) ?? 1,
            rollover: n(m.rollover), max_gap_secs: Math.round(n(m.max_gap_secs, 300) ?? 300),
          }, { onSuccess: onDone })}>{t('orders.save')}</button>
        <button type="button" style={btnStyle} onClick={onDone}>{t('orders.cancel')}</button>
      </div>
      <Err e={save.error} />
    </div>
  )
}

// ── Tariffs ──

function Tariffs({ setup }: { setup: Setup }) {
  const { t, lang } = useT()
  const [edit, setEdit] = useState<TouTariff | null>(null)
  const del = useDeleteTariff()
  return (
    <div style={cardStyle}>
      <div style={title}>{t('orders.tariffs')}</div>
      <p style={hint}>{t('orders.tariffsHint')}</p>
      {setup.tariffs.map(x => (
        <div key={x.id} style={row}>
          <strong>{x.name}</strong>
          <span style={{ color: 'var(--muted)' }}>
            {x.timezone} · {x.bands.map(b => `${b.name} ${x.currency} ${b.rate.toLocaleString(lang)}${b.windows.length ? ` (${b.windows.map(windowText).join(', ')})` : ''}`).join(' · ')}
          </span>
          <button type="button" style={btnStyle} onClick={() => setEdit(x)}>{t('orders.edit')}</button>
          <button type="button" style={btnStyle} onClick={() => confirm(t('orders.confirmDeleteTariff', { name: x.name })) && del.mutate(x.id)}>{t('orders.delete')}</button>
        </div>
      ))}
      {!edit && (
        <div style={{ ...row, marginTop: 8 }}>
          <span>{t('orders.newTariffFrom')}</span>
          {Object.entries(setup.presets).map(([k, p]) => (
            <button key={k} type="button" style={btnStyle} onClick={() => setEdit({ ...p, id: 0 })}>{t(`orders.preset_${k}`)}</button>
          ))}
        </div>
      )}
      {edit && <TariffForm key={edit.id + edit.name} tariff={edit} onDone={() => setEdit(null)} />}
      <Err e={del.error} />
    </div>
  )
}

function TariffForm({ tariff, onDone }: { tariff: TouTariff; onDone: () => void }) {
  const { t } = useT()
  const save = useSaveTariff()
  const [name, setName] = useState(tariff.name)
  const [currency, setCurrency] = useState(tariff.currency)
  const [timezone, setTimezone] = useState(tariff.timezone)
  const [note, setNote] = useState(tariff.note)
  const [bands, setBands] = useState(tariff.bands.map(b => ({ name: b.name, rate: String(b.rate), windows: b.windows.map(windowText).join('; ') })))
  const [bad, setBad] = useState<string | null>(null)
  const setB = (i: number, k: 'name' | 'rate' | 'windows', v: string) => setBands(bs => bs.map((b, j) => (j === i ? { ...b, [k]: v } : b)))

  const submit = () => {
    const out = []
    for (const b of bands) {
      const ws = b.windows.split(';').map(s => s.trim()).filter(Boolean).map(parseWindow)
      if (ws.some(w => w == null)) { setBad(t('orders.badWindow', { band: b.name })); return }
      out.push({ name: b.name, rate: n(b.rate, 0) ?? 0, windows: ws as NonNullable<(typeof ws)[number]>[] })
    }
    setBad(null)
    save.mutate({ id: tariff.id, name, currency, timezone, note, bands: out }, { onSuccess: onDone })
  }

  return (
    <div style={{ marginTop: 12, borderTop: '1px solid var(--border)', paddingTop: 12, display: 'flex', flexDirection: 'column', gap: 10 }}>
      <div style={grid}>
        <Field label={t('orders.name')}><input value={name} onChange={e => setName(e.target.value)} style={inputStyle} /></Field>
        <Field label={t('orders.currency')}><input value={currency} onChange={e => setCurrency(e.target.value)} style={inputStyle} /></Field>
        <Field label={t('orders.timezone')}><input value={timezone} onChange={e => setTimezone(e.target.value)} placeholder="Asia/Jakarta, +01:00" style={inputStyle} /></Field>
      </div>
      <p style={hint}>{t('orders.bandsHint')}</p>
      {bands.map((b, i) => (
        <div key={i} style={{ display: 'grid', gridTemplateColumns: '140px 140px 1fr auto', gap: 8 }}>
          <input aria-label={t('orders.bandName')} value={b.name} onChange={e => setB(i, 'name', e.target.value)} style={inputStyle} />
          <input aria-label={t('orders.bandRate')} value={b.rate} inputMode="decimal" onChange={e => setB(i, 'rate', e.target.value)} style={inputStyle} />
          <input aria-label={t('orders.bandWindows')} value={b.windows} placeholder={t('orders.baseBand')} onChange={e => setB(i, 'windows', e.target.value)} style={inputStyle} />
          <button type="button" style={btnStyle} aria-label={t('orders.removeBand')} onClick={() => setBands(bs => bs.filter((_, j) => j !== i))}>×</button>
        </div>
      ))}
      <button type="button" style={{ ...btnStyle, alignSelf: 'flex-start' }} onClick={() => setBands(bs => [...bs, { name: '', rate: '', windows: '' }])}>{t('orders.addBand')}</button>
      <Field label={t('orders.note')}><input value={note} onChange={e => setNote(e.target.value)} style={inputStyle} /></Field>
      <div style={{ display: 'flex', gap: 8 }}>
        <button type="button" style={btnStyle} disabled={save.isPending} onClick={submit}>{t('orders.save')}</button>
        <button type="button" style={btnStyle} onClick={onDone}>{t('orders.cancel')}</button>
      </div>
      {bad && <div role="alert" style={{ color: 'var(--crit)', fontSize: 13 }}>{bad}</div>}
      <Err e={save.error} />
    </div>
  )
}

// ── Connections: Voltrus MES, REST API, CSV, demo ──

function Connections({ setup }: { setup: Setup }) {
  const { t } = useT()
  const mes = useSetMesSecret()
  const csv = useImportCsv()
  const demo = useDemo()
  const [secret, setSecret] = useState('')
  const url = `${window.location.origin}${setup.mes.path}`
  return (
    <div style={cardStyle}>
      <div style={title}>{t('orders.sources')}</div>
      <div style={{ display: 'flex', flexDirection: 'column', gap: 14 }}>
        <div>
          <div style={{ fontWeight: 600, fontSize: 13 }}>Voltrus MES</div>
          <p style={hint}>{t('orders.mesHint', { url, event: setup.mes.event })}</p>
          <div style={row}>
            <span>{setup.mes.secret_set ? t('orders.mesConnected', { hint: setup.mes.secret_hint ?? '' }) : t('orders.mesNotConnected')}</span>
            <input type="password" aria-label={t('orders.mesSecret')} placeholder={t('orders.mesSecret')} value={secret}
              onChange={e => setSecret(e.target.value)} style={{ ...inputStyle, width: 260 }} autoComplete="off" />
            <button type="button" style={btnStyle} disabled={secret.length < 16 || mes.isPending}
              onClick={() => mes.mutate(secret, { onSuccess: () => setSecret('') })}>{t('orders.save')}</button>
            {setup.mes.secret_set && <button type="button" style={btnStyle} onClick={() => mes.mutate(null)}>{t('orders.disconnect')}</button>}
          </div>
          <Err e={mes.error} />
        </div>
        <div>
          <div style={{ fontWeight: 600, fontSize: 13 }}>{t('orders.restApi')}</div>
          <p style={hint}>{t('orders.restHint')}</p>
          <pre style={{ fontSize: 11, background: 'var(--bg)', padding: 8, borderRadius: 6, overflowX: 'auto' }}>{`POST /api/v1/energy/orders/events
{"events":[{"order_id":"WO-1042","line":"L3","product":"Still water 600 ml","event":"start","ts":"2026-12-06T08:00:00+07:00"}]}`}</pre>
        </div>
        <div>
          <div style={{ fontWeight: 600, fontSize: 13 }}>{t('orders.csvImport')}</div>
          <p style={hint}>{t('orders.csvHint')}</p>
          <input type="file" accept=".csv,text/csv" aria-label={t('orders.csvImport')}
            onChange={async e => { const f = e.target.files?.[0]; if (f) csv.mutate(await f.text()); e.target.value = '' }} />
          {csv.data && (
            <div style={{ fontSize: 13, marginTop: 6 }}>
              {t('orders.csvResult', { stored: csv.data.stored, dup: csv.data.duplicates })}
              {csv.data.errors.slice(0, 10).map(x => <div key={x} style={{ color: 'var(--warn)' }}>{x}</div>)}
            </div>
          )}
          <Err e={csv.error} />
        </div>
        <div>
          <div style={{ fontWeight: 600, fontSize: 13 }}>{t('orders.demo')}</div>
          <p style={hint}>{t('orders.demoHint')}</p>
          <button type="button" style={btnStyle} disabled={demo.isPending} onClick={() => demo.mutate(!setup.demo)}>
            {setup.demo ? t('orders.stopDemo') : t('orders.loadDemo')}
          </button>
          <Err e={demo.error} />
        </div>
      </div>
    </div>
  )
}

// ── Baselines ──

function Baselines({ setup }: { setup: Setup }) {
  const { t, lang } = useT()
  const set = useSetBaseline()
  const [product, setProduct] = useState('')
  const [value, setValue] = useState('')
  return (
    <div style={cardStyle}>
      <div style={title}>{t('orders.baselines')}</div>
      <p style={hint}>{t('orders.baselinesHint')}</p>
      {Object.entries(setup.baselines).map(([p, v]) => (
        <div key={p} style={row}>
          <strong>{p}</strong> <span>{fmtPerUnit(v, lang)} kWh</span>
          <button type="button" style={btnStyle} onClick={() => set.mutate({ product: p, kwh_per_unit: null })}>{t('orders.delete')}</button>
        </div>
      ))}
      <div style={row}>
        <input aria-label={t('orders.colProduct')} placeholder={t('orders.colProduct')} value={product} onChange={e => setProduct(e.target.value)} style={{ ...inputStyle, width: 240 }} />
        <input aria-label={t('orders.kwhPerUnitPlain')} placeholder={t('orders.kwhPerUnitPlain')} value={value} inputMode="decimal" onChange={e => setValue(e.target.value)} style={{ ...inputStyle, width: 140 }} />
        <button type="button" style={btnStyle} disabled={!product.trim() || n(value) == null}
          onClick={() => set.mutate({ product: product.trim(), kwh_per_unit: n(value) }, { onSuccess: () => { setProduct(''); setValue('') } })}>
          {t('orders.save')}
        </button>
      </div>
      <Err e={set.error} />
    </div>
  )
}
