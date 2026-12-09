<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { onBeforeRouteLeave, useRoute, useRouter } from 'vue-router'
import { describeApiError } from '../api/client'
import { fontCssUrl, getFontFamilies } from '../api/epub'
import {
  createNovelPurifyRule,
  deleteNovelPurifyRule,
  getNovelBook,
  getNovelCacheAheadStatus,
  getNovelChapter,
  getNovelChapterFromSource,
  getNovelProgress,
  getNovelToc,
  listNovelPurifyRules,
  putNovelProgress,
  startNovelCacheAhead,
  swapNovelSource,
  updateNovelPurifyRule,
  type NovelBook,
  type NovelCacheAheadStatus,
  type NovelChapterContent,
  type NovelPurifyRule,
  type NovelSwapCandidate,
  type NovelTocItem,
} from '../api/novel'
import { readPreferences, updateEpubPreferences } from '../api/personal'
import NovelReaderDrawer, { type NovelDrawerTab } from '../components/novel/NovelReaderDrawer.vue'
import ReaderHelpDialog from '../components/reader/ReaderHelpDialog.vue'
import { epubDefaults, epubSettings, type EpubReaderSettings } from '../lib/epub'
import {
  computeRulerCacheMetrics,
  estimateReadingMinutes,
  filterApplicablePurifyRules,
  resolveNovelFontStack,
  resolveNovelThemeColors,
  splitParagraphs,
} from '../lib/novel-reader'
import { formatFromSourceError, formatSwapError } from '../lib/novel-swap-check'
import { useNovelSwapCheck, useNovelSwapStream } from '../lib/use-novel-swap-check'
import { useReaderNavigation } from '../lib/reader-navigation'
import { currentUser } from '../router'
import '../styles/epub-reader.css'
import '../styles/novel-reader.css'
import '../styles/reader.css'
import { theme as siteTheme } from '../styles/theme'

const route = useRoute()
const router = useRouter()
const { closeReader: closeViaHistory, source: readerSource } = useReaderNavigation()

const bookId = computed(() => String(route.params.id ?? ''))
const chapterIndex = computed(() => {
  const raw = Number.parseInt(String(route.params.chapter ?? '0'), 10)
  return Number.isFinite(raw) && raw >= 0 ? raw : 0
})

const book = ref<NovelBook | null>(null)
const tocItems = ref<NovelTocItem[]>([])
const chapter = ref<NovelChapterContent | null>(null)
const swapCheck = useNovelSwapCheck()
const allPurifyRules = ref<NovelPurifyRule[]>([])
const fontFamilies = ref<string[]>([])
const settings = ref<EpubReaderSettings>({ ...epubDefaults })

const loaded = ref(false)
const chapterLoading = ref(false)
const failure = ref('')
const shown = ref(true)
const drawerOpen = ref(false)
const drawerTab = ref<NovelDrawerTab>('toc')
const helpOpen = ref(false)
const message = ref('')
const syncState = ref<'synced' | 'syncing' | 'error'>('synced')
const clockText = ref(new Date().toTimeString().slice(0, 5))

const swappingSourceUrl = ref('')
const swapStream = useNovelSwapStream(swapCheck, {
  isSwapping: () => Boolean(swappingSourceUrl.value),
  onError: msg => notify(msg),
})
const candidates = swapStream.candidates
const orderedCandidates = swapStream.orderedCandidates
const loadingCandidates = swapStream.loading
const loadingFromSource = ref(false)
const loadingFromSourceUrl = ref('')
const singleSourceOverride = ref<{ sourceId: string; sourceName: string } | null>(null)
const purifyLoading = ref(false)
const purifyError = ref('')
const cachingAhead = ref(false)
const cacheStatus = ref<NovelCacheAheadStatus | null>(null)

const stageRef = ref<HTMLElement | null>(null)
const clipRef = ref<HTMLElement | null>(null)
const columnsRef = ref<HTMLElement | null>(null)
const scrollRef = ref<HTMLElement | null>(null)

const stageWidth = ref(typeof window !== 'undefined' ? window.innerWidth : 1024)
const clipWidth = ref(800)
const currentPage = ref(0)
const totalPages = ref(1)
const currentChapterOffset = ref(0)

let loadedBookId = ''
let initialProgressChecked = false
let pendingRestoreMode: 'saved' | 'start' | 'end' = 'saved'
let pendingSavedOffset = 0
let lastModifiedSavedAt = 0
let lastPersistedKey = ''
let layoutLock = false

let unmounted = false
let bookAbort: AbortController | null = null
let chapterAbort: AbortController | null = null
let fromSourceAbort: AbortController | null = null
let clockTimer: ReturnType<typeof setInterval> | null = null
let noticeTimer: ReturnType<typeof setTimeout> | null = null
let progressTimer: ReturnType<typeof setTimeout> | null = null
let prefetchTimers: ReturnType<typeof setTimeout>[] = []
let cachePollTimer: ReturnType<typeof setTimeout> | null = null
let resizeObserver: ResizeObserver | null = null
const injectedFontLinks: HTMLLinkElement[] = []

let touchStart: { x: number; y: number; time: number } | null = null
let lastSwipeAt = 0

