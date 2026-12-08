import { computed, ref } from 'vue'
import type {
  NovelSwapCandidate,
  NovelSwapCandidatesDoneEvent,
  NovelSwapCandidatesStartEvent,
  NovelSwapCheckResponse,
  TocCheck,
} from '../api/novel.ts'
import { normalizeTitle } from './novel-title-match.ts'

export interface SwapConfirmState {
  candidate: NovelSwapCandidate
  verdict: 'warn' | 'mismatch'
  message: string
  force: boolean
}

export function isSwappableCandidate(c: NovelSwapCandidate): boolean {
  return !c.isCurrent && !(c.needsLogin && !c.loggedIn) && Boolean(c.bookUrl)
}

function swapCandidateBucket(
  c: NovelSwapCandidate,
  checks: ReadonlyMap<string, TocCheck>,
): number {
  if (c.isCurrent) return 0
  if (c.needsLogin && !c.loggedIn && !c.bookUrl) return 3
  if (checks.get(c.sourceUrl)?.verdict === 'mismatch') return 2
  return 1
}

function isLooseBracketNoAuthor(c: NovelSwapCandidate): boolean {
  if (c.titleMatch !== 'loose' || c.authorMatched) return false
  if (c.titleBracketStripped) return true
  if (c.sourceTitle) {
    return normalizeTitle(c.sourceTitle).strippedTrailingBracket
  }
  return false
}

export function formatLooseTitleSuffix(c: NovelSwapCandidate): string | null {
  if (c.titleMatch !== 'loose') return null
  const title = c.sourceTitle?.trim()
  return title ? `书名：${title}` : null
}

export function compareSwapCandidates(
  a: NovelSwapCandidate,
  b: NovelSwapCandidate,
  checks: ReadonlyMap<string, TocCheck>,
): number {
  const ba = swapCandidateBucket(a, checks)
  const bb = swapCandidateBucket(b, checks)
  if (ba !== bb) return ba - bb
  const loginA = a.needsLogin && !a.loggedIn ? 1 : 0
  const loginB = b.needsLogin && !b.loggedIn ? 1 : 0
  if (loginA !== loginB) return loginA - loginB
  const bracketNoAuthA = isLooseBracketNoAuthor(a) ? 1 : 0
  const bracketNoAuthB = isLooseBracketNoAuthor(b) ? 1 : 0
  if (bracketNoAuthA !== bracketNoAuthB) return bracketNoAuthA - bracketNoAuthB
  const authA = a.authorMatched ? 0 : 1
  const authB = b.authorMatched ? 0 : 1
  if (authA !== authB) return authA - authB
  const looseA = a.titleMatch === 'loose' ? 1 : 0
  const looseB = b.titleMatch === 'loose' ? 1 : 0
  if (looseA !== looseB) return looseA - looseB
  const latestA = a.latestChapter && a.latestChapter.trim().length > 0 ? 0 : 1
  const latestB = b.latestChapter && b.latestChapter.trim().length > 0 ? 0 : 1
  if (latestA !== latestB) return latestA - latestB
  const msA = a.elapsedMs ?? Number.MAX_SAFE_INTEGER
  const msB = b.elapsedMs ?? Number.MAX_SAFE_INTEGER
  return msA - msB
}

export function insertSwapCandidate(
  list: readonly NovelSwapCandidate[],
  candidate: NovelSwapCandidate,
  checks: ReadonlyMap<string, TocCheck>,
  locked: boolean,
): NovelSwapCandidate[] {
  const existingIdx = list.findIndex(c => c.sourceUrl === candidate.sourceUrl)
  if (existingIdx >= 0) {
    const next = list.slice()
    next[existingIdx] = candidate
    return next
  }
  if (locked) {
    return [...list, candidate]
  }
  if (candidate.isCurrent) {
    return [candidate, ...list]
  }
  const idx = list.findIndex(item => !item.isCurrent && compareSwapCandidates(candidate, item, checks) < 0)
  if (idx < 0) {
    return [...list, candidate]
  }
  return [...list.slice(0, idx), candidate, ...list.slice(idx)]
}

export function orderSwapCandidates(
  candidates: readonly NovelSwapCandidate[],
  checks: ReadonlyMap<string, TocCheck>,
): NovelSwapCandidate[] {
  const bucket = (c: NovelSwapCandidate): number => {
    if (c.isCurrent) return 0
    if (c.needsLogin && !c.loggedIn) return 3
    if (checks.get(c.sourceUrl)?.verdict === 'mismatch') return 2
    return 1
  }
  return candidates
    .map((c, index) => ({ c, index, b: bucket(c) }))
    .sort((a, b) => (a.b !== b.b ? a.b - b.b : a.index - b.index))
    .map(entry => entry.c)
}

