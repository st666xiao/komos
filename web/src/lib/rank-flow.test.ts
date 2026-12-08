import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  deltaMap,
  deltaText,
  freshness,
  hasTodayFlow,
  isNewEntry,
  isSameLocalDay,
  isTodayDate,
  refreshProgress,
  relativeDayLabel,
  snapshotHintDates,
} from './rank-flow.ts'

test('freshness 按本地日期与 24 小时阈值格式化', () => {
  const now = new Date(2026, 11, 1, 10, 30, 0).getTime()
  assert.deepEqual(freshness(null, now), { text: '尚未刷新', old: true })
  assert.deepEqual(freshness(0, now), { text: '尚未刷新', old: true })

  const todaySec = Math.floor(new Date(2026, 11, 1, 4, 12, 0).getTime() / 1000)
  assert.deepEqual(freshness(todaySec, now), { text: '今天 04:12', old: false })

  const yesterdayRecent = new Date(2026, 10, 30, 12, 0, 0).getTime()
  assert.deepEqual(freshness(yesterdayRecent, now), { text: '昨天 12:00', old: false })

  const yesterdayOld = new Date(2026, 10, 30, 8, 0, 0).getTime()
  assert.deepEqual(freshness(yesterdayOld, now), { text: '昨天 08:00', old: true })

  const threeDaysAgo = new Date(2026, 10, 28, 9, 0, 0).getTime()
  assert.deepEqual(freshness(threeDaysAgo, now), { text: '3 天前', old: true })
})

test('refreshProgress 计算 0..1 区间进度', () => {
  assert.equal(refreshProgress(null), 0)
  assert.equal(refreshProgress({ galleries: 0, due: 0 }), 0)
  assert.equal(refreshProgress({ galleries: 1000, due: 250 }), 0.75)
  assert.equal(refreshProgress({ galleries: 1000, due: 1200 }), 0)
  assert.equal(refreshProgress({ galleries: 1000, due: -5 }), 1)
})

test('isNewEntry 兼容秒/毫秒时间戳', () => {
  const now = Date.UTC(2026, 11, 1, 12, 0, 0)
  const twoDaysAgoSec = Math.floor((now - 2 * 86_400_000) / 1000)
  const eightDaysAgoMs = now - 8 * 86_400_000
  assert.equal(isNewEntry(twoDaysAgoSec, now, 7), true)
  assert.equal(isNewEntry(twoDaysAgoSec * 1000, now, 7), true)
  assert.equal(isNewEntry(eightDaysAgoMs, now, 7), false)
  assert.equal(isNewEntry(now + 1000, now, 7), false)
  assert.equal(isNewEntry(null, now, 7), false)
})

test('deltaText 与 deltaMap 格式化涨跌', () => {
  assert.equal(deltaText(null), '')
  assert.equal(deltaText(0.04), '')
  assert.equal(deltaText(-0.049), '')
  assert.equal(deltaText(0.18), '▲.18')
  assert.equal(deltaText(-0.12), '▼.12')
  assert.equal(deltaText(1.25), '▲1.25')
  assert.equal(deltaText(0.02, 0), '▲.02')

  const map = deltaMap([
    { book_id: 'b1', delta: 0.15 },
    { book_id: 'b2', delta: null },
    { book_id: 'b3', delta: -0.2 },
  ])
  assert.equal(map.get('b1'), 0.15)
  assert.equal(map.has('b2'), false)
  assert.equal(map.get('b3'), -0.2)
})

test('hasTodayFlow、isSameLocalDay、isTodayDate 与 relativeDayLabel', () => {
  const now = new Date(2026, 11, 1, 10, 0, 0).getTime()
  const todaySec = Math.floor(new Date(2026, 11, 1, 4, 0, 0).getTime() / 1000)
  const yesterdaySec = Math.floor(new Date(2026, 10, 30, 20, 0, 0).getTime() / 1000)

  assert.equal(isSameLocalDay(todaySec, now), true)
  assert.equal(isSameLocalDay(yesterdaySec, now), false)
  assert.equal(
    hasTodayFlow({ last: { at: todaySec, refreshed: 100, changed: 2, new_high: 0 } }, now),
    true,
  )
  assert.equal(
    hasTodayFlow({ last: { at: todaySec, refreshed: 100, changed: 0, new_high: 0 } }, now),
    false,
  )
  assert.equal(
    hasTodayFlow({ last: { at: yesterdaySec, refreshed: 100, changed: 5, new_high: 1 } }, now),
    false,
  )

  assert.equal(isTodayDate('2026-12-01', now), true)
  assert.equal(isTodayDate('2026-11-30', now), false)
  assert.equal(relativeDayLabel(todaySec, now), '今天')
  assert.equal(relativeDayLabel(yesterdaySec, now), '昨天')
  assert.equal(relativeDayLabel(new Date(2026, 10, 28, 12, 0, 0).getTime(), now), '3 天前')
})

test('snapshotHintDates 生成起始、次日与一周后提示日期', () => {
  assert.deepEqual(snapshotHintDates('2026-11-28'), {
    start: '11 月 28 日',
    tomorrow: '11 月 29 日',
    week: '12 月 5 日',
  })
})
