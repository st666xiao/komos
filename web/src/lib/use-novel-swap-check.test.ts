import assert from 'node:assert/strict'
import { test } from 'node:test'
import type { NovelSwapCandidate, NovelSwapCheckResponse, TocCheck } from '../api/novel.ts'
import { createNovelSwapCheck } from './novel-swap-check.ts'

class Conflict409Error extends Error {
  readonly serverMessage: string
  constructor(serverMessage: string) {
    super(serverMessage)
    this.serverMessage = serverMessage
    this.name = 'Conflict409Error'
  }
}

interface Deferred<T> {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (err: unknown) => void
}

function createDeferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void
  let reject!: (err: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

async function flushMicrotasks(rounds = 6): Promise<void> {
  for (let i = 0; i < rounds; i += 1) {
    await Promise.resolve()
  }
}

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
    candidateChapters: verdict === 'warn' ? 70 : 100,
    currentChapterFound: verdict !== 'mismatch',
    titleOverlap: verdict === 'mismatch' ? 0 : 1,
    reasons,
  }
}

function makeCheckResponse(verdict: TocCheck['verdict'], reasons: string[] = []): NovelSwapCheckResponse {
  return {
    tocCheck: makeCheck(verdict, reasons),
    candidateChapters: verdict === 'warn' ? 70 : 100,
    matchedBy: verdict === 'mismatch' ? 'index' : 'title',
    newChapterIndex: 5,
    newChapterTitle: '第五章',
  }
}

function setupHarness() {
  const requests: Array<{
    bookId: string
    sourceUrl: string
    signal?: AbortSignal
    deferred: Deferred<NovelSwapCheckResponse>
  }> = []

  const swapCheck = createNovelSwapCheck({
    checkNovelSwap(bookId, body, signal) {
      const deferred = createDeferred<NovelSwapCheckResponse>()
      requests.push({
        bookId,
        sourceUrl: body.sourceUrl ?? '',
        signal,
        deferred,
      })
      return deferred.promise
    },
    getConflictMessage(err) {
      return err instanceof Conflict409Error ? err.serverMessage : null
    },
  })

  return { swapCheck, requests }
}

test('1. late settlement of old precheck does not clear new round checkingUrls or inflight', async () => {
  const { swapCheck, requests } = setupHarness()
  const cand = makeCand('源A', 'https://src-a.example')

  swapCheck.startPrecheck('book-1', [cand])
  await flushMicrotasks()
  assert.equal(requests.length, 1)
  assert.equal(swapCheck.checkingUrls.value.has(cand.sourceUrl), true)

  swapCheck.cancel()
  swapCheck.startPrecheck('book-1', [cand])
  await flushMicrotasks()
  assert.equal(requests.length, 2)
  assert.equal(swapCheck.checkingUrls.value.has(cand.sourceUrl), true)

  // Old request settles late (rejection after abort)
  requests[0].deferred.reject(new Error('aborted'))
  await flushMicrotasks()

  assert.equal(swapCheck.checkingUrls.value.has(cand.sourceUrl), true)

  // Calling requestSwap must reuse round 2 inflight rather than firing a 3rd checkNovelSwap
  let swapCalls = 0
  const swapPromise = swapCheck.requestSwap('book-1', cand, async () => {
    swapCalls += 1
  })
  await flushMicrotasks()
  assert.equal(requests.length, 2)

  requests[1].deferred.resolve(makeCheckResponse('ok'))
  await swapPromise
  assert.equal(swapCalls, 1)
  assert.equal(swapCheck.checkingUrls.value.has(cand.sourceUrl), false)
})

test('2. late resolution of old precheck does not write stale verdict into new round checks', async () => {
  const { swapCheck, requests } = setupHarness()
  const cand = makeCand('源A', 'https://src-a.example')

  swapCheck.startPrecheck('book-1', [cand])
  await flushMicrotasks()
  assert.equal(requests.length, 1)

  swapCheck.cancel()
  swapCheck.startPrecheck('book-1', [cand])
  await flushMicrotasks()
  assert.equal(requests.length, 2)

  // Round 1 resolves late with mismatch
  requests[0].deferred.resolve(makeCheckResponse('mismatch', ['旧轮脏结果']))
  await flushMicrotasks()

  assert.equal(swapCheck.checks.value.has(cand.sourceUrl), false)

  // Round 2 resolves with ok
  requests[1].deferred.resolve(makeCheckResponse('ok'))
  await flushMicrotasks()
  assert.equal(swapCheck.checks.value.get(cand.sourceUrl)?.verdict, 'ok')
})