export function formatSwapCheckSuffix(
  check: TocCheck | undefined,
  checking: boolean,
): string | null {
  if (checking) return '核对目录…'
  if (!check) return null
  switch (check.verdict) {
    case 'ok':
      return '目录对得上'
    case 'warn':
      return check.reasons[0] || '目录有差异'
    case 'mismatch':
      if (check.failure === 'fetch') return '打不开'
      if (check.failure === 'empty') return '目录是空的'
      return '目录对不上'
    case 'unknown':
    default:
      return null
  }
}

export function buildConfirmState(
  candidate: NovelSwapCandidate,
  check: TocCheck,
): SwapConfirmState | null {
  if (check.verdict === 'warn') {
    const reasonsText = check.reasons.join('；') || '新源目录与当前书存在差异'
    return {
      candidate,
      verdict: 'warn',
      message: `${reasonsText}。`,
      force: false,
    }
  }
  if (check.verdict === 'mismatch') {
    const reasonsText = check.reasons.join('；') || '新源目录与当前书不匹配'
    const message =
      check.failure === 'fetch'
        ? `打不开这个源：${reasonsText}。换过去可能没法看。`
        : check.failure === 'empty'
          ? '这个源的目录是空的，换过去没法看。'
          : `目录对不上：${reasonsText}。换过去阅读位置可能不对。`
    return {
      candidate,
      verdict: 'mismatch',
      message,
      force: true,
    }
  }
  return null
}

export function formatFromSourceError(
  error: unknown,
  fallback: (err: unknown) => string,
  statuses: readonly number[] = [400, 409, 504],
): string {
  if (
    typeof error === 'object' &&
    error !== null &&
    'status' in error &&
    'serverMessage' in error &&
    typeof (error as { status: unknown }).status === 'number' &&
    typeof (error as { serverMessage: unknown }).serverMessage === 'string'
  ) {
    const { status, serverMessage } = error as { status: number; serverMessage: string }
    if (statuses.includes(status) && serverMessage) {
      return serverMessage
    }
  }
  return fallback(error)
}

/** Swapping shows the server's own words only when the source was too slow. */
export function formatSwapError(error: unknown, fallback: (err: unknown) => string): string {
  return formatFromSourceError(error, fallback, [504])
}

export function buildConflictConfirmState(
  candidate: NovelSwapCandidate,
  serverMessage: string,
): SwapConfirmState {
  const stripped = serverMessage.replace(/^目录对不上：\s*/, '').trim()
  const reasonsText = stripped || '新源目录与当前书不匹配'
  return {
    candidate,
    verdict: 'mismatch',
    message: `目录对不上：${reasonsText}。换过去阅读位置可能不对。`,
    force: true,
  }
}

export async function runPrecheckQueue<T>(
  items: readonly T[],
  concurrency: number,
  signal: AbortSignal,
  task: (item: T, signal: AbortSignal) => Promise<void>,
): Promise<void> {
  if (signal.aborted || items.length === 0) return
  const limit = Math.max(1, concurrency)
  let cursor = 0
  const workers = Array.from({ length: Math.min(limit, items.length) }, async () => {
    while (!signal.aborted) {
      const idx = cursor++
      if (idx >= items.length) return
      await task(items[idx], signal)
    }
  })
  await Promise.all(workers)
}

export interface NovelSwapCheckDeps {
  checkNovelSwap: (
    bookId: string,
    body: { sourceId?: string; sourceUrl?: string; bookUrl: string },
    signal?: AbortSignal,
  ) => Promise<NovelSwapCheckResponse>
  /** Return serverMessage if err is a 409 Conflict from swap-source, otherwise null. */
  getConflictMessage: (err: unknown) => string | null
}