const isAdmin = computed(() => Boolean(currentUser.value?.roles.includes('ADMIN')))
const themeInfo = computed(() => resolveNovelThemeColors(settings.value.theme, siteTheme.value))
const fontStack = computed(() => resolveNovelFontStack(settings.value.fontFamily))
const isScrollMode = computed(() => settings.value.flow === 'scroll')
const colGap = 48

const effectiveSideMargin = computed(() => {
  if (stageWidth.value < 520) return Math.min(settings.value.margin, 20)
  return settings.value.margin
})

const effectiveColumnCount = computed(() => {
  if (isScrollMode.value) return 1
  if (settings.value.columns === 'single') return 1
  if (settings.value.columns === 'spread') return clipWidth.value >= 640 ? 2 : 1
  return clipWidth.value >= 840 ? 2 : 1
})

const paragraphs = computed(() => splitParagraphs(chapter.value?.content ?? ''))
const readingMinutes = computed(() => estimateReadingMinutes(chapter.value?.content ?? ''))
const rulerMetrics = computed(() => computeRulerCacheMetrics(tocItems.value, chapter.value?.chapterIndex ?? chapterIndex.value))

const currentSourceId = computed(() => {
  const cur = candidates.value.find(c => c.isCurrent)
  return cur?.sourceId ?? null
})

const applicablePurifyRules = computed(() =>
  filterApplicablePurifyRules(
    allPurifyRules.value,
    bookId.value,
    currentSourceId.value,
    book.value?.sourceUrl ?? null,
  ),
)

const displayTitle = computed(() => chapter.value?.title || `第 ${chapterIndex.value + 1} 章`)
const mastSourceLabel = computed(() => {
  if (book.value?.kind === 'local_txt') return '本地 TXT'
  return book.value?.sourceName ? `网络书源 · ${book.value.sourceName}` : '网络书源'
})

const helpItems = [
  '翻页：键盘 ← →、PageUp / PageDown、空格，点击屏幕左右边缘，或手机左右滑动。',
  '标尺与抽屉：点击底部标尺跳章；右上按钮可打开目录、换源、净化与排版抽屉。',
  '快捷键：T 打开目录，Esc 关闭抽屉或帮助，? 打开本说明。',
]

function notify(text: string) {
  message.value = text
  if (noticeTimer) clearTimeout(noticeTimer)
  noticeTimer = setTimeout(() => {
    message.value = ''
  }, 2100)
}

function clearPrefetchTimers() {
  for (const timer of prefetchTimers) clearTimeout(timer)
  prefetchTimers = []
}

function syncFontCssLinks(families: string[]) {
  while (injectedFontLinks.length > 0) {
    injectedFontLinks.pop()?.remove()
  }
  for (const family of families) {
    const link = document.createElement('link')
    link.rel = 'stylesheet'
    link.href = fontCssUrl(family)
    document.head.appendChild(link)
    injectedFontLinks.push(link)
  }
}

function computeVisibleCharOffset(): number {
  const list = paragraphs.value
  if (list.length === 0) return 0

  if (isScrollMode.value) {
    const scroller = scrollRef.value
    if (!scroller) return 0
    if (scroller.scrollTop <= 8) return 0
    const viewTop = scroller.getBoundingClientRect().top + 12
    const pEls = scroller.querySelectorAll<HTMLElement>('.nr-p')
    for (const el of pEls) {
      const rect = el.getBoundingClientRect()
      if (rect.bottom > viewTop) {
        return Number.parseInt(el.dataset.start ?? '0', 10) || 0
      }
    }
    return list[list.length - 1].startOffset
  }

  if (currentPage.value <= 0) return 0
  const clip = clipRef.value
  if (!clip) return 0
  const clipRect = clip.getBoundingClientRect()
  const pEls = clip.querySelectorAll<HTMLElement>('.nr-p')
  for (const el of pEls) {
    const rects = Array.from(el.getClientRects()).filter(r => r.width > 0 && r.height > 0)
    const start = Number.parseInt(el.dataset.start ?? '0', 10) || 0
    const end = Number.parseInt(el.dataset.end ?? '0', 10) || start
    for (let i = 0; i < rects.length; i++) {
      const rect = rects[i]
      if (rect.right > clipRect.left + 4 && rect.left < clipRect.right - 4) {
        if (i === 0 || rects.length <= 1 || end <= start) return start
        const span = end - start
        return Math.min(end - 1, start + Math.max(1, Math.round((i / rects.length) * span)))
      }
    }
  }
  return list[0].startOffset
}

function findParagraphElementForOffset(root: HTMLElement | null, offset: number): HTMLElement | null {
  if (!root || offset <= 0) return null
  const pEls = root.querySelectorAll<HTMLElement>('.nr-p')
  let candidate: HTMLElement | null = null
  for (const el of pEls) {
    const start = Number.parseInt(el.dataset.start ?? '0', 10) || 0
    const end = Number.parseInt(el.dataset.end ?? '0', 10) || 0
    if (offset >= start && offset < end) return el
    if (start <= offset) candidate = el
  }
  return candidate
}

