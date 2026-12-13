import assert from 'node:assert/strict'
import { test } from 'node:test'
import { figure, fmtNum, tableRows } from '../src/production/model.ts'
import type { LineReport, Period } from '../src/production/model.ts'

const period = (name: string, feed: number | null, running: number | null): Period => ({
  name, from: 0, to: 28800, partial: false, running_min: running, covered_min: 480,
  values: [{ name: 'Crude oil fed', unit: 't', value: feed, decimals: 1 }],
  derived: [{ name: 'Refining loss', unit: '%', value: feed == null ? null : 4.95, decimals: 2 }],
})

test('a row per figure with a cell per shift and the day', () => {
  const l: LineReport = { line: 'Line 1', kind: 'physical_refinery', shifts: [period('Shift 1', 200, 480), period('Shift 2', null, 0)], day: period('Day', 200, 480) }
  const rows = tableRows(l, 'values')
  assert.deepEqual(rows.map(r => r.name), ['Running', 'Crude oil fed'])
  assert.equal(rows[1].unit, 't')
  assert.deepEqual(rows[1].cells.map(fmtNum), ['200.0', '–', '200.0'])
  assert.deepEqual(rows[0].cells.map(fmtNum), ['480', '0', '480'])
  const derived = tableRows(l, 'derived')
  assert.deepEqual(derived[0].cells.map(fmtNum), ['4.95', '–', '4.95'])
  assert.equal(figure(l.day, 'Refining loss')?.value, 4.95)
  assert.equal(figure(l.day, 'nope'), null)
})

test('numbers group thousands and keep their decimals', () => {
  assert.equal(fmtNum({ name: 'x', unit: 'kWh', value: 10432.4, decimals: 0 }), '10,432')
  assert.equal(fmtNum(null), '–')
})
