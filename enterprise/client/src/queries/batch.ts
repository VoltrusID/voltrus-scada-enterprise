import { useQuery } from '@tanstack/react-query'
import { fetchJson } from '@voltrus/core/queries/fetch'

export interface StepTime { name: string; secs: number }
import type { Cell } from '../batch/model'
export type { Cell }
export interface BatchRow {
  number: number | null; start: number; end: number | null; duration_secs: number
  steps: StepTime[]; values: Cell[]
}
export interface UnitReport {
  unit: string; kind: string; batches: BatchRow[]; running: BatchRow | null
  summary: { batches: number; avg_cycle_secs: number | null; avg_step_secs: StepTime[]; values: Cell[] }
}
export interface BatchReport {
  from: number; to: number; computed_at: number; tz: string; offset_secs: number
  units: UnitReport[]
  kinds: { kind: string; batches: number; values: Cell[] }[]
  meters: { label: string; unit: string; reference: string; first: number | null; last: number | null; delta: number | null }[]
  warnings: string[]
}

export const BATCH_BASE = '/api/v1/batch'

export function useBatchReport(query: string) {
  return useQuery({
    queryKey: ['batch-report', query],
    queryFn: () => fetchJson<BatchReport>(`${BATCH_BASE}/report?${query}`),
    refetchInterval: 60_000,
  })
}