async function layoutAndRestore(mode: 'saved' | 'start' | 'end' | 'preserve', targetOffset = 0) {
  layoutLock = true
  try {
    await nextTick()
    if (stageRef.value) {
      stageWidth.value = Math.max(240, Math.floor(stageRef.value.clientWidth))
      await nextTick()
    }
    if (isScrollMode.value) {
      const scroller = scrollRef.value
      if (scroller) {
        if (mode === 'end') {
          scroller.scrollTop = scroller.scrollHeight
        } else if ((mode === 'saved' || mode === 'preserve') && targetOffset > 0) {
          const el = findParagraphElementForOffset(scroller, targetOffset)
          el?.scrollIntoView({ block: 'start' })
        } else {
          scroller.scrollTop = 0
        }
      }
      currentChapterOffset.value = computeVisibleCharOffset()
      return
    }

    const clip = clipRef.value
    const cols = columnsRef.value
    if (!clip || !cols) return
    const width = Math.max(240, Math.floor(clip.clientWidth))
    clipWidth.value = width
    await nextTick()

    const step = width + colGap
    const rawScrollWidth = cols.scrollWidth
    const pages = Math.max(1, Math.ceil((rawScrollWidth - 2) / step))
    totalPages.value = pages

    let nextPage = 0
    if (mode === 'end') {
      nextPage = pages - 1
    } else if ((mode === 'saved' || mode === 'preserve') && targetOffset > 0) {
      const targetEl = findParagraphElementForOffset(cols, targetOffset)
      if (targetEl) {
        const prevTransform = cols.style.transform
        cols.style.transform = 'translateX(0px)'
        const colsLeft = cols.getBoundingClientRect().left
        const rects = Array.from(targetEl.getClientRects()).filter(r => r.width > 0 && r.height > 0)
        const start = Number.parseInt(targetEl.dataset.start ?? '0', 10) || 0
        const end = Number.parseInt(targetEl.dataset.end ?? '0', 10) || start
        const frac = end > start ? Math.max(0, Math.min(0.999, (targetOffset - start) / (end - start))) : 0
        const rectIdx = rects.length > 0 ? Math.min(rects.length - 1, Math.floor(frac * rects.length)) : 0
        const elRect = rects[rectIdx] ?? targetEl.getBoundingClientRect()
        cols.style.transform = prevTransform
        const relLeft = elRect.left - colsLeft
        nextPage = Math.max(0, Math.min(pages - 1, Math.floor((relLeft + 4) / step)))
      }
    } else {
      nextPage = Math.max(0, Math.min(pages - 1, currentPage.value))
      if (mode === 'start') nextPage = 0
    }

    currentPage.value = nextPage
    await nextTick()
    currentChapterOffset.value = computeVisibleCharOffset()
  } finally {
    layoutLock = false
  }
}

async function flushProgress(keepalive = false) {
  const id = bookId.value
  const ch = chapter.value
  if (!id || !ch) return
  const offset = computeVisibleCharOffset()
  currentChapterOffset.value = offset
  const key = `${id}:${ch.chapterIndex}:${offset}`
  if (key === lastPersistedKey) {
    syncState.value = 'synced'
    return
  }

  syncState.value = 'syncing'
  lastModifiedSavedAt = Date.now()
  try {
    await putNovelProgress(
      id,
      {
        chapterIndex: ch.chapterIndex,
        chapterTitle: ch.title,
        chapterOffset: offset,
      },
      keepalive,
    )
    lastPersistedKey = key
    syncState.value = 'synced'
  } catch {
    syncState.value = 'error'
  }
}

function scheduleProgressSave(immediate = false) {
  if (progressTimer) {
    clearTimeout(progressTimer)
    progressTimer = null
  }
  syncState.value = 'syncing'
  const elapsed = Date.now() - lastModifiedSavedAt
  if (immediate || elapsed >= 300) {
    void flushProgress(false)
    return
  }
  progressTimer = setTimeout(() => {
    progressTimer = null
    void flushProgress(false)
  }, Math.max(40, 300 - elapsed))
}

async function refreshToc() {
  if (!bookId.value) return
  try {
    const res = await getNovelToc(bookId.value, { order: 'asc' })
    tocItems.value = res.items
  } catch {
    // non-fatal
  }
}

function loadSwapCandidates() {
  if (!bookId.value || book.value?.kind === 'local_txt') {
    swapStream.stop()
    swapStream.candidates.value = []
    return
  }
  swapStream.start(bookId.value)
}

async function loadPurifyRules() {
  try {
    const res = await listNovelPurifyRules()
    allPurifyRules.value = res.items
  } catch {
    // non-fatal
  }
}

async function ensureBookContext(id: string) {
  if (loadedBookId === id && book.value?.id === id) return

  bookAbort?.abort()
  const controller = new AbortController()
  bookAbort = controller

  const [bookRes, tocRes, progressRes, prefs, families] = await Promise.all([
    getNovelBook(id, controller.signal),
    getNovelToc(id, { order: 'asc' }, controller.signal),
    getNovelProgress(id, controller.signal).catch(() => null),
    readPreferences(controller.signal).catch(() => ({})),
    getFontFamilies(controller.signal).catch(() => []),
  ])
  if (controller.signal.aborted) return

  book.value = bookRes.book
  tocItems.value = tocRes.items
  settings.value = epubSettings((prefs as Record<string, unknown>).epubReader)
  fontFamilies.value = families
  syncFontCssLinks(families)
  loadedBookId = id
  document.title = `${bookRes.book.title} · 阅读`

  if (!initialProgressChecked) {
    initialProgressChecked = true
    if (progressRes && progressRes.chapterIndex === chapterIndex.value && progressRes.chapterOffset > 0) {
      pendingRestoreMode = 'saved'
      pendingSavedOffset = progressRes.chapterOffset
    } else {
      pendingRestoreMode = 'start'
      pendingSavedOffset = 0
    }
  }

  void loadPurifyRules()
  if (bookRes.book.kind === 'network') {
    loadSwapCandidates()
  } else {
    swapStream.stop()
    swapStream.candidates.value = []
  }
}

