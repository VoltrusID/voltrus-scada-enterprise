// Types and pure helpers of "Energy per order" (server: enterprise/src/energy/orders).

export type Rule = 'runtime' | 'quantity' | 'fixed'

export interface TouWindow { start: string; end: string; days: number[] }
export interface TouBand { name: string; rate: number; windows: TouWindow[] }
export interface TouTariff {
  id: number; name: string; currency: string; timezone: string; bands: TouBand[]; note: string
}

export interface WoMeter {
  id: number; name: string; device_id: string; kwh_metric: string
  multiplier: number; rollover: number | null; max_gap_secs: number
}

export interface PlcBinding {
  device_id: string; order_metric: string; running_metric: string
  good_metric?: string | null; reject_metric?: string | null
  order_prefix?: string; product_metric?: string | null; products?: Record<string, string>
}

export interface WoLine {
  id: number; name: string; codes: string[]; tariff_id: number | null; rule: Rule
  changeover_max_secs: number; demand_secs: number; co2_kg_per_kwh: number | null; unit: string
  plc: PlcBinding | null; meters: { meter_id: number; weight: number }[]
}

export interface Setup {
  lines: WoLine[]; meters: WoMeter[]; tariffs: TouTariff[]; baselines: Record<string, number>
  presets: Record<string, TouTariff>; rules: Rule[]
  mes: { path: string; event: string; secret_set: boolean; secret_hint: string | null }
  demo: boolean; max_range_days: number
}

export interface BandUse { kwh: number; cost: number }

export interface OrderRow {
  id: number; ext_id: string; line_id: number; line: string; product: string; source: string
  start: number | null; end: number | null; running: boolean; runtime_secs: number
  qty_good: number; qty_reject: number; unit: string; kwh: number; kwh_per_good_unit: number | null
  peak_kw: number | null; cost: number | null; currency: string | null; bands: Record<string, BandUse>
  co2_kg: number | null; paused_kwh: number; changeover_kwh: number; changeover_cost: number | null
  baseline_kwh_per_unit: number | null; baseline_source: 'configured' | 'best_order' | null
  vs_baseline_pct: number | null; quality: 'ok' | 'estimated' | 'incomplete'; flags: string[]
  kwh_estimated: number; gap_secs: number; missing_secs: number
}

export interface LineRow {
  id: number; name: string; unit: string; currency: string | null; order_kwh: number; paused_kwh: number
  changeover_kwh: number; changeover_cost: number | null; idle_kwh: number; idle_cost: number | null
  co2_kg: number | null; orders: number; qty_good: number; kwh_per_good_unit: number | null
}

export interface MeterRow {
  id: number; name: string; metered_kwh: number; allocated_kwh: number; kwh_estimated: number; missing_secs: number
}

export interface Report {
  from: number; to: number; computed_at: number
  orders: OrderRow[]; lines: LineRow[]; meters: MeterRow[]; warnings: string[]
}

export function fmt(v: number | null | undefined, lang: string, digits = 1): string {
  if (v == null || !Number.isFinite(v)) return '-'
  return v.toLocaleString(lang, { minimumFractionDigits: digits, maximumFractionDigits: digits })
}

export function fmtMoney(v: number | null | undefined, currency: string | null | undefined, lang: string): string {
  if (v == null || !Number.isFinite(v)) return '-'
  const digits = Math.abs(v) >= 1000 ? 0 : 2
  return `${currency ?? ''} ${v.toLocaleString(lang, { minimumFractionDigits: digits, maximumFractionDigits: digits })}`.trim()
}

/** kWh per unit needs more digits: 0.0312 kWh per bottle. */
export function fmtPerUnit(v: number | null | undefined, lang: string): string {
  if (v == null || !Number.isFinite(v)) return '-'
  const digits = v >= 10 ? 2 : v >= 1 ? 3 : 4
  return fmt(v, lang, digits)
}

export function fmtPct(v: number | null | undefined): string {
  if (v == null || !Number.isFinite(v)) return '-'
  return `${v > 0 ? '+' : ''}${v.toFixed(1)}%`
}