export function createNovelSwapCheck(deps: NovelSwapCheckDeps) {
  const checks = ref<Map<string, TocCheck>>(new Map())
  const checkingUrls = ref<Set<string>>(new Set())
  const clickCheckingUrl = ref('')
  const pendingConfirm = ref<SwapConfirmState | null>(null)

  let generation = 0
  const activeControllers = new Set<AbortController>()
  const inflight = new Map<string, Promise<TocCheck>>()

  function setCheck(sourceUrl: string, check: TocCheck) {
    const next = new Map(checks.value)
    next.set(sourceUrl, check)
    checks.value = next
  }

  function setChecking(sourceUrl: string, active: boolean) {
    const next = new Set(checkingUrls.value)
    if (active) next.add(sourceUrl)
    else next.delete(sourceUrl)
    checkingUrls.value = next
  }

  function cancel() {
    generation += 1
    for (const controller of activeControllers) {
      controller.abort()
    }
    activeControllers.clear()
    inflight.clear()
    checkingUrls.value = new Set()
    clickCheckingUrl.value = ''
    pendingConfirm.value = null
  }

  function runSingleCheck(
    bookId: string,
    candidate: NovelSwapCandidate,
    gen: number,
    externalSignal?: AbortSignal,
  ): Promise<TocCheck> {
    if (gen !== generation) {
      return Promise.reject(new DOMException('Cancelled', 'AbortError'))
    }
    const existing = inflight.get(candidate.sourceUrl)
    if (existing) return existing
    if (!candidate.bookUrl) {
      return Promise.reject(new Error('Missing bookUrl'))
    }

    const ownController = externalSignal ? null : new AbortController()
    if (ownController) activeControllers.add(ownController)
    const signal = externalSignal ?? ownController!.signal

    setChecking(candidate.sourceUrl, true)
    const promise = deps.checkNovelSwap(
      bookId,
      {
        sourceId: candidate.sourceId,
        sourceUrl: candidate.sourceUrl,
        bookUrl: candidate.bookUrl,
      },
      signal,
    )
      .then(res => {
        if (gen === generation) {
          setCheck(candidate.sourceUrl, res.tocCheck)
        }
        return res.tocCheck
      })
      .finally(() => {
        if (ownController) activeControllers.delete(ownController)
        if (inflight.get(candidate.sourceUrl) === promise) {
          inflight.delete(candidate.sourceUrl)
        }
        if (gen === generation && !inflight.has(candidate.sourceUrl)) {
          setChecking(candidate.sourceUrl, false)
        }
      })
    inflight.set(candidate.sourceUrl, promise)
    return promise
  }

  function precheckTop(
    bookId: string,
    candidates: readonly NovelSwapCandidate[],
    limit = 5,
  ) {
    const targets = candidates
      .filter(isSwappableCandidate)
      .slice(0, limit)
      .filter(c => !checks.value.has(c.sourceUrl) && !inflight.has(c.sourceUrl))
    if (!bookId || targets.length === 0) return

    const gen = generation
    const controller = new AbortController()
    activeControllers.add(controller)
    void runPrecheckQueue(targets, 2, controller.signal, async (cand, sig) => {
      if (gen !== generation) return
      try {
        await runSingleCheck(bookId, cand, gen, sig)
      } catch {
        // Ignore background precheck errors; clicking Swap will re-check and surface errors.
      }
    }).finally(() => {
      activeControllers.delete(controller)
    })
  }

  function startPrecheck(bookId: string, candidates: readonly NovelSwapCandidate[]) {
    cancel()
    checks.value = new Map()
    precheckTop(bookId, candidates, 5)
  }

  async function executeSwapWithConflictCatch(
    candidate: NovelSwapCandidate,
    force: boolean,
    doSwap: (candidate: NovelSwapCandidate, force: boolean) => Promise<void>,
    gen: number,
  ): Promise<void> {
    try {
      await doSwap(candidate, force)
      if (gen === generation) {
        pendingConfirm.value = null
      }
    } catch (err) {
      const conflictMessage = deps.getConflictMessage(err)
      if (conflictMessage !== null && !force) {
        if (gen !== generation) {
          throw err
        }
        const confirm = buildConflictConfirmState(candidate, conflictMessage)
        const prev = checks.value.get(candidate.sourceUrl)
        setCheck(candidate.sourceUrl, {
          verdict: 'mismatch',
          currentChapters: prev?.currentChapters ?? 0,
          candidateChapters: prev?.candidateChapters ?? 0,
          currentChapterFound: false,
          titleOverlap: prev?.titleOverlap ?? 0,
          reasons: conflictMessage
            ? [conflictMessage.replace(/^目录对不上：\s*/, '').trim()]
            : prev?.reasons ?? ['新源目录与当前书不匹配'],
        })
        pendingConfirm.value = confirm
        return
      }
      throw err
    }
  }

  async function requestSwap(
    bookId: string,
    candidate: NovelSwapCandidate,
    doSwap: (candidate: NovelSwapCandidate, force: boolean) => Promise<void>,
  ): Promise<void> {
    if (!candidate.bookUrl) return
    const gen = generation
    pendingConfirm.value = null

    let check = checks.value.get(candidate.sourceUrl)
    if (!check) {
      clickCheckingUrl.value = candidate.sourceUrl
      try {
        check = await runSingleCheck(bookId, candidate, gen)
      } catch (err) {
        if (gen !== generation) return
        throw err
      } finally {
        if (gen === generation && clickCheckingUrl.value === candidate.sourceUrl) {
          clickCheckingUrl.value = ''
        }
      }
      if (gen !== generation) return
    }

    const confirm = buildConfirmState(candidate, check)
    if (confirm) {
      pendingConfirm.value = confirm
      return
    }
    await executeSwapWithConflictCatch(candidate, false, doSwap, gen)
  }

  async function confirmSwap(
    doSwap: (candidate: NovelSwapCandidate, force: boolean) => Promise<void>,
  ): Promise<void> {
    const current = pendingConfirm.value
    if (!current) return
    const gen = generation
    await executeSwapWithConflictCatch(current.candidate, current.force, doSwap, gen)
  }

  function cancelConfirm() {
    pendingConfirm.value = null
  }

  return {
    checks,
    checkingUrls,
    clickCheckingUrl,
    pendingConfirm,
    startPrecheck,
    precheckTop,
    cancel,
    requestSwap,
    confirmSwap,
    cancelConfirm,
  }
}