function cancelFromSource() {
  fromSourceAbort?.abort()
  fromSourceAbort = null
  loadingFromSource.value = false
  loadingFromSourceUrl.value = ''
}

async function loadChapter(refresh = false) {
  const id = bookId.value
  const index = chapterIndex.value
  if (!id) return

  chapterAbort?.abort()
  cancelFromSource()
  clearPrefetchTimers()
  const controller = new AbortController()
  chapterAbort = controller
  chapterLoading.value = true
  failure.value = ''
  singleSourceOverride.value = null

  try {
    await ensureBookContext(id)
    if (controller.signal.aborted) return

    const ch = await getNovelChapter(id, index, refresh, controller.signal)
    if (controller.signal.aborted) return

    const tocItem = tocItems.value.find(item => item.index === index)
    if (Boolean(tocItem?.isVolume) || !ch.content.trim()) {
      const fallbackNext = tocItems.value.find(item => item.index > index && !item.isVolume)?.index ?? null
      const nextTarget = ch.nextChapterIndex !== null ? ch.nextChapterIndex : fallbackNext
      if (nextTarget !== null && nextTarget !== index) {
        await router.replace({ name: 'novel-reader', params: { id, chapter: nextTarget } })
        return
      }
    }

    chapter.value = ch
    loaded.value = true

    const mode = refresh ? 'preserve' : pendingRestoreMode
    const offset = refresh ? currentChapterOffset.value : pendingSavedOffset
    pendingRestoreMode = 'start'
    pendingSavedOffset = 0
    await layoutAndRestore(mode, offset)

    if (!refresh) {
      scheduleProgressSave(true)
    }

    if (book.value?.kind === 'network') {
      void refreshToc()
      prefetchTimers.push(setTimeout(() => void refreshToc(), 700))
      prefetchTimers.push(setTimeout(() => void refreshToc(), 1800))
    }
  } catch (error) {
    if (controller.signal.aborted) return
    failure.value = describeApiError(error)
  } finally {
    if (!controller.signal.aborted) {
      chapterLoading.value = false
    }
  }
}

function goChapter(targetIndex: number | null, mode: 'start' | 'end' = 'start') {
  if (targetIndex === null || !bookId.value) return
  if (progressTimer) {
    clearTimeout(progressTimer)
    progressTimer = null
  }
  void flushProgress(false)
  pendingRestoreMode = mode
  pendingSavedOffset = 0
  if (targetIndex === chapterIndex.value) {
    void layoutAndRestore(mode, 0)
    return
  }
  void router.push({ name: 'novel-reader', params: { id: bookId.value, chapter: targetIndex } })
}

function stepPage(delta: 1 | -1) {
  if (chapterLoading.value || !chapter.value) return
  if (isScrollMode.value) {
    const scroller = scrollRef.value
    if (!scroller) return
    const step = Math.max(160, Math.round(scroller.clientHeight * 0.85))
    const maxScroll = Math.max(0, scroller.scrollHeight - scroller.clientHeight)
    if (delta > 0) {
      if (scroller.scrollTop >= maxScroll - 8) {
        if (chapter.value.nextChapterIndex !== null) {
          goChapter(chapter.value.nextChapterIndex, 'start')
        } else {
          notify('已经是最后一章')
        }
        return
      }
      scroller.scrollTop = Math.min(maxScroll, scroller.scrollTop + step)
    } else {
      if (scroller.scrollTop <= 8) {
        if (chapter.value.prevChapterIndex !== null) {
          goChapter(chapter.value.prevChapterIndex, 'end')
        } else {
          notify('已经是第一章')
        }
        return
      }
      scroller.scrollTop = Math.max(0, scroller.scrollTop - step)
    }
    currentChapterOffset.value = computeVisibleCharOffset()
    scheduleProgressSave()
    return
  }

  const next = currentPage.value + delta
  if (next >= totalPages.value) {
    if (chapter.value.nextChapterIndex !== null) {
      goChapter(chapter.value.nextChapterIndex, 'start')
    } else {
      notify('已经是最后一章')
    }
    return
  }
  if (next < 0) {
    if (chapter.value.prevChapterIndex !== null) {
      goChapter(chapter.value.prevChapterIndex, 'end')
    } else {
      notify('已经是第一章')
    }
    return
  }

  currentPage.value = next
  void nextTick().then(() => {
    currentChapterOffset.value = computeVisibleCharOffset()
    scheduleProgressSave()
  })
}

function onStageClick(event: MouseEvent) {
  if (Date.now() - lastSwipeAt < 350) return
  if (window.getSelection()?.toString()) return
  const target = event.target as HTMLElement | null
  if (target?.closest('button, a, input, select')) return
  const stage = stageRef.value
  if (!stage) return
  const rect = stage.getBoundingClientRect()
  const ratio = (event.clientX - rect.left) / Math.max(1, rect.width)
  if (ratio < 0.28) {
    stepPage(-1)
  } else if (ratio > 0.72) {
    stepPage(1)
  } else {
    shown.value = !shown.value
  }
}

