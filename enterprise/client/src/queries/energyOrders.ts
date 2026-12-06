import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { fetchJson, fetchOk } from '@voltrus/core/queries/fetch'
import type { OrderRow, Report, Setup, TouTariff, WoLine, WoMeter } from '../energy/ordersModel'

const KEY = ['energy-orders'] as const
const BASE = '/api/v1/energy/orders'

/** Writes report the server's error message. */
const send = async <R,>(url: string, init: RequestInit): Promise<R> => (await fetchOk(url, init)).json()

const json = (method: string, body: unknown): RequestInit => ({
  method,
  headers: { 'Content-Type': 'application/json' },
  body: JSON.stringify(body),
})

export function useOrdersSetup() {
  return useQuery({ queryKey: [...KEY, 'setup'], queryFn: () => fetchJson<Setup>(`${BASE}/setup`) })
}

export function useOrdersReport(query: string | null) {
  return useQuery({
    queryKey: [...KEY, 'report', query],
    queryFn: () => fetchJson<Report>(`${BASE}/report?${query}`),
    enabled: query != null,
    refetchInterval: 60_000,
  })
}

export interface OrderEvents {
  order: OrderRow
  events: { key: string; source: string; event: { kind: string; ts: number; station: string; qty_good: number; qty_reject: number } }[]
}

export function useOrderEvents(id: number | null) {
  return useQuery({
    queryKey: [...KEY, 'events', id],
    queryFn: () => fetchJson<OrderEvents>(`${BASE}/items/${id}/events`),
    enabled: id != null,
  })
}

export const reportUrl = (query: string, ext: 'csv' | 'pdf') => `${BASE}/report.${ext}?${query}`

function useM<T, R = unknown>(fn: (input: T) => Promise<R>) {
  const qc = useQueryClient()
  return useMutation({ mutationFn: fn, onSuccess: () => qc.invalidateQueries({ queryKey: KEY }) })
}

const save = <T extends { id: number }>(path: string) => (x: T) =>
  send<T>(x.id > 0 ? `${BASE}/${path}/${x.id}` : `${BASE}/${path}`, json(x.id > 0 ? 'PUT' : 'POST', x))
const del = (path: string) => (id: number) => send<unknown>(`${BASE}/${path}/${id}`, { method: 'DELETE' })

export const useSaveTariff = () => useM(save<TouTariff>('tariffs'))
export const useDeleteTariff = () => useM(del('tariffs'))
export const useSaveMeter = () => useM(save<WoMeter>('meters'))
export const useDeleteMeter = () => useM(del('meters'))
export const useSaveLine = () => useM(save<WoLine>('lines'))
export const useDeleteLine = () => useM(del('lines'))
export const useDeleteOrder = () => useM(del('items'))
export const useSetBaseline = () =>
  useM((b: { product: string; kwh_per_unit: number | null }) => send(`${BASE}/baselines`, json('PUT', b)))
export const useSetMesSecret = () =>
  useM((secret: string | null) => send(`${BASE}/mes`, json('PUT', { secret })))
export const useDemo = () =>
  useM((on: boolean) => send<{ demo: boolean; samples: number }>(`${BASE}/demo`, json('POST', { on })))
export const useImportCsv = () =>
  useM((text: string) =>
    send<{ stored: number; duplicates: number; errors: string[] }>(`${BASE}/import`, {
      method: 'POST', headers: { 'Content-Type': 'text/csv' }, body: text,
    }))
export const useHmi = () =>
  useM((x: { line: number; action: string; order_id?: string; product?: string; qty_good?: number; qty_reject?: number }) =>
    send(`${BASE}/lines/${x.line}/hmi`, json('POST', x)))
