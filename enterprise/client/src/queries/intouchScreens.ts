import { useMutation, useQueryClient } from '@tanstack/react-query'
import { fetchOk } from '@voltrus/core/queries/fetch'
import type { ConvertResult } from '../intouch/model'

export interface ConvertInput {
  app: File
  dbdump?: File | null
  options: Record<string, unknown>
  apply: boolean
}

/** POST /api/v1/import/intouch-screens: preview (dry run) or import. */
export function useConvertScreens() {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: async (input: ConvertInput): Promise<ConvertResult> => {
      const form = new FormData()
      form.append('app', input.app)
      if (input.dbdump) form.append('dbdump', input.dbdump)
      form.append('options', JSON.stringify(input.options))
      form.append('apply', input.apply ? 'true' : 'false')
      const res = await fetchOk('/api/v1/import/intouch-screens', { method: 'POST', body: form })
      return res.json()
    },
    onSuccess: (r) => {
      if (r.applied) qc.invalidateQueries()
    },
  })
}