function onTouchStart(event: TouchEvent) {
  if (event.touches.length !== 1) return
  const t = event.touches[0]
  touchStart = { x: t.clientX, y: t.clientY, time: Date.now() }
}

function onTouchEnd(event: TouchEvent) {
  if (!touchStart || event.changedTouches.length !== 1) return
  const t = event.changedTouches[0]
  const dx = t.clientX - touchStart.x
  const dy = t.clientY - touchStart.y
  const dt = Date.now() - touchStart.time
  touchStart = null
  if (dt < 700 && Math.abs(dx) >= 40 && Math.abs(dx) > Math.abs(dy) * 1.2) {
    lastSwipeAt = Date.now()
    stepPage(dx < 0 ? 1 : -1)
  }
}

function onPointerDown(event: PointerEvent) {
  if (event.pointerType === 'mouse' && event.button === 0) {
    touchStart = { x: event.clientX, y: event.clientY, time: Date.now() }
  }
}

function onPointerUp(event: PointerEvent) {
  if (event.pointerType !== 'mouse' || !touchStart) return
  const dx = event.clientX - touchStart.x
  const dy = event.clientY - touchStart.y
  const dt = Date.now() - touchStart.time
  touchStart = null
  if (dt < 700 && Math.abs(dx) >= 56 && Math.abs(dx) > Math.abs(dy) * 1.3) {
    lastSwipeAt = Date.now()
    stepPage(dx < 0 ? 1 : -1)
  }
}

function onScrollViewport() {
  if (!isScrollMode.value) return
  currentChapterOffset.value = computeVisibleCharOffset()
  scheduleProgressSave()
}

function openDrawer(tab: NovelDrawerTab) {
  if (drawerOpen.value && drawerTab.value === tab) {
    drawerOpen.value = false
  } else {
    drawerTab.value = tab
    drawerOpen.value = true
  }
}

function jumpToRulerPos(pos: number) {
  const target = rulerMetrics.value.readable[pos]
  if (!target || target.index === chapterIndex.value) return
  goChapter(target.index, 'start')
}

async function handleCacheAhead() {
  if (!book.value || cachingAhead.value) return
  cachingAhead.value = true
  cacheStatus.value = null
  try {
    await startNovelCacheAhead(book.value.id, {
      fromIndex: chapterIndex.value,
      count: 50,
    })
    await pollCacheAhead(book.value.id)
  } catch (error) {
    cachingAhead.value = false
    notify(describeApiError(error))
  }
}

async function pollCacheAhead(id: string) {
  if (cachePollTimer) {
    clearTimeout(cachePollTimer)
    cachePollTimer = null
  }
  try {
    const status = await getNovelCacheAheadStatus(id)
    cacheStatus.value = status
    if (status.running) {
      cachePollTimer = setTimeout(() => {
        void pollCacheAhead(id)
      }, 450)
      return
    }
    cachingAhead.value = false
    await refreshToc()
    notify('缓存完成')
  } catch (error) {
    cachingAhead.value = false
    notify(describeApiError(error))
  }
}

async function executeSwapSource(candidate: NovelSwapCandidate, force: boolean) {
  if (!book.value || !candidate.bookUrl || swappingSourceUrl.value) return
  cancelFromSource()
  swappingSourceUrl.value = candidate.sourceUrl
  let swapped = false
  try {
    const res = await swapNovelSource(book.value.id, {
      sourceId: candidate.sourceId,
      sourceUrl: candidate.sourceUrl,
      bookUrl: candidate.bookUrl,
      force,
    })
    book.value = res.book
    singleSourceOverride.value = null
    swapped = true
    await refreshToc()
    if (res.newChapterIndex !== chapterIndex.value) {
      pendingRestoreMode = 'start'
      await router.replace({
        name: 'novel-reader',
        params: { id: book.value.id, chapter: res.newChapterIndex },
      })
    } else {
      await loadChapter(false)
    }
    notify(`已换源到「${candidate.sourceName}」`)
  } finally {
    swappingSourceUrl.value = ''
    // After the flag is cleared, so the new stream does not start with a frozen order.
    if (swapped && !unmounted) loadSwapCandidates()
  }
}

async function handleSwapSource(candidate: NovelSwapCandidate) {
  if (!book.value || !candidate.bookUrl || swappingSourceUrl.value || swapCheck.clickCheckingUrl.value) return
  swapStream.lockOrder()
  try {
    await swapCheck.requestSwap(book.value.id, candidate, executeSwapSource)
  } catch (error) {
    notify(formatSwapError(error, describeApiError))
  }
}

async function handleConfirmSwapSource() {
  try {
    await swapCheck.confirmSwap(executeSwapSource)
  } catch (error) {
    notify(formatSwapError(error, describeApiError))
  }
}

