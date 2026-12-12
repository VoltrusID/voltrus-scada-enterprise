/** The converter's answer (enterprise/src/intouch_screens). */

export interface Loss { object: string; what: string; reason: string; detail: string; visible: boolean }

export interface WindowReport {
  number: number; name: string; screen: string; kind: string; format: number | null
  width: number; height: number; objects: number; converted: number; partial: number
  placeholders: number; dropped: number; scripts: number; losses: Loss[]
}

export interface Totals {
  windows: number; windows_failed: number; objects: number; converted: number; partial: number
  placeholders: number; dropped: number; mapped_pct: number; fully_converted_pct: number
  images: number; image_uses: number; script_stubs: number; actions_from_scripts: number; tag_names_known: number
}

export interface ConvertReport {
  totals: Totals
  by_reason: Record<string, number>
  placeholders_by_reason: Record<string, number>
  failed: [number, string][]
  notes: string[]
  windows: WindowReport[]
}

export interface ConvertResult {
  applied: boolean
  report: ConvertReport
  report_markdown: string
  plan: { totals: { create: number; update: number; delete: number; unchanged: number } }
}

/** Reasons sorted by count, largest first. */
export function reasonRows(r: ConvertReport): { reason: string; all: number; shown: number }[] {
  return Object.entries(r.by_reason)
    .map(([reason, all]) => ({ reason, all, shown: r.placeholders_by_reason[reason] ?? 0 }))
    .sort((a, b) => b.all - a.all || a.reason.localeCompare(b.reason))
}

export function mappedPct(w: WindowReport): number {
  return w.objects === 0 ? 100 : Math.round((1000 * (w.converted + w.partial)) / w.objects) / 10
}

/** Converter options as the server reads them. */
export function optionsBody(o: { prefix: string; markers: boolean; includeTags: boolean }) {
  return { screen_prefix: o.prefix.trim(), markers: o.markers, include_tags: o.includeTags }
}