export type NovelSwapCheckController = ReturnType<typeof createNovelSwapCheck>

export interface NovelSwapStreamDeps {
  openStream: (
    bookId: string,
    handlers: {
      onStart?: (data: NovelSwapCandidatesStartEvent) => void
      onCandidate?: (data: NovelSwapCandidate) => void
      onDone?: (data: NovelSwapCandidatesDoneEvent) => void
      onStreamError?: () => void
    },
  ) => () => void
  swapCheck: NovelSwapCheckController
  isSwapping?: () => boolean
  precheckDelayMs?: number
  onError?: (message: string) => void
}

export function createNovelSwapStream(deps: NovelSwapStreamDeps) {
  const candidates = ref<NovelSwapCandidate[]>([])
  const loading = ref(false)
  const listFocused = ref(false)
  const interactedLock = ref(false)
  const streamDone = ref(false)

  let streamGeneration = 0
  let closeStream: (() => void) | null = null
  let precheckTimer: ReturnType<typeof setTimeout> | null = null

  const isOrderLocked = computed(
    () =>
      interactedLock.value ||
      listFocused.value ||
      Boolean(deps.swapCheck.clickCheckingUrl.value) ||
      Boolean(deps.swapCheck.pendingConfirm.value) ||
      Boolean(deps.isSwapping?.()),
  )

  const orderedCandidates = computed(() =>
    isOrderLocked.value
      ? candidates.value
      : orderSwapCandidates(candidates.value, deps.swapCheck.checks.value),
  )

  function clearPrecheckTimer() {
    if (precheckTimer) {
      clearTimeout(precheckTimer)
      precheckTimer = null
    }
  }

  function snapshotOrderIfNeeded() {
    if (!isOrderLocked.value && candidates.value.length > 0) {
      candidates.value = orderSwapCandidates(candidates.value, deps.swapCheck.checks.value)
    }
  }

  function lockOrder() {
    snapshotOrderIfNeeded()
    interactedLock.value = true
  }

  function setListFocused(focused: boolean) {
    if (focused) {
      snapshotOrderIfNeeded()
    }
    listFocused.value = focused
  }

  function stop() {
    streamGeneration += 1
    clearPrecheckTimer()
    if (closeStream) {
      closeStream()
      closeStream = null
    }
    loading.value = false
    deps.swapCheck.cancel()
  }

  function start(bookId: string) {
    stop()
    if (!bookId) {
      candidates.value = []
      streamDone.value = false
      return
    }
    deps.swapCheck.checks.value = new Map()
    candidates.value = []
    interactedLock.value = false
    streamDone.value = false
    loading.value = true

    const myGen = streamGeneration
    const delayMs = deps.precheckDelayMs ?? 8000
    precheckTimer = setTimeout(() => {
      precheckTimer = null
      if (myGen !== streamGeneration) return
      deps.swapCheck.precheckTop(bookId, orderedCandidates.value, 5)
    }, delayMs)

    closeStream = deps.openStream(bookId, {
      onStart: () => {
        if (myGen !== streamGeneration) return
      },
      onCandidate: candidate => {
        if (myGen !== streamGeneration) return
        const locked = isOrderLocked.value
        if (locked) {
          snapshotOrderIfNeeded()
          interactedLock.value = true
        }
        candidates.value = insertSwapCandidate(
          candidates.value,
          candidate,
          deps.swapCheck.checks.value,
          locked,
        )
      },
      onDone: () => {
        if (myGen !== streamGeneration) return
        clearPrecheckTimer()
        loading.value = false
        streamDone.value = true
        closeStream = null
        deps.swapCheck.precheckTop(bookId, orderedCandidates.value, 5)
      },
      onStreamError: () => {
        if (myGen !== streamGeneration) return
        clearPrecheckTimer()
        loading.value = false
        closeStream = null
        deps.swapCheck.cancel()
        deps.onError?.('换源测速连接中断，已保留已找到的候选')
      },
    })
  }

  return {
    candidates,
    orderedCandidates,
    loading,
    listFocused,
    interactedLock,
    streamDone,
    isOrderLocked,
    start,
    stop,
    lockOrder,
    setListFocused,
  }
}
