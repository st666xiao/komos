import assert from 'node:assert/strict'
import { test } from 'node:test'
import type {
  NovelSwapCandidate,
  NovelSwapCandidatesDoneEvent,
  NovelSwapCandidatesStartEvent,
  NovelSwapCheckResponse,
  TocCheck,
} from '../api/novel.ts'
import { createNovelSwapCheck, createNovelSwapStream } from './novel-swap-check.ts'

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
    authorMatched: true,
    latestChapter: '第 100 章',
    elapsedMs: 100,
    needsLogin: false,
    loggedIn: false,
    isCurrent: false,
    ...extra,
  }
}

function makeCheckResponse(verdict: TocCheck['verdict']): NovelSwapCheckResponse {
  return {
    tocCheck: {
      verdict,
      currentChapters: 100,
      candidateChapters: verdict === 'mismatch' ? 10 : 100,
      currentChapterFound: verdict !== 'mismatch',
      titleOverlap: verdict === 'mismatch' ? 0 : 0.9,
      reasons: verdict === 'mismatch' ? ['章数差异过大'] : [],
    },
    candidateChapters: verdict === 'mismatch' ? 10 : 100,
    matchedBy: verdict === 'mismatch' ? 'index' : 'title',
    newChapterIndex: 10,
    newChapterTitle: '第十章',
  }
}

interface StreamEmitter {
  bookId: string
  closed: boolean
  emitStart: (data: NovelSwapCandidatesStartEvent) => void
  emitCandidate: (data: NovelSwapCandidate) => void
  emitDone: (data: NovelSwapCandidatesDoneEvent) => void
  emitError: () => void
}

function setupStreamHarness(options?: { precheckDelayMs?: number }) {
  const emitters: StreamEmitter[] = []
  const checkedUrls: string[] = []
  const errors: string[] = []
  let swapping = false
  let pendingCheckResolver: ((res: NovelSwapCheckResponse) => void) | null = null

  const swapCheck = createNovelSwapCheck({
    checkNovelSwap(_bookId, body) {
      checkedUrls.push(body.sourceUrl ?? '')
      if (body.sourceUrl === 'https://hold.example') {
        return new Promise<NovelSwapCheckResponse>(resolve => {
          pendingCheckResolver = resolve
        })
      }
      return Promise.resolve(makeCheckResponse('ok'))
    },
    getConflictMessage() {
      return null
    },
  })

  const stream = createNovelSwapStream({
    openStream(bookId, handlers) {
      const emitter: StreamEmitter = {
        bookId,
        closed: false,
        emitStart: data => handlers.onStart?.(data),
        emitCandidate: data => handlers.onCandidate?.(data),
        emitDone: data => handlers.onDone?.(data),
        emitError: () => handlers.onStreamError?.(),
      }
      emitters.push(emitter)
      return () => {
        emitter.closed = true
      }
    },
    swapCheck,
    isSwapping: () => swapping,
    precheckDelayMs: options?.precheckDelayMs ?? 60_000,
    onError: msg => errors.push(msg),
  })

  return {
    stream,
    swapCheck,
    emitters,
    checkedUrls,
    errors,
    setSwapping(v: boolean) {
      swapping = v
    },
    resolveHeldCheck(verdict: TocCheck['verdict']) {
      pendingCheckResolver?.(makeCheckResponse(verdict))
      pendingCheckResolver = null
    },
  }
}

async function flushMicrotasks(rounds = 6) {
  for (let i = 0; i < rounds; i += 1) {
    await Promise.resolve()
  }
}

test('1. before interaction: arrivals sort by ranking rules and isCurrent stays first', () => {
  const { stream, emitters } = setupStreamHarness()
  stream.start('book-1')
  const em = emitters[0]

  em.emitCandidate(makeCand('括号缺作者', 'https://bnoauth.example', {
    authorMatched: false,
    titleMatch: 'loose',
    sourceTitle: '凡人修仙传（精校版）',
    titleBracketStripped: true,
    elapsedMs: 5,
  }))
  em.emitCandidate(makeCand('慢源', 'https://slow.example', { titleMatch: 'exact', elapsedMs: 300 }))
  em.emitCandidate(makeCand('宽松有作者', 'https://looseauth.example', {
    authorMatched: true,
    titleMatch: 'loose',
    sourceTitle: '[玄幻]凡人修仙传',
    elapsedMs: 20,
  }))
  em.emitCandidate(makeCand('快源', 'https://fast.example', { titleMatch: 'exact', elapsedMs: 40 }))
  em.emitCandidate(makeCand('缺作者', 'https://noauth.example', { authorMatched: false, titleMatch: 'exact', elapsedMs: 10 }))
  em.emitCandidate(makeCand('当前源', 'https://cur.example', { isCurrent: true, titleMatch: 'exact', elapsedMs: 500 }))

  assert.deepEqual(
    stream.orderedCandidates.value.map(c => c.sourceName),
    ['当前源', '快源', '慢源', '宽松有作者', '缺作者', '括号缺作者'],
  )
  stream.stop()
})

