import assert from 'node:assert/strict'
import { test } from 'node:test'
import type { NovelSwapCandidate, TocCheck } from '../api/novel.ts'
import {
  buildConfirmState,
  buildConflictConfirmState,
  compareSwapCandidates,
  formatFromSourceError,
  formatSwapError,
  formatLooseTitleSuffix,
  formatSwapCheckSuffix,
  orderSwapCandidates,
  runPrecheckQueue,
} from './novel-swap-check.ts'

function makeCand(
  sourceName: string,
  sourceUrl: string,
  extra: Partial<NovelSwapCandidate> = {},
): NovelSwapCandidate {
  return {
    sourceId: sourceUrl,
    sourceName,
    sourceUrl,
    bookUrl: `${sourceUrl}/book/1`,
    needsLogin: false,
    loggedIn: false,
    isCurrent: false,
    ...extra,
  }
}

function makeCheck(verdict: TocCheck['verdict'], reasons: string[] = []): TocCheck {
  return {
    verdict,
    currentChapters: 100,
    candidateChapters: 100,
    currentChapterFound: verdict !== 'mismatch',
    titleOverlap: verdict === 'mismatch' ? 0 : 1,
    reasons,
  }
}

test('orderSwapCandidates sinks mismatch below real sources and keeps current first, login last', () => {
  const candidates = [
    makeCand('当前源', 'u-cur', { isCurrent: true }),
    makeCand('假目录图搜', 'u-fake'),
    makeCand('真源B', 'u-b'),
    makeCand('真源C', 'u-c'),
    makeCand('要登录源', 'u-login', { bookUrl: undefined, needsLogin: true, loggedIn: false }),
  ]
  const checks = new Map<string, TocCheck>([
    ['u-fake', makeCheck('mismatch', ['新源目录只有序号'])],
    ['u-b', makeCheck('ok')],
    ['u-c', makeCheck('warn', ['章数少 25 章'])],
  ])

  const ordered = orderSwapCandidates(candidates, checks).map(c => c.sourceName)
  assert.deepEqual(ordered, ['当前源', '真源B', '真源C', '假目录图搜', '要登录源'])
})

test('runPrecheckQueue limits concurrency to 2 and stops launching on abort', async () => {
  const items = ['a', 'b', 'c', 'd', 'e']
  const controller = new AbortController()
  let active = 0
  let peakActive = 0
  const started: string[] = []
  const resolvers: Array<() => void> = []

  const runPromise = runPrecheckQueue(items, 2, controller.signal, async item => {
    started.push(item)
    active += 1
    peakActive = Math.max(peakActive, active)
    await new Promise<void>(resolve => resolvers.push(resolve))
    active -= 1
  })

  await Promise.resolve()
  assert.deepEqual(started, ['a', 'b'])
  assert.equal(peakActive, 2)

  resolvers.shift()?.()
  await new Promise(r => setTimeout(r, 0))
  assert.deepEqual(started, ['a', 'b', 'c'])
  assert.equal(peakActive, 2)

  controller.abort()
  while (resolvers.length > 0) {
    resolvers.shift()?.()
  }
  await runPromise
  assert.deepEqual(started, ['a', 'b', 'c'])
})

test('formatSwapCheckSuffix and buildConflictConfirmState format statuses and 409 confirm cleanly', () => {
  assert.equal(formatSwapCheckSuffix(undefined, true), '核对目录…')
  assert.equal(formatSwapCheckSuffix(makeCheck('ok'), false), '目录对得上')
  assert.equal(formatSwapCheckSuffix(makeCheck('warn', ['章数少 30 章']), false), '章数少 30 章')
  assert.equal(formatSwapCheckSuffix(makeCheck('mismatch', ['新源目录只有序号']), false), '目录对不上')
  assert.equal(formatSwapCheckSuffix(makeCheck('unknown'), false), null)

  const confirm = buildConflictConfirmState(makeCand('假源', 'u-fake'), '目录对不上：新源目录只有序号')
  assert.equal(confirm.force, true)
  assert.equal(confirm.message, '目录对不上：新源目录只有序号。换过去阅读位置可能不对。')
})

