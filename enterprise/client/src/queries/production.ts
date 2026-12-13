import { useQuery } from '@tanstack/react-query'
import { fetchJson } from '@voltrus/core/queries/fetch'
import type { LineReport } from '../production/model'

export type { LineReport }
export interface ProductionReport {
  from: number; to: number; computed_at: number; tz: string; offset_secs: number; date: string
  lines: LineReport[]
  meters: { label: string; unit: string; reference: string; first: number | null; last: number | null; delta: number | null }[]
  warnings: string[]
}

export const PRODUCTION_BASE = '/api/v1/production'

export function useProductionReport(query: string) {
  return useQuery({
    queryKey: ['production-report', query],
    queryFn: () => fetchJson<ProductionReport>(`${PRODUCTION_BASE}/report?${query}`),
    refetchInterval: 60_000,
  })
}