test('2. clicking or focusing locks order: late better candidates append to tail and done does not re-sort', async () => {
  const { stream, swapCheck, emitters } = setupStreamHarness()
  stream.start('book-1')
  const em = emitters[0]

  const cur = makeCand('当前源', 'https://cur.example', { isCurrent: true, elapsedMs: 100 })
  const mid = makeCand('先到源', 'https://mid.example', { elapsedMs: 250 })
  em.emitCandidate(cur)
  em.emitCandidate(mid)

  // User clicks 先到源 (e.g. locks order and starts swap-check)
  stream.lockOrder()
  const p = swapCheck.requestSwap('book-1', mid, async () => {})
  await flushMicrotasks()
  await p

  // Late arrival is faster & higher-ranked, must append to tail rather than shifting 先到源
  const faster = makeCand('后到更快源', 'https://faster.example', { elapsedMs: 15 })
  em.emitCandidate(faster)
  assert.deepEqual(
    stream.orderedCandidates.value.map(c => c.sourceName),
    ['当前源', '先到源', '后到更快源'],
  )

  em.emitDone({
    bookId: 'book-1',
    totalCandidates: 3,
    completedSources: 3,
    unfinishedSources: 0,
    timedOutSources: 0,
    stopped: false,
  })
  assert.deepEqual(
    stream.orderedCandidates.value.map(c => c.sourceName),
    ['当前源', '先到源', '后到更快源'],
  )

  // Also verify focus lock without clicking
  stream.start('book-1')
  const em2 = emitters[1]
  em2.emitCandidate(makeCand('早到低排', 'https://low.example', { authorMatched: false, elapsedMs: 200 }))
  stream.setListFocused(true)
  em2.emitCandidate(makeCand('晚到高排', 'https://high.example', { authorMatched: true, elapsedMs: 10 }))
  stream.setListFocused(false)
  assert.deepEqual(
    stream.orderedCandidates.value.map(c => c.sourceName),
    ['早到低排', '晚到高排'],
  )
  stream.stop()
})

test('3. stale events from old stream do not write into new stream list', () => {
  const { stream, emitters } = setupStreamHarness()
  stream.start('book-1')
  const em1 = emitters[0]
  em1.emitCandidate(makeCand('旧书候选', 'https://old.example'))

  // Switch to book-2 (closes stream 1)
  stream.start('book-2')
  const em2 = emitters[1]
  assert.equal(em1.closed, true)
  assert.equal(stream.candidates.value.length, 0)

  // Late events arrive on old emitter 1
  em1.emitCandidate(makeCand('旧流迟到候选', 'https://stale.example'))
  em1.emitDone({
    bookId: 'book-1',
    totalCandidates: 2,
    completedSources: 2,
    unfinishedSources: 0,
    timedOutSources: 0,
    stopped: false,
  })
  em1.emitError()

  assert.equal(stream.loading.value, true)
  assert.equal(stream.candidates.value.length, 0)

  em2.emitCandidate(makeCand('新书候选', 'https://new.example'))
  assert.deepEqual(
    stream.candidates.value.map(c => c.sourceName),
    ['新书候选'],
  )
  stream.stop()
})

test('4. stream error preserves arrived candidates, notifies error, and expires inflight precheck', async () => {
  const { stream, swapCheck, emitters, errors, resolveHeldCheck } = setupStreamHarness({
    precheckDelayMs: 20,
  })
  stream.start('book-1')
  const em = emitters[0]
  em.emitCandidate(makeCand('已到达候选', 'https://hold.example'))

  await new Promise(resolve => setTimeout(resolve, 40))
  assert.equal(swapCheck.checkingUrls.value.has('https://hold.example'), true)

  em.emitError()
  assert.equal(stream.loading.value, false)
  assert.equal(errors.length, 1)
  assert.deepEqual(
    stream.candidates.value.map(c => c.sourceName),
    ['已到达候选'],
  )
  assert.equal(swapCheck.checkingUrls.value.has('https://hold.example'), false)

  // Stale resolution after disconnect must NOT write into checks
  resolveHeldCheck('mismatch')
  await flushMicrotasks()
  assert.equal(swapCheck.checks.value.has('https://hold.example'), false)
})

test('5. precheck runs after 8s timer on top 5 and tops up after done without duplicating', async () => {
  const { stream, emitters, checkedUrls } = setupStreamHarness({ precheckDelayMs: 25 })
  stream.start('book-1')
  const em = emitters[0]

  em.emitCandidate(makeCand('当前', 'https://cur.example', { isCurrent: true }))
  em.emitCandidate(makeCand('候选1', 'https://c1.example', { elapsedMs: 10 }))
  em.emitCandidate(makeCand('候选2', 'https://c2.example', { elapsedMs: 20 }))
  em.emitCandidate(makeCand('候选3', 'https://c3.example', { elapsedMs: 30 }))

  await new Promise(resolve => setTimeout(resolve, 50))
  await flushMicrotasks()
  assert.deepEqual(checkedUrls.slice().sort(), [
    'https://c1.example',
    'https://c2.example',
    'https://c3.example',
  ])

  em.emitCandidate(makeCand('候选4', 'https://c4.example', { elapsedMs: 40 }))
  em.emitCandidate(makeCand('候选5', 'https://c5.example', { elapsedMs: 50 }))
  em.emitCandidate(makeCand('候选6', 'https://c6.example', { elapsedMs: 60 }))
  em.emitDone({
    bookId: 'book-1',
    totalCandidates: 7,
    completedSources: 7,
    unfinishedSources: 0,
    timedOutSources: 0,
    stopped: false,
  })
  await flushMicrotasks()

  assert.deepEqual(checkedUrls.slice().sort(), [
    'https://c1.example',
    'https://c2.example',
    'https://c3.example',
    'https://c4.example',
    'https://c5.example',
  ])
  stream.stop()
})