async function handleFetchFromSource(sourceUrl: string) {
  if (!book.value) return
  const candidate = candidates.value.find(c => c.sourceUrl === sourceUrl)
  if (!candidate) return
  cancelFromSource()
  const controller = new AbortController()
  fromSourceAbort = controller
  loadingFromSource.value = true
  loadingFromSourceUrl.value = sourceUrl
  try {
    const res = await getNovelChapterFromSource(
      book.value.id,
      chapterIndex.value,
      {
        sourceId: candidate.sourceId,
        sourceUrl: candidate.sourceUrl,
        bookUrl: candidate.bookUrl,
      },
      controller.signal,
    )
    if (controller.signal.aborted) return
    if (chapter.value) {
      chapter.value = {
        ...chapter.value,
        title: res.title || chapter.value.title,
        content: res.content,
        purifyRemovedCount: res.purifyRemovedCount,
      }
      singleSourceOverride.value = { sourceId: res.sourceId, sourceName: res.sourceName }
      await layoutAndRestore('start', 0)
    }
    if (controller.signal.aborted) return
    notify(`已从「${res.sourceName}」拉取这一章`)
  } catch (error) {
    if (controller.signal.aborted) return
    notify(formatFromSourceError(error, describeApiError))
  } finally {
    if (fromSourceAbort === controller) {
      fromSourceAbort = null
      loadingFromSource.value = false
      loadingFromSourceUrl.value = ''
    }
  }
}

async function handleClearSingleSource() {
  cancelFromSource()
  singleSourceOverride.value = null
  await loadChapter(false)
}

async function handleTogglePurifyRule(rule: NovelPurifyRule) {
  purifyLoading.value = true
  purifyError.value = ''
  try {
    await updateNovelPurifyRule(rule.id, { enabled: !rule.enabled })
    await loadPurifyRules()
    await loadChapter(true)
  } catch (error) {
    purifyError.value = describeApiError(error)
  } finally {
    purifyLoading.value = false
  }
}

async function handleCreatePurifyRule(payload: {
  name: string
  pattern: string
  replacement: string
  isRegex: boolean
}) {
  if (!book.value) return
  purifyLoading.value = true
  purifyError.value = ''
  try {
    await createNovelPurifyRule({
      name: payload.name,
      pattern: payload.pattern,
      replacement: payload.replacement,
      isRegex: payload.isRegex,
      scopeType: 'book',
      scopeTarget: book.value.id,
      enabled: true,
    })
    await loadPurifyRules()
    await loadChapter(true)
    notify('已添加本书净化规则')
  } catch (error) {
    purifyError.value = describeApiError(error)
  } finally {
    purifyLoading.value = false
  }
}

async function handleDeletePurifyRule(ruleId: string) {
  purifyLoading.value = true
  purifyError.value = ''
  try {
    await deleteNovelPurifyRule(ruleId)
    await loadPurifyRules()
    await loadChapter(true)
  } catch (error) {
    purifyError.value = describeApiError(error)
  } finally {
    purifyLoading.value = false
  }
}

function handleUpdateSetting(patch: Partial<EpubReaderSettings>) {
  const prevOffset = computeVisibleCharOffset()
  settings.value = epubSettings({ ...settings.value, ...patch })
  void layoutAndRestore('preserve', prevOffset)
  const userId = currentUser.value?.id
  if (userId) {
    void updateEpubPreferences(userId, () => currentUser.value?.id, patch).catch(error => notify(describeApiError(error)))
  }
}

function closeReader() {
  void flushProgress(true)
  if (readerSource) {
    closeViaHistory()
  } else {
    void router.replace({ name: 'novel-book', params: { id: bookId.value } })
  }
}

function onKeyDown(event: KeyboardEvent) {
  const target = event.target as HTMLElement | null
  if (target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.tagName === 'SELECT' || target.isContentEditable)) {
    if (event.key === 'Escape') target.blur()
    return
  }
  if (event.key === 'Escape') {
    if (helpOpen.value) helpOpen.value = false
    else if (drawerOpen.value) drawerOpen.value = false
    return
  }
  if (event.key === '?' || (event.key === '/' && event.shiftKey)) {
    event.preventDefault()
    helpOpen.value = !helpOpen.value
    return
  }
  if (event.key === 't' || event.key === 'T') {
    event.preventDefault()
    openDrawer('toc')
    return
  }
  if (event.key === 'ArrowRight' || event.key === 'PageDown' || (event.key === ' ' && !event.shiftKey)) {
    event.preventDefault()
    stepPage(1)
  } else if (event.key === 'ArrowLeft' || event.key === 'PageUp' || (event.key === ' ' && event.shiftKey)) {
    event.preventDefault()
    stepPage(-1)
  }
}

function onPageHide() {
  void flushProgress(true)
}

watch([bookId, chapterIndex], ([nextBookId], [prevBookId]) => {
  if (nextBookId !== prevBookId) {
    initialProgressChecked = false
    loadedBookId = ''
    swapStream.stop()
  }
  void loadChapter(false)
})

watch([drawerOpen, () => settings.value.margin], () => {
  const prevOffset = computeVisibleCharOffset()
  void nextTick().then(() => layoutAndRestore('preserve', prevOffset))
})

onBeforeRouteLeave(() => {
  cancelFromSource()
  swapStream.stop()
  void flushProgress(true)
})

onMounted(() => {
  window.addEventListener('keydown', onKeyDown)
  window.addEventListener('pagehide', onPageHide)
  clockTimer = setInterval(() => {
    clockText.value = new Date().toTimeString().slice(0, 5)
  }, 30_000)

  if (typeof ResizeObserver !== 'undefined') {
    resizeObserver = new ResizeObserver(() => {
      const clip = clipRef.value
      if (layoutLock || !clip || isScrollMode.value) return
      const nextWidth = Math.max(240, Math.floor(clip.clientWidth))
      if (Math.abs(nextWidth - clipWidth.value) > 2) {
        const offset = computeVisibleCharOffset()
        void layoutAndRestore('preserve', offset)
      }
    })
  }
  void loadChapter(false).then(() => {
    if (stageRef.value && resizeObserver) {
      resizeObserver.observe(stageRef.value)
    }
  })
})