test('3. requestSwap reusing precheck returns quietly without throwing or swapping on cancel()', async () => {
  const { swapCheck, requests } = setupHarness()
  const cand = makeCand('源A', 'https://src-a.example')

  swapCheck.startPrecheck('book-1', [cand])
  await flushMicrotasks()
  assert.equal(requests.length, 1)

  let swapCalls = 0
  let caught: unknown = null
  const reqPromise = swapCheck
    .requestSwap('book-1', cand, async () => {
      swapCalls += 1
    })
    .catch(err => {
      caught = err
    })

  await flushMicrotasks()
  assert.equal(swapCheck.clickCheckingUrl.value, cand.sourceUrl)

  swapCheck.cancel()
  assert.equal(requests[0].signal?.aborted, true)

  // Simulated fetch abort error
  requests[0].deferred.reject(new DOMException('The operation was aborted', 'AbortError'))
  await reqPromise

  assert.equal(caught, null)
  assert.equal(swapCalls, 0)
  assert.equal(swapCheck.pendingConfirm.value, null)
  assert.equal(swapCheck.clickCheckingUrl.value, '')
})

test('4. requestSwap own check is aborted by cancel() and does not call doSwap even if ok resolves late', async () => {
  const { swapCheck, requests } = setupHarness()
  const cand = makeCand('源A', 'https://src-a.example')

  let swapCalls = 0
  let caught: unknown = null
  const reqPromise = swapCheck
    .requestSwap('book-1', cand, async () => {
      swapCalls += 1
    })
    .catch(err => {
      caught = err
    })

  await flushMicrotasks()
  assert.equal(requests.length, 1)
  assert.equal(requests[0].signal?.aborted, false)

  swapCheck.cancel()
  assert.equal(requests[0].signal?.aborted, true)

  requests[0].deferred.resolve(makeCheckResponse('ok'))
  await reqPromise

  assert.equal(caught, null)
  assert.equal(swapCalls, 0)
  assert.equal(swapCheck.checks.value.has(cand.sourceUrl), false)
  assert.equal(swapCheck.clickCheckingUrl.value, '')
})

test('5. requestSwap own check cancelled before mismatch resolves leaves pendingConfirm null', async () => {
  const { swapCheck, requests } = setupHarness()
  const cand = makeCand('源A', 'https://src-a.example')

  let swapCalls = 0
  let caught: unknown = null
  const reqPromise = swapCheck
    .requestSwap('book-1', cand, async () => {
      swapCalls += 1
    })
    .catch(err => {
      caught = err
    })

  await flushMicrotasks()
  assert.equal(requests.length, 1)

  swapCheck.cancel()
  assert.equal(requests[0].signal?.aborted, true)

  requests[0].deferred.resolve(makeCheckResponse('mismatch', ['新源目录只有序号']))
  await reqPromise

  assert.equal(caught, null)
  assert.equal(swapCalls, 0)
  assert.equal(swapCheck.pendingConfirm.value, null)
  assert.equal(swapCheck.checks.value.has(cand.sourceUrl), false)
})

test('6. real network or server error during requestSwap without cancel() still throws', async () => {
  const { swapCheck, requests } = setupHarness()
  const cand = makeCand('源A', 'https://src-a.example')

  const boom = new Error('network failed')
  let caught: unknown = null
  const reqPromise = swapCheck
    .requestSwap('book-1', cand, async () => {})
    .catch(err => {
      caught = err
    })

  await flushMicrotasks()
  requests[0].deferred.reject(boom)
  await reqPromise

  assert.equal(caught, boom)
  assert.equal(swapCheck.clickCheckingUrl.value, '')
})

