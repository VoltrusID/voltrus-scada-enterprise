import { useQuery } from '@tanstack/react-query'
import { fetchJson } from '@voltrus/core/queries/fetch'

export interface StepTime { name: string; secs: number }
import type { Cell } from '../batch/model'
export type { Cell }
export interface ConditionResult { name: string; unit: string; decimals: number; min: number | null; max: number | null; reached: number | null }
export interface CheckResult {
  name: string; step: string; ran: boolean; required: boolean; step_secs: number; held_secs: number
  need_secs: number | null; pass: boolean | null; conditions: ConditionResult[]
}
export interface BatchRow {
  number: number | null; start: number; end: number | null; duration_secs: number
  steps: StepTime[]; values: Cell[]; checks: CheckResult[]; result: 'pass' | 'fail' | null
}
export interface UnitReport {
  unit: string; kind: string; title: string; report_title: string | null; batches: BatchRow[]; running: BatchRow | null
  summary: { batches: number; passed: number; failed: number; avg_cycle_secs: number | null; avg_step_secs: StepTime[]; values: Cell[] }
}
export interface BatchReport {
  from: number; to: number; computed_at: number; tz: string; offset_secs: number; title: string
  units: UnitReport[]
  kinds: { kind: string; batches: number; passed: number; failed: number; values: Cell[] }[]
  meters: { label: string; unit: string; reference: string; first: number | null; last: number | null; delta: number | null }[]
  warnings: string[]
}

export const BATCH_BASE = '/api/v1/batch'

export function useBatchReport(query: string, enabled = true) {
  return useQuery({
    queryKey: ['batch-report', query],
    enabled,
    queryFn: () => fetchJson<BatchReport>(`${BATCH_BASE}/report?${query}`),
    refetchInterval: 60_000,
  })
}
