import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  compactCount,
  formatBgmCacheStatus,
  formatBgmEvidence,
  formatFinishedDate,
  formatFollowingBadge,
  formatFollowingRange,
  formatRelativeDay,
  groupBgmAuthors,
  isAtEpubEnd,
} from './g7a.ts'

test('追更角标与新到范围文案按卷和话区分', () => {
  assert.equal(formatFollowingBadge(2, 'volume'), '+2 卷')
  assert.equal(formatFollowingBadge(4, 'chapter'), '+4 话')
  assert.equal(formatFollowingRange('11', '12', 2, 'volume'), '新到 第 11–12 卷')
  assert.equal(formatFollowingRange('7', '7', 1, 'volume'), '新到 第 7 卷')
  assert.equal(formatFollowingRange('41', '44', 4, 'chapter'), '新到 第 41–44 话')
  assert.equal(formatFollowingRange('', '', 2, 'volume'), '新到 2 卷')
})

test('相对日期与刚读完短日期', () => {
  const now = Date.UTC(2026, 10, 28, 12, 0, 0)
  assert.equal(formatRelativeDay('2026-11-28T03:00:00Z', now), '今天')
  assert.equal(formatRelativeDay('2026-11-27T10:00:00Z', now), '昨天')
  assert.equal(formatRelativeDay('2026-11-25T10:00:00Z', now), '3 天前')

  assert.equal(formatFinishedDate('2026-11-28T03:00:00Z', now), '今天')
  assert.equal(formatFinishedDate('2026-11-27T10:00:00Z', now), '昨天')
  assert.equal(formatFinishedDate('2026-11-24T10:00:00Z', now), '11-24')
})

test('EPUB 末页判断', () => {
  assert.equal(isAtEpubEnd(1, 1, 100), true)
  assert.equal(isAtEpubEnd(1, 10, 10), false)
  assert.equal(isAtEpubEnd(9, 10, 99), false)
  assert.equal(isAtEpubEnd(10, 10, 99), true)
  assert.equal(isAtEpubEnd(9, 10, 100), true)
})

test('Bangumi 缓存状态与秒/毫秒时间戳兼容', () => {
  const now = Date.UTC(2026, 10, 28, 12, 0, 0)
  const threeDaysAgoSec = Math.floor((now - 3 * 86_400_000) / 1000)
  assert.deepEqual(formatBgmCacheStatus(threeDaysAgoSec, false, now), {
    stale: false,
    text: '3 天前更新',
  })
  assert.deepEqual(formatBgmCacheStatus(threeDaysAgoSec * 1000, true, now), {
    stale: true,
    text: '更新失败，显示的是 3 天前的资料',
  })
  assert.deepEqual(formatBgmCacheStatus(now, false, now), {
    stale: false,
    text: '今天更新',
  })
})

test('Bangumi 作者按人合并角色、依据与大数缩写', () => {
  assert.deepEqual(
    groupBgmAuthors([
      { name: '某作者', role: '原作' },
      { name: '某作者', role: '作画' },
      { name: '某作者', role: '原作' },
      { name: '另一人', role: '' },
    ]),
    [
      { name: '某作者', roles: ['原作', '作画'] },
      { name: '另一人', roles: [] },
    ],
  )
  assert.deepEqual(
    formatBgmEvidence({ title: 0.94, platform: '漫画', exact: true }),
    ['标题 0.94', '类型 漫画', '精确匹配'],
  )
  assert.equal(compactCount(412), '412')
  assert.equal(compactCount(1284), '1.3k')
})
