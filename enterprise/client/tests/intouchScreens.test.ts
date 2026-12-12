import assert from 'node:assert/strict'
import { test } from 'node:test'
import { mappedPct, optionsBody, reasonRows, type ConvertReport, type WindowReport } from '../src/intouch/model.ts'

test('reasons are listed largest first with their on-screen count', () => {
  const r = { by_reason: { trend: 2, script_stub: 5, missing_window: 2 }, placeholders_by_reason: { trend: 2, missing_window: 1 } } as unknown as ConvertReport
  assert.deepEqual(reasonRows(r), [
    { reason: 'script_stub', all: 5, shown: 0 },
    { reason: 'missing_window', all: 2, shown: 1 },
    { reason: 'trend', all: 2, shown: 2 },
  ])
})

test('a window maps converted and partial parts; an empty one is complete', () => {
  assert.equal(mappedPct({ objects: 3, converted: 1, partial: 1 } as WindowReport), 66.7)
  assert.equal(mappedPct({ objects: 0, converted: 0, partial: 0 } as WindowReport), 100)
})

test('options use the server names and a trimmed prefix', () => {
  assert.deepEqual(optionsBody({ prefix: ' it_ ', markers: false, includeTags: true }), { screen_prefix: 'it_', markers: false, include_tags: true })
})