export function fmtHours(secs: number): string {
  const h = Math.floor(secs / 3600)
  const m = Math.round((secs % 3600) / 60)
  return m === 60 ? `${h + 1}h 00m` : `${h}h ${String(m).padStart(2, '0')}m`
}

/** A Unix time as local date and time in a fixed offset ("+07:00" style seconds). */
export function fmtTime(ts: number | null | undefined, offsetSecs: number): string {
  if (ts == null) return '-'
  const d = new Date((ts + offsetSecs) * 1000)
  const p = (n: number) => String(n).padStart(2, '0')
  return `${d.getUTCFullYear()}-${p(d.getUTCMonth() + 1)}-${p(d.getUTCDate())} ${p(d.getUTCHours())}:${p(d.getUTCMinutes())}`
}

/** Offset in seconds of the time zones the server accepts. */
export function offsetOf(tz: string | null | undefined): number {
  const t = (tz ?? '').trim()
  const named: Record<string, number> = {
    'Asia/Jakarta': 7, 'Asia/Pontianak': 7, WIB: 7, 'Asia/Makassar': 8, 'Asia/Ujung_Pandang': 8, WITA: 8,
    'Asia/Jayapura': 9, WIT: 9, UTC: 0, 'Etc/UTC': 0, Z: 0,
  }
  if (t in named) return named[t] * 3600
  const m = /^(?:UTC)?([+-])(\d{1,2})(?::00)?$/.exec(t)
  return m ? (m[1] === '-' ? -1 : 1) * Number(m[2]) * 3600 : 0
}

/** "18:00-22:00" or "17:00-20:00 1-5" (ISO weekdays, ranges and lists: "1,3,5"). */
export function parseWindow(text: string): TouWindow | null {
  const m = /^\s*(\d{1,2}:\d{2})\s*-\s*(\d{1,2}:\d{2})(?:\s+([\d,\s-]+))?\s*$/.exec(text)
  if (!m) return null
  const days: number[] = []
  for (const part of (m[3] ?? '').split(',').map(s => s.trim()).filter(Boolean)) {
    const r = /^(\d)(?:-(\d))?$/.exec(part)
    if (!r) return null
    const a = Number(r[1]); const b = Number(r[2] ?? r[1])
    if (a < 1 || b > 7 || a > b) return null
    for (let d = a; d <= b; d++) if (!days.includes(d)) days.push(d)
  }
  return { start: m[1].padStart(5, '0'), end: m[2].padStart(5, '0'), days }
}

export function windowText(w: TouWindow): string {
  if (w.days.length === 0) return `${w.start}-${w.end}`
  const d = [...w.days].sort((a, b) => a - b)
  const contiguous = d.every((v, i) => i === 0 || v === d[i - 1] + 1)
  return `${w.start}-${w.end} ${contiguous && d.length > 1 ? `${d[0]}-${d[d.length - 1]}` : d.join(',')}`
}

/** Query string of a report request: local dates → UTC instants of local midnight. */
export function reportQuery(fromDate: string, toDate: string, offsetSecs: number, line: number | null): string {
  const at = (d: string) => Math.floor(Date.parse(`${d}T00:00:00Z`) / 1000) - offsetSecs
  const q = new URLSearchParams({ from: String(at(fromDate)), to: String(at(toDate) + 86_400) })
  if (line != null) q.set('line', String(line))
  return q.toString()
}

export function dateOf(ts: number, offsetSecs: number): string {
  return fmtTime(ts, offsetSecs).slice(0, 10)
}

/** Sum the orders of a report (for the totals row). */
export function totals(rows: OrderRow[]) {
  const t = { kwh: 0, good: 0, cost: 0, co2: 0, hasCost: false, hasCo2: false }
  for (const r of rows) {
    t.kwh += r.kwh
    t.good += r.qty_good
    if (r.cost != null) { t.cost += r.cost; t.hasCost = true }
    if (r.co2_kg != null) { t.co2 += r.co2_kg; t.hasCo2 = true }
  }
  return t
}

/** Red when an order used clearly more than its baseline, green when less. */
export function baselineTone(pct: number | null): 'bad' | 'good' | 'neutral' {
  if (pct == null) return 'neutral'
  if (pct > 5) return 'bad'
  if (pct < -2) return 'good'
  return 'neutral'
}
