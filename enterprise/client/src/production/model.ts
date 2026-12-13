/** Pure helpers of the production reports panel (tested in tests/productionReports.test.ts). */
import type { Cell } from '../batch/model.ts'

export interface Period {
  name: string; from: number; to: number; partial: boolean
  running_min: number | null; covered_min: number
  values: Cell[]; derived: Cell[]
}
export interface LineReport { line: string; kind: string; shifts: Period[]; day: Period }

/** One table row: a figure's name and unit, then its cell per period (shifts, then the day). */
export interface Row { name: string; unit: string; cells: (Cell | null)[] }

function running(p: Period): Cell | null {
  return p.running_min == null ? null : { name: 'Running', unit: 'min', value: p.running_min, decimals: 0 }
}

/** Rows of a line's table: running time and values (`key: 'values'`) or the derived figures. */
export function tableRows(l: LineReport, key: 'values' | 'derived'): Row[] {
  const periods = [...l.shifts, l.day]
  const first = periods[0]
  const names = key === 'values'
    ? [...(running(first) ? ['Running'] : []), ...first.values.map(c => c.name)]
    : first.derived.map(c => c.name)
  return names.map(name => {
    const cells = periods.map(p => {
      if (name === 'Running' && key === 'values') return running(p)
      return p[key].find(c => c.name === name) ?? null
    })
    const unit = cells.find(c => c)?.unit ?? ''
    return { name, unit, cells }
  })
}

/** A cell's number with its decimals and no unit (the unit has its own column). */
export function fmtNum(c: Cell | null): string {
  if (!c || c.value == null) return '–'
  const d = Math.max(0, Math.min(4, c.decimals))
  return c.value.toLocaleString('en-US', { minimumFractionDigits: d, maximumFractionDigits: d })
}

/** The figure by name in a period's values or derived figures. */
export function figure(p: Period, name: string): Cell | null {
  return p.values.find(c => c.name === name) ?? p.derived.find(c => c.name === name) ?? null
}
