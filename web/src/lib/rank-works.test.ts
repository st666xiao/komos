import assert from 'node:assert/strict'
import { test } from 'node:test'
import { groupRankBooks, hasRead, lastReadTime, sortedRatingGroups } from './rank-works.ts'

function book(id: string, title: string, readDate?: string, completed = false) {
  return {
    id, name: title, metadata: { title, tags: [] }, created: '2026-01-01',
    readProgress: readDate ? { page: 2, completed, readDate } : null,
  }
}

test('作品键和 DLsite 键可以跨版本传递，销量取最大值', () => {
  const ratings = {
    a: { w: 't:work', eh: 4.5, dl_count: 80 },
    b: { w: 't:work', w2: 'dl:RJ1', dl: 4.7, dl_count: 100 },
    c: { w2: 'dl:RJ1', eh: 4.9, dl_count: 90 },
    d: { eh: 4.1 },
  }
  const [work, other] = sortedRatingGroups(ratings, 'eh')
  assert.deepEqual(work.ids, ['a', 'b', 'c'])
  assert.deepEqual(work.rating, { eh: 4.9, dl: 4.7, dl_count: 100 })
  assert.deepEqual(other.ids, ['d'])
  assert.equal(sortedRatingGroups(ratings, 'eh', true)[0].key, 'b:d')
})

test('封面优先在读版本，读完时间只取完成版本的最近日期', () => {
  const [work] = groupRankBooks([
    book('a', '中文', '2026-02-01', true),
    book('b', '原版', '2026-03-01'),
    book('c', '英文', '2026-01-01', true),
  ], { a: { w: 't:work' }, b: { w: 't:work' }, c: { w: 't:work' } })
  assert.equal(work.book.id, 'b')
  assert.ok(work.books.some(hasRead))
  assert.equal(lastReadTime(work), Date.parse('2026-02-01'))
  assert.equal(hasRead(book('d', '未读')), false)
})