onBeforeUnmount(() => {
  unmounted = true
  window.removeEventListener('keydown', onKeyDown)
  window.removeEventListener('pagehide', onPageHide)
  if (clockTimer) clearInterval(clockTimer)
  if (noticeTimer) clearTimeout(noticeTimer)
  if (progressTimer) clearTimeout(progressTimer)
  if (cachePollTimer) clearTimeout(cachePollTimer)
  clearPrefetchTimers()
  resizeObserver?.disconnect()
  void flushProgress(true)
  bookAbort?.abort()
  chapterAbort?.abort()
  cancelFromSource()
  swapStream.stop()
  while (injectedFontLinks.length > 0) {
    injectedFontLinks.pop()?.remove()
  }
})
</script>

<template>
  <main
    class="novel-reader novel-scope"
    :class="{ show: shown, 'drawer-open': drawerOpen }"
    :data-reader-theme="themeInfo.activeTheme"
    :data-flow="settings.flow"
    :data-chapter-index="chapter?.chapterIndex ?? chapterIndex"
    :data-chapter-offset="currentChapterOffset"
    :data-page="currentPage + 1"
    :data-total-pages="totalPages"
    :style="{ '--epub-page': themeInfo.backgroundColor, '--epub-ink': themeInfo.textColor }"
  >
    <div v-if="!loaded" class="nr-status">
      <p :role="failure ? 'alert' : 'status'">{{ failure || '正在加载正文…' }}</p>
      <div class="nr-status-actions">
        <button type="button" @click="closeReader">回到书页</button>
        <button v-if="failure" type="button" @click="loadChapter(false)">重试</button>
      </div>
    </div>

    <template v-else-if="chapter">
      <div class="nr-hairline">
        <i :style="{ width: rulerMetrics.bookPercent + '%' }" />
      </div>
      <div class="nr-hairline-label">{{ rulerMetrics.bookPercent }}% · {{ displayTitle }}</div>

      <header class="nr-chrome nr-mast">
        <div class="nr-mast-line">
          <span>
            Komos · 阅读室 · {{ mastSourceLabel }}
            <template v-if="singleSourceOverride">（本章临时来自 {{ singleSourceOverride.sourceName }}）</template>
          </span>
          <span>
            {{ clockText }} ·
            <span class="nr-sync" :data-sync="syncState">
              {{ syncState === 'synced' ? '进度已同步' : syncState === 'syncing' ? '正在同步…' : '同步重试中' }}
            </span>
          </span>
        </div>
        <div class="nr-mast-title">
          <button type="button" class="nr-back" title="回到书页" aria-label="回到书页" @click="closeReader">←</button>
          <h1>{{ book?.title || '小说阅读' }}</h1>
          <small>{{ displayTitle }}</small>
          <span class="nr-tl">
            <button type="button" :aria-pressed="drawerOpen && drawerTab === 'toc'" aria-label="目录" @click="openDrawer('toc')">
              ☰<span class="nr-tl-txt"> 目录</span>
            </button>
            <button type="button" :aria-pressed="drawerOpen && drawerTab === 'swap'" aria-label="换源" @click="openDrawer('swap')">
              ⇄<span class="nr-tl-txt"> 换源</span>
            </button>
            <button type="button" :aria-pressed="drawerOpen && drawerTab === 'clean'" aria-label="净化" @click="openDrawer('clean')">
              ✂<span class="nr-tl-txt"> 净化</span>
            </button>
            <button type="button" :aria-pressed="drawerOpen && drawerTab === 'type'" aria-label="排版" @click="openDrawer('type')">
              Aa<span class="nr-tl-txt"> 排版</span>
            </button>
            <button type="button" aria-label="快捷键" @click="helpOpen = true">?</button>
          </span>
        </div>
      </header>

      <section
        ref="stageRef"
        class="nr-stage"
        @click="onStageClick"
        @touchstart.passive="onTouchStart"
        @touchend="onTouchEnd"
        @pointerdown="onPointerDown"
        @pointerup="onPointerUp"
      >
        <p v-if="chapterLoading" class="nr-loading-bar" role="status">正在加载章节…</p>

        <div
          v-if="!isScrollMode"
          class="nr-viewport paginated"
          :style="{ padding: `18px ${effectiveSideMargin}px` }"
        >
          <div
            ref="clipRef"
            class="nr-columns-clip nr-article"
            :style="{
              fontFamily: fontStack,
              fontSize: settings.fontSize + 'px',
              lineHeight: String(settings.lineHeight),
            }"
          >
            <article
              ref="columnsRef"
              class="nr-columns"
              :style="{
                width: clipWidth + 'px',
                columnCount: effectiveColumnCount,
                columnGap: colGap + 'px',
                transform: `translateX(-${currentPage * (clipWidth + colGap)}px)`,
              }"
            >
              <h2 class="nr-chapter-head">
                <small>{{ rulerMetrics.currentPos + 1 }} / {{ Math.max(1, rulerMetrics.total) }}</small>
                {{ displayTitle }}
              </h2>
              <p
                v-for="(p, idx) in paragraphs"
                :key="idx"
                class="nr-p"
                :data-start="p.startOffset"
                :data-end="p.endOffset"
              >{{ p.text }}</p>
            </article>
          </div>
        </div>

        <div
          v-else
          ref="scrollRef"
          class="nr-viewport scroll"
          @scroll="onScrollViewport"
        >
          <article
            class="nr-scroll-inner nr-article"
            :style="{
              maxWidth: '760px',
              paddingLeft: effectiveSideMargin + 'px',
              paddingRight: effectiveSideMargin + 'px',
              fontFamily: fontStack,
              fontSize: settings.fontSize + 'px',
              lineHeight: String(settings.lineHeight),
            }"
          >
            <h2 class="nr-chapter-head">
              <small>{{ rulerMetrics.currentPos + 1 }} / {{ Math.max(1, rulerMetrics.total) }}</small>
              {{ displayTitle }}
            </h2>
            <p
              v-for="(p, idx) in paragraphs"
              :key="idx"
              class="nr-p"
              :data-start="p.startOffset"
              :data-end="p.endOffset"
            >{{ p.text }}</p>

            <footer class="nr-scroll-foot">
              <button
                type="button"
                class="novel-btn ghost"
                :disabled="chapter.prevChapterIndex === null || chapterLoading"
                @click.stop="goChapter(chapter.prevChapterIndex, 'start')"
              >
                上一章
              </button>
              <button
                type="button"
                class="novel-btn primary"
                style="margin-left: auto"
                :disabled="chapter.nextChapterIndex === null || chapterLoading"
                @click.stop="goChapter(chapter.nextChapterIndex, 'start')"
              >
                下一章
              </button>
            </footer>
          </article>
        </div>
      </section>

      <footer class="nr-chrome nr-ruler">
        <div class="nr-ruler-track">
          <div class="nr-ruler-ticks" />
          <div class="nr-ruler-cached" :style="{ width: rulerMetrics.cachedBarPercent + '%' }" />
          <div class="nr-ruler-cursor" :style="{ left: rulerMetrics.cursorPercent + '%' }">
            <b>{{ displayTitle }}</b>
          </div>
          <input
            type="range"
            min="0"
            :max="Math.max(0, rulerMetrics.total - 1)"
            :value="rulerMetrics.currentPos"
            aria-label="章节进度"
            @change="jumpToRulerPos(Number(($event.target as HTMLInputElement).value))"
          >
        </div>
        <div class="nr-ruler-foot">
          <span class="nr-ruler-nav">
            <button type="button" aria-label="上一页" @click="stepPage(-1)">←</button>
            <span>
              {{ rulerMetrics.currentPos + 1 }} / {{ Math.max(1, rulerMetrics.total) }} 章 · {{ rulerMetrics.bookPercent }}%
            </span>
            <button type="button" aria-label="下一页" @click="stepPage(1)">→</button>
          </span>
          <span>本章约 {{ readingMinutes }} 分钟</span>
          <span v-if="book?.kind === 'network'" class="g">
            ● {{ rulerMetrics.cachedAheadCount > 0 ? `后 ${rulerMetrics.cachedAheadCount} 章已缓存` : `已缓存 ${rulerMetrics.cachedCount} 章` }}
          </span>
        </div>
      </footer>

      <NovelReaderDrawer
        :open="drawerOpen"
        :tab="drawerTab"
        :book="book"
        :toc-items="tocItems"
        :current-chapter-index="chapter.chapterIndex"
        :candidates="orderedCandidates"
        :toc-checks="swapCheck.checks.value"
        :checking-urls="swapCheck.checkingUrls.value"
        :click-checking-url="swapCheck.clickCheckingUrl.value"
        :pending-confirm="swapCheck.pendingConfirm.value"
        :loading-candidates="loadingCandidates"
        :swapping-source-url="swappingSourceUrl"
        :single-source-override="singleSourceOverride"
        :loading-from-source="loadingFromSource"
        :loading-from-source-url="loadingFromSourceUrl"
        :purify-rules="applicablePurifyRules"
        :purify-removed-count="chapter.purifyRemovedCount"
        :purify-loading="purifyLoading"
        :purify-error="purifyError"
        :is-admin="isAdmin"
        :settings="settings"
        :font-families="fontFamilies"
        :caching-ahead="cachingAhead"
        :cache-status="cacheStatus"
        @close="drawerOpen = false"
        @tab="drawerTab = $event"
        @jump-chapter="goChapter($event, 'start'); drawerOpen = false"
        @cache-ahead="handleCacheAhead"
        @swap-source="handleSwapSource"
        @confirm-swap="handleConfirmSwapSource"
        @cancel-confirm="swapCheck.cancelConfirm()"
        @fetch-from-source="handleFetchFromSource"
        @clear-single-source="handleClearSingleSource"
        @refresh-candidates="loadSwapCandidates"
        @toggle-purify-rule="handleTogglePurifyRule"
        @create-purify-rule="handleCreatePurifyRule"
        @delete-purify-rule="handleDeletePurifyRule"
        @update-setting="handleUpdateSetting"
        @swap-list-focus="swapStream.setListFocused($event)"
      />

      <ReaderHelpDialog v-if="helpOpen" :items="helpItems" @close="helpOpen = false" />
      <p v-if="message" class="nr-toast" role="status">{{ message }}</p>
    </template>
  </main>
</template>
