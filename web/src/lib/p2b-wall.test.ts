import assert from 'node:assert/strict'
import { test } from 'node:test'
import { missingVolumeNumbers } from './series-volumes.ts'
import { arrivalRemaining, bookArrival, seriesArrival } from './wall-arrivals.ts'

test('新到缎带在入库七天时到期，打开过的单本或系列没有缎带', () => {
  const created = '2026-12-01T00:00:00Z'
  const book = { created, deleted: false, readProgress: null }
  const series = { created, deleted: false, booksCount: 2, booksReadCount: 0, booksInProgressCount: 0 }
  assert.equal(arrivalRemaining(bookArrival(book), Date.parse('2026-12-07T23:59:59.999Z')), 1)
  assert.equal(arrivalRemaining(bookArrival(book), Date.parse('2026-12-08T00:00:00Z')), 0)
  assert.equal(arrivalRemaining(bookArrival(book), Date.parse('2026-11-30T23:59:59Z')), 0)
  assert.equal(bookArrival({ ...book, readProgress: { page: 1, completed: false, readDate: created, deviceName: null } }), undefined)
  assert.equal(seriesArrival(series), created)
  assert.equal(seriesArrival({ ...series, booksInProgressCount: 1 }), undefined)
  assert.equal(seriesArrival({ ...series, booksReadCount: 1 }), undefined)
})

test('缺卷按整数卷号去重，摘要和占位可分别获取需要的范围', () => {
  const missing = missingVolumeNumbers(17, [5, 1, 3, 5, 3.5, 0, 99])
  assert.equal(missing.count, 14)
  assert.deepEqual(missing.between(1, 17, 10), [2, 4, 6, 7, 8, 9, 10, 11, 12, 13])
  assert.deepEqual(missing.between(15, 20), [15, 16, 17])
  assert.equal(missingVolumeNumbers(null, [1, 3, 5]).count, 0)
  assert.deepEqual(missingVolumeNumbers(1_000_000_000, [1, 2]).between(1, 120, 3), [3, 4, 5])
})
