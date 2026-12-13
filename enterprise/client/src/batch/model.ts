/** Pure helpers of the batch reports panel (tested in tests/batchReports.test.ts). */

export interface Cell { name: string; unit: string; value: number | null; decimals: number; text?: string }

/** The browser's whole-hour UTC offset as the server's `tz` (`+07:00`). */
export function browserTz(date = new Date()): string {
  const min = -date.getTimezoneOffset()
  const h = Math.trunc(min / 60)
  return `${h < 0 ? '-' : '+'}${String(Math.abs(h)).padStart(2, '0')}:00`
}

/** `YYYY-MM-DD` of `date` in the browser's time zone. */
export function localDate(date = new Date()): string {
  const p = (n: number) => String(n).padStart(2, '0')
  return `${date.getFullYear()}-${p(date.getMonth() + 1)}-${p(date.getDate())}`
}

export function fmtCell(c: Cell): string {
  if (c.text) return c.text
  if (c.value == null) return '–'
  const d = Math.max(0, Math.min(4, c.decimals))
  return `${c.value.toFixed(d)}${c.unit ? ` ${c.unit}` : ''}`
}

export const mins = (secs: number | null | undefined) => (secs == null ? '–' : `${Math.round(secs / 60)} min`)

/** `HH:MM` of a Unix time at a fixed offset (seconds). */
export function clock(ts: number, offset: number): string {
  return new Date((ts + offset) * 1000).toISOString().slice(11, 16)
}

/** The kinds of unit in a report, in order of first appearance. */
export function kindsOf(units: { kind: string }[]): string[] {
  const out: string[] = []
  for (const u of units) if (!out.includes(u.kind)) out.push(u.kind)
  return out
}

/** The query of a report for one kind (`''`: every unit). */
export function withKind(query: string, kind: string): string {
  return kind ? `${query}&kind=${encodeURIComponent(kind)}` : query
}
