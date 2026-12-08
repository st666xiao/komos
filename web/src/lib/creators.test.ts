import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  formatCircleMembers,
  formatYearMonth,
  groupSeriesByEvent,
  pickDefaultCanonical,
} from './creators.ts'
import type { CreatorSeries } from '../api/creators.ts'

function series(id: string, title: string, created: string, event: string | null): CreatorSeries {
  return {
    id,
    libraryId: 'lib1',
    name: title,
    created,
    url: '',
    booksCount: 1,
    booksReadCount: 0,
    booksUnreadCount: 1,
    booksInProgressCount: 0,
    oneshot: true,
    deleted: false,
    event,
    metadata: {
      readingDirection: '',
      title,
      titleSort: title,
      summary: '',
      status: 'ENDED',
      tags: [],
      genres: [],
      publisher: 'CircleA',
      language: '',
      ageRating: null,
      alternateTitles: [],
    },
    booksMetadata: {
      authors: [{ name: 'AuthorA', role: 'writer' }],
      tags: [],
      releaseDate: null,
      summary: '',
    },
  }
}

test('按活动分组将最新活动排在前并把「其他」置底', () => {
  const rows = [
    series('s1', 'Beta', '2024-08-01T00:00:00Z', 'C104'),
    series('s2', 'Alpha', '2024-12-30T00:00:00Z', 'C105'),
    series('s3', 'Misc', '2025-01-10T00:00:00Z', null),
    series('s4', 'Gamma', '2024-12-29T00:00:00Z', 'C105'),
  ]
  const recent = groupSeriesByEvent(rows, 'recent')
  assert.deepEqual(recent.map(g => g.event), ['C105', 'C104', '其他'])
  assert.deepEqual(recent[0].items.map(s => s.id), ['s2', 's4'])

  const byName = groupSeriesByEvent(rows, 'name')
  assert.deepEqual(byName[0].items.map(s => s.id), ['s2', 's4'])
  assert.deepEqual(groupSeriesByEvent([rows[3], rows[1]], 'name')[0].items.map(s => s.id), ['s2', 's4'])
})

test('同一系列的活动按编号新到旧，不受入库时间影响', () => {
  const rows = [
    series('a', 'A', '2026-11-27T10:00:00Z', 'C104'),
    series('b', 'B', '2026-11-01T10:00:00Z', 'C105'),
    series('c', 'C', '2026-11-20T10:00:00Z', 'COMIC1☆23'),
    series('d', 'D', '2026-11-02T10:00:00Z', 'COMIC1☆24'),
  ]
  const order = groupSeriesByEvent(rows, 'recent').map(g => g.event)
  assert.ok(order.indexOf('C105') < order.indexOf('C104'))
  assert.ok(order.indexOf('COMIC1☆24') < order.indexOf('COMIC1☆23'))
})

test('社团成员格式化与年月格式化', () => {
  assert.equal(formatCircleMembers(['水野みずの', 'ゲスト作家'], 2), '水野みずの、ゲスト作家')
  assert.equal(formatCircleMembers(['桜庭さくら', 'A', 'B'], 4), '桜庭さくら、ほか 3 名')
  assert.equal(formatCircleMembers([], 0), '—')
  assert.equal(formatYearMonth('2024-11-15T10:00:00Z'), '2024-11')
  assert.equal(formatYearMonth(null), '—')
})

test('默认规范名选择已勾选里作品最多的名字', () => {
  const canonical = pickDefaultCanonical([
    { name: 'みずの', booksCount: 6, checked: true },
    { name: '水野みずの', booksCount: 13, checked: true },
    { name: '水野', booksCount: 20, checked: false },
  ], 'みずの')
  assert.equal(canonical, '水野みずの')
})