test('7. normal paths: ok swaps directly, warn confirms without force, 409 confirms with force', async () => {
  const { swapCheck, requests } = setupHarness()
  const candOk = makeCand('源OK', 'https://ok.example')
  const candWarn = makeCand('源Warn', 'https://warn.example')
  const cand409 = makeCand('源409', 'https://conflict.example')

  // 7a: ok -> direct swap with force=false
  const swapped: Array<{ sourceUrl: string; force: boolean }> = []
  const pOk = swapCheck.requestSwap('book-1', candOk, async (c, force) => {
    swapped.push({ sourceUrl: c.sourceUrl, force })
  })
  await flushMicrotasks()
  requests[0].deferred.resolve(makeCheckResponse('ok'))
  await pOk
  assert.deepEqual(swapped, [{ sourceUrl: candOk.sourceUrl, force: false }])
  assert.equal(swapCheck.pendingConfirm.value, null)

  // 7b: warn -> pendingConfirm (force=false), confirmSwap calls doSwap with force=false
  const pWarn = swapCheck.requestSwap('book-1', candWarn, async () => {
    throw new Error('should not swap before confirm')
  })
  await flushMicrotasks()
  requests[1].deferred.resolve(makeCheckResponse('warn', ['章数少 30 章']))
  await pWarn
  assert.equal(swapCheck.pendingConfirm.value?.verdict, 'warn')
  assert.equal(swapCheck.pendingConfirm.value?.force, false)

  await swapCheck.confirmSwap(async (c, force) => {
    swapped.push({ sourceUrl: c.sourceUrl, force })
  })
  assert.equal(swapCheck.pendingConfirm.value, null)
  assert.deepEqual(swapped[1], { sourceUrl: candWarn.sourceUrl, force: false })

  // 7c: check returns ok (e.g. stale/edge) then swap-source returns 409 -> confirm with force=true
  let attempt = 0
  const p409 = swapCheck.requestSwap('book-1', cand409, async (_c, force) => {
    attempt += 1
    if (!force) throw new Conflict409Error('目录对不上：章数差异过大')
  })
  await flushMicrotasks()
  requests[2].deferred.resolve(makeCheckResponse('ok'))
  await p409

  assert.equal(attempt, 1)
  assert.equal(swapCheck.pendingConfirm.value?.verdict, 'mismatch')
  assert.equal(swapCheck.pendingConfirm.value?.force, true)
  assert.equal(swapCheck.checks.value.get(cand409.sourceUrl)?.verdict, 'mismatch')

  await swapCheck.confirmSwap(async (c, force) => {
    swapped.push({ sourceUrl: c.sourceUrl, force })
  })
  assert.equal(swapCheck.pendingConfirm.value, null)
  assert.deepEqual(swapped[2], { sourceUrl: cand409.sourceUrl, force: true })
})

test('8. cancel() during doSwap: normal completion finishes, 409 throws without opening confirm', async () => {
  // 8a: doSwap completes normally even if cancel() happens mid-flight (e.g. refresh candidates)
  {
    const { swapCheck, requests } = setupHarness()
    const cand = makeCand('源A', 'https://src-a.example')
    const swapDeferred = createDeferred<void>()
    let completed = false

    const p = swapCheck
      .requestSwap('book-1', cand, async () => {
        await swapDeferred.promise
        // Simulate loadCandidates calling cancel() inside doSwap
        swapCheck.cancel()
        completed = true
      })
      .then(() => true)

    await flushMicrotasks()
    requests[0].deferred.resolve(makeCheckResponse('ok'))
    await flushMicrotasks()

    swapDeferred.resolve()
    const ok = await p
    assert.equal(ok, true)
    assert.equal(completed, true)
    assert.equal(swapCheck.pendingConfirm.value, null)
  }

  // 8b: doSwap rejects with 409 after cancel() -> rethrows error, does NOT set pendingConfirm or checks
  {
    const { swapCheck, requests } = setupHarness()
    const cand = makeCand('源B', 'https://src-b.example')
    const swapDeferred = createDeferred<void>()
    const conflictErr = new Conflict409Error('目录对不上：章数不匹配')
    let caught: unknown = null

    const p = swapCheck
      .requestSwap('book-1', cand, async () => {
        await swapDeferred.promise
        throw conflictErr
      })
      .catch(err => {
        caught = err
      })

    await flushMicrotasks()
    requests[0].deferred.resolve(makeCheckResponse('ok'))
    await flushMicrotasks()

    // Simulate list refresh / navigation cancelling the round while doSwap is in flight
    swapCheck.cancel()
    swapCheck.checks.value = new Map()
    swapDeferred.reject(conflictErr)
    await p

    assert.equal(caught, conflictErr)
    assert.equal(swapCheck.pendingConfirm.value, null)
    assert.equal(swapCheck.checks.value.has(cand.sourceUrl), false)
  }
})
