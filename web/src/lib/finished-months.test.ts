import assert from 'node:assert/strict'
import { test } from 'node:test'
import { finishYears, monthBounds, monthCounts } from './finished-months.ts'

const now = new Date(2026, 10, 30, 12)
const counts = Array.from({ length: 12 }, (_, month) => month)

test('月份按本地时间切，第一条记录之前和未来的月份没有数', () => {
  assert.deepEqual(monthBounds(2026).at(-1), new Date(2027, 0, 1))
  const first = new Date(2026, 2, 5).toISOString()
  assert.deepEqual(monthCounts(2026, counts, first, now), [null, null, 2, 3, 4, 5, 6, 7, 8, 9, 10, null])
  assert.deepEqual(monthCounts(2026, counts, null, now), [...Array(10).fill(null), 10, null])
})

test('年份从今年列到第一条记录那年', () => {
  assert.deepEqual(finishYears(new Date(2024, 5, 1).toISOString(), now), [2026, 2025, 2024])
  assert.deepEqual(finishYears(null, now), [2026])
})
