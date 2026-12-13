import assert from 'node:assert/strict'
import { test } from 'node:test'
import { browserTz, clock, fmtCell, localDate, mins } from '../src/batch/model.ts'

test('values print with their decimals and unit, missing ones as a dash', () => {
  assert.equal(fmtCell({ name: 'Olein', unit: 't', value: 22.84, decimals: 1 }), '22.8 t')
  assert.equal(fmtCell({ name: 'Batch', unit: '', value: 481, decimals: 0 }), '481')
  assert.equal(fmtCell({ name: 'x', unit: '%', value: null, decimals: 1 }), '–')
  assert.equal(fmtCell({ name: 'x', unit: '', value: 1.23456789, decimals: 12 }), '1.2346')
})

test('minutes, clock times and dates', () => {
  assert.equal(mins(2160), '36 min')
  assert.equal(mins(null), '–')
  assert.equal(clock(1_797_094_800, 7 * 3600), '00:00')
  assert.equal(clock(1_797_094_800 + 90 * 60, 7 * 3600), '01:30')
  assert.match(localDate(new Date(2026, 11, 3)), /^2026-12-03$/)
  assert.match(browserTz(), /^[+-]\d\d:00$/)
})

test('named values print their name; kinds keep their order; a kind narrows the query', async () => {
  const { kindsOf, withKind } = await import('../src/batch/model.ts')
  assert.equal(fmtCell({ name: 'Object', unit: '', value: 4, decimals: 0, text: 'MX-201 Mixing tank' }), 'MX-201 Mixing tank')
  assert.deepEqual(kindsOf([{ kind: 'cip' }, { kind: 'divert' }, { kind: 'cip' }, { kind: 'mixing' }]), ['cip', 'divert', 'mixing'])
  assert.equal(withKind('date=2026-12-13', ''), 'date=2026-12-13')
  assert.equal(withKind('date=2026-12-13', 'cip'), 'date=2026-12-13&kind=cip')
})
