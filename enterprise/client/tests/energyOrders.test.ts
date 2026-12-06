import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  baselineTone, fmtHours, fmtPct, fmtPerUnit, fmtTime, offsetOf, parseWindow, reportQuery, totals, windowText,
  type OrderRow,
} from '../src/energy/ordersModel.ts'

test('tariff windows parse with optional weekdays and print back', () => {
  assert.deepEqual(parseWindow('18:00-22:00'), { start: '18:00', end: '22:00', days: [] })
  assert.deepEqual(parseWindow(' 7:00 - 23:00 1-5 '), { start: '07:00', end: '23:00', days: [1, 2, 3, 4, 5] })
  assert.deepEqual(parseWindow('22:00-06:00 5,6')?.days, [5, 6])
  assert.equal(parseWindow('18-22'), null)
  assert.equal(parseWindow('18:00-22:00 0-8'), null)
  assert.equal(windowText({ start: '17:00', end: '20:00', days: [1, 2, 3, 4, 5] }), '17:00-20:00 1-5')
  assert.equal(windowText({ start: '22:00', end: '06:00', days: [6, 5] }), '22:00-06:00 5-6')
  assert.equal(windowText({ start: '22:00', end: '06:00', days: [1, 3] }), '22:00-06:00 1,3')
})

test('time zones and local times', () => {
  assert.equal(offsetOf('Asia/Jakarta'), 7 * 3600)
  assert.equal(offsetOf('+01:00'), 3600)
  assert.equal(offsetOf('UTC-5'), -5 * 3600)
  assert.equal(fmtTime(1_793_552_400, 7 * 3600), '2026-11-02 00:00')
  assert.equal(fmtTime(null, 0), '-')
})

test('report ranges cover whole local days', () => {
  const q = new URLSearchParams(reportQuery('2026-11-02', '2026-11-02', 7 * 3600, 3))
  assert.equal(q.get('from'), '1793552400')
  assert.equal(q.get('to'), String(1_793_552_400 + 86_400))
  assert.equal(q.get('line'), '3')
})

test('formatting', () => {
  assert.equal(fmtHours(9000), '2h 30m')
  assert.equal(fmtHours(3599), '1h 00m')
  assert.equal(fmtPct(12.345), '+12.3%')
  assert.equal(fmtPct(null), '-')
  assert.equal(fmtPerUnit(0.031234, 'en'), '0.0312')
  assert.equal(fmtPerUnit(null, 'en'), '-')
  assert.equal(baselineTone(8), 'bad')
  assert.equal(baselineTone(-3), 'good')
  assert.equal(baselineTone(1), 'neutral')
})

test('totals skip missing cost and CO2', () => {
  const row = (kwh: number, cost: number | null) => ({ kwh, qty_good: 10, cost, co2_kg: null }) as unknown as OrderRow
  const t = totals([row(5, 100), row(3, null)])
  assert.equal(t.kwh, 8)
  assert.equal(t.cost, 100)
  assert.equal(t.hasCost, true)
  assert.equal(t.hasCo2, false)
})
