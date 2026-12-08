import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  candidateBindRef,
  candidateCover,
  countUnmatched,
  filterUnmatched,
  formatCandidateEvidence,
  formatIdleStatus,
  formatUnmatchedReason,
  formatUnmatchedTime,
  isScraperOfflineError,
} from './g7c.ts'

test('candidateBindRef 按来源提取绑定参数', () => {
  assert.equal(
    candidateBindRef('ehentai', {
      gid: 12345,
      token: 'abcdef1234',
      url: 'https://e-hentai.org/g/12345/abcdef1234/',
    }),
    'https://e-hentai.org/g/12345/abcdef1234/',
  )
  assert.equal(
    candidateBindRef('ehentai', { gid: 12345, token: 'abcdef1234' }),
    '12345/abcdef1234',
  )
  assert.equal(
    candidateBindRef('dlsite', {
      workno: 'RJ01234567',
      url: 'https://www.dlsite.com/maniax/work/=/product_id/RJ01234567.html',
    }),
    'RJ01234567',
  )
  assert.equal(
    candidateBindRef('dlsite', {
      url: 'https://www.dlsite.com/maniax/work/=/product_id/RJ01234567.html',
    }),
    'https://www.dlsite.com/maniax/work/=/product_id/RJ01234567.html',
  )
  assert.equal(
    candidateBindRef('bangumi', { id: 424242, url: 'https://bgm.tv/subject/424242' }),
    'https://bgm.tv/subject/424242',
  )
  assert.equal(
    candidateBindRef('bangumi', { id: 424242 }),
    '424242',
  )
})

test('candidateCover 优先取有效代理封面路径', () => {
  assert.equal(candidateCover({ thumb: '/api/ext/img?url=a', cover: '/api/ext/img?url=b' }), '/api/ext/img?url=a')
  assert.equal(candidateCover({ thumb: null, cover: '/api/ext/img?url=b' }), '/api/ext/img?url=b')
  assert.equal(candidateCover({ thumb: null, cover: null }), undefined)
})

test('formatCandidateEvidence 格式化依据并标红冲突项', () => {
  const items = formatCandidateEvidence({
    title: 0.82,
    pages: -0.15,
    language: -0.2,
    platform: -0.2,
    ai: -0.2,
    cover: '近',
    raw: 0.55,
    score: 0.55,
    language_cap: 0.75,
  })
  assert.deepEqual(items, [
    { label: '标题 0.82', bad: false },
    { label: '页数冲突', bad: true },
    { label: '语言冲突', bad: true },
    { label: '类型冲突', bad: true },
    { label: 'AI 冲突', bad: true },
    { label: '封面 近', bad: false },
  ])

  const positive = formatCandidateEvidence({
    title: 0.94,
    pages: 0.1,
    language: 0.05,
    names: 0.1,
    series: 0.05,
  })
  assert.deepEqual(positive, [
    { label: '标题 0.94', bad: false },
    { label: '页数相近', bad: false },
    { label: '语言一致', bad: false },
    { label: '作者一致', bad: false },
    { label: '系列', bad: false },
  ])
})

test('formatUnmatchedReason 与 formatUnmatchedTime 兼容多种字段与时间戳', () => {
  assert.deepEqual(formatUnmatchedReason('needs_review', 0.74, 3), {
    text: '待确认 · 最高 0.74',
    low: false,
  })
  assert.deepEqual(formatUnmatchedReason('low_confidence', 0.41, 0), {
    text: '分数过低 · 最高 0.41',
    low: true,
  })
  assert.deepEqual(formatUnmatchedReason('no_results', null, 0), {
    text: '没找到 · 无候选',
    low: true,
  })

  const ts = Date.UTC(2026, 10, 27, 3, 12, 0) / 1000
  const formatted = formatUnmatchedTime(ts, 'idle')
  assert.match(formatted, /^\d{2}-\d{2} \d{2}:\d{2} 后台$/)
  assert.match(formatUnmatchedTime(ts * 1000, 'manual'), /^\d{2}-\d{2} \d{2}:\d{2} 手动$/)
})

test('formatIdleStatus 兼容采集器与简化状态并识别封禁暂停', () => {
  const now = Date.UTC(2026, 10, 28, 12, 0, 0)
  const running = formatIdleStatus(
    {
      today_done: 132,
      pending: 1540,
      window: '01:00-09:00',
      in_window: true,
    },
    now,
  )
  assert.equal(running.processedToday, 132)
  assert.equal(running.remaining, 1540)
  assert.equal(running.windowText, '01:00–09:00')
  assert.equal(running.paused, false)
  assert.equal(running.isBanned, false)

  const manualPaused = formatIdleStatus(
    {
      processed_today: 12,
      remaining: 40,
      paused: true,
      paused_until: Math.floor((now + 24 * 3600_000) / 1000),
      pause_reason: 'manual',
    },
    now,
  )
  assert.equal(manualPaused.paused, true)
  assert.equal(manualPaused.isBanned, false)
  assert.equal(manualPaused.pauseReasonText, '手动暂停')
  assert.ok(manualPaused.resumeAtText)

  const banned = formatIdleStatus(
    {
      today_done: 0,
      pending: 10,
      paused_until: Math.floor((now + 3600_000) / 1000),
      pause_reason: 'banned',
    },
    now,
  )
  assert.equal(banned.paused, true)
  assert.equal(banned.isBanned, true)
  assert.equal(banned.pauseReasonText, '疑似被封 / IP 限制')
})

test('filterUnmatched 与 countUnmatched 按时间倒序筛选与统计', () => {
  const items = [
    { source: 'dlsite' as const, target_id: 'b2', target_kind: 'book' as const, title: 'B2', library_id: 'l1', series_id: 's1', cover_url: '/c2', reason: 'no_results', at: 100, candidates: [] },
    { source: 'ehentai' as const, target_id: 'b1', target_kind: 'book' as const, title: 'B1', library_id: 'l1', series_id: 's1', cover_url: '/c1', reason: 'needs_review', at: 300, candidates: [] },
    { source: 'bangumi' as const, target_id: 's1', target_kind: 'series' as const, title: 'S1', library_id: 'l1', series_id: 's1', cover_url: '/c3', reason: 'needs_review', at: 200, candidates: [] },
  ]

  assert.deepEqual(countUnmatched(items), {
    all: 3,
    ehentai: 1,
    dlsite: 1,
    bangumi: 1,
    needsReview: 2,
  })
  assert.deepEqual(
    filterUnmatched(items, 'all', false).map(x => x.target_id),
    ['b1', 's1', 'b2'],
  )
  assert.deepEqual(
    filterUnmatched(items, 'all', true).map(x => x.target_id),
    ['b1', 's1'],
  )
  assert.deepEqual(
    filterUnmatched(items, 'dlsite', true).map(x => x.target_id),
    [],
  )
})

test('isScraperOfflineError 识别采集器离线与超时状态码', () => {
  const err = (status: number, message = '') => Object.assign(new Error(message), { status })
  assert.equal(isScraperOfflineError(err(503, 'Scraper is not configured')), true)
  assert.equal(isScraperOfflineError(err(502, 'Bad Gateway')), true)
  assert.equal(isScraperOfflineError(err(504, 'Gateway Timeout')), true)
  assert.equal(isScraperOfflineError(err(0, '')), true)
  assert.equal(isScraperOfflineError(err(422, 'Invalid subject')), false)
  assert.equal(isScraperOfflineError(new Error('other')), false)
})