test('failure field separates fetch errors and empty TOC labels while keeping sort order', () => {
  const fetchCheck = { ...makeCheck('mismatch', ['获取目录失败：HTTP 500']), failure: 'fetch' } as TocCheck
  const emptyCheck = { ...makeCheck('mismatch', ['新源目录为空']), failure: 'empty' } as TocCheck

  assert.equal(formatSwapCheckSuffix(fetchCheck, false), '打不开')
  assert.equal(formatSwapCheckSuffix(emptyCheck, false), '目录是空的')

  const fetchConfirm = buildConfirmState(makeCand('挂掉源', 'u-fetch'), fetchCheck)
  assert.ok(fetchConfirm)
  assert.equal(fetchConfirm.verdict, 'mismatch')
  assert.equal(fetchConfirm.force, true)
  assert.equal(fetchConfirm.message, '打不开这个源：获取目录失败：HTTP 500。换过去可能没法看。')

  const emptyConfirm = buildConfirmState(makeCand('空目录源', 'u-empty'), emptyCheck)
  assert.ok(emptyConfirm)
  assert.equal(emptyConfirm.verdict, 'mismatch')
  assert.equal(emptyConfirm.force, true)
  assert.equal(emptyConfirm.message, '这个源的目录是空的，换过去没法看。')

  const ordered = orderSwapCandidates(
    [
      makeCand('打不开源', 'u-fetch'),
      makeCand('空目录源', 'u-empty'),
      makeCand('真源B', 'u-b'),
    ],
    new Map<string, TocCheck>([
      ['u-fetch', fetchCheck],
      ['u-empty', emptyCheck],
      ['u-b', makeCheck('ok')],
    ]),
  ).map(c => c.sourceName)
  assert.deepEqual(ordered, ['真源B', '打不开源', '空目录源'])

  assert.equal(formatFromSourceError({ status: 409, serverMessage: '目录对不上：章数太少' }, () => 'fallback'), '目录对不上：章数太少')
  assert.equal(formatFromSourceError({ status: 400, serverMessage: '这个源没有这一章的正文' }, () => 'fallback'), '这个源没有这一章的正文')
  assert.equal(formatFromSourceError({ status: 504, serverMessage: '这个源太慢，45 秒没拉完' }, () => 'fallback'), '这个源太慢，45 秒没拉完')
  assert.equal(formatFromSourceError({ status: 500, serverMessage: 'boom' }, () => 'fallback'), 'fallback')

  assert.equal(formatSwapError({ status: 504, serverMessage: '这个源太慢，45 秒没拉完' }, () => 'fallback'), '这个源太慢，45 秒没拉完')
  assert.equal(formatSwapError({ status: 504, serverMessage: '' }, () => 'fallback'), 'fallback')
  assert.equal(formatSwapError({ status: 400, serverMessage: '获取新源目录失败' }, () => 'fallback'), 'fallback')
})

test('compareSwapCandidates prefers exact over loose and sinks bracket-stripped without author last', () => {
  const checks = new Map<string, TocCheck>()
  const cands = [
    Object.assign(makeCand('括号缺作者', 'u-bnoauth', { elapsedMs: 10 }), {
      authorMatched: false,
      titleMatch: 'loose' as const,
      sourceTitle: '凡人修仙传（精校版）',
      titleBracketStripped: true,
    }),
    Object.assign(makeCand('普通缺作者', 'u-noauth', { elapsedMs: 20 }), {
      authorMatched: false,
      titleMatch: 'exact' as const,
      sourceTitle: '凡人修仙传',
    }),
    Object.assign(makeCand('宽松有作者', 'u-loose-auth', { elapsedMs: 30 }), {
      authorMatched: true,
      titleMatch: 'loose' as const,
      sourceTitle: '[玄幻]凡人修仙传',
    }),
    Object.assign(makeCand('精确有作者', 'u-exact-auth', { elapsedMs: 40 }), {
      authorMatched: true,
      titleMatch: 'exact' as const,
      sourceTitle: '凡人修仙传',
    }),
  ]
  const sorted = cands.slice().sort((a, b) => compareSwapCandidates(a, b, checks)).map(c => c.sourceName)
  assert.deepEqual(sorted, ['精确有作者', '宽松有作者', '普通缺作者', '括号缺作者'])

  assert.equal(formatLooseTitleSuffix(cands[0]), '书名：凡人修仙传（精校版）')
  assert.equal(formatLooseTitleSuffix(cands[2]), '书名：[玄幻]凡人修仙传')
  assert.equal(formatLooseTitleSuffix(cands[3]), null)
})
