import assert from 'node:assert/strict'
import { test } from 'node:test'
import { dailyOrder, issueDate } from './daily.ts'

test('日选与返回顺序无关，并在本地日期跨天时轮换', () => {
  const books = ['a', 'b', 'c', 'd']
  const day = issueDate(new Date(2026, 10, 25, 23, 59))
  assert.equal(day, issueDate(new Date(2026, 10, 25, 0, 1)))
  assert.equal(day + 1, issueDate(new Date(2026, 10, 26)))
  const select = (pool: string[], edition: number, user = 'reader-a') =>
    dailyOrder(pool, edition, user, 'books', x => x)
  const first = select(books, day)
  assert.deepEqual(select([...books].reverse(), day), first)
  assert.equal(select(books, day + 1)[0], first[1])
  assert.notDeepEqual(select(books, day, 'reader-b'), first)
  assert.deepEqual(select([], day), [])
  assert.deepEqual(select(['a'], day), ['a'])
})
