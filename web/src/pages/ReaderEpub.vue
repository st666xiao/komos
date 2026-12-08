<script setup lang="ts">
import { DecorationStyleType, EpubNavigator, EpubPreferences, type Decoration, type EpubNavigatorListeners } from '@readium/navigator'
import { HttpFetcher, Link, Locator, Manifest, Publication } from '@readium/shared'

type BasicTextSelection = Parameters<EpubNavigatorListeners['textSelected']>[0]
type FrameClickEvent = Parameters<EpubNavigatorListeners['tap']>[0]
import { computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { bookThumbnail, getBook, listSeriesBooks, type Book } from '../api/books'
import { ApiError, describeApiError } from '../api/client'
import { fetchEpubResourceText, getEpubManifest, getEpubPositions, getFontFamilies, fontCssUrl } from '../api/epub'
import { createEpubAnnotation, deleteEpubAnnotation, readEpubAnnotations, readPreferences, updateEpubAnnotation, updateEpubPreferences } from '../api/personal'
import { beginSession, getProgression, putProgression, trackSession } from '../api/reader'
import { getReadlist, readlistBooks, type ReadList } from '../api/readlists'
import { getSeries } from '../api/series'
import { canStream } from '../api/users'
import EpubDrawer, { type DrawerTab } from '../components/reader/EpubDrawer.vue'
import EpubSelectionBar from '../components/reader/EpubSelectionBar.vue'
import ReaderHelpDialog from '../components/reader/ReaderHelpDialog.vue'
import { t } from '../i18n'
import { isAtEpubEnd } from '../lib/g7a'
import {
  buildTocTitleMap,
  atBookEnd,
  chapterPageNumbers,
  clampProgressionForBackend,
  effectiveFlow,
  epubDefaults,
  epubFontMax,
  epubFontMin,
  epubReadingRtl,
  epubSettings,
  isCjkLanguage,
  locatorToPosition,
  normalizeManifestForReadium,
  positionToLocator,
  removeAnnotation,
  resolveVertical,
  sampleRulerMarkers,
  searchChapterText,
  tocMarkers,
  updateAnnotationNote,
  upsertAnnotation,
  verticalScrollStep,
  type EpubAnnotation,
  type EpubLocator,
  type EpubPosition,
  type EpubReaderSettings,
  type EpubSearchHit,
  type HighlightColor,
  type RawWebPubManifest,
} from '../lib/epub'
import { hasVerticalEpubLayout } from '../lib/epub-writing'
import { useReaderNavigation } from '../lib/reader-navigation'
import { createProgressSync } from '../lib/reader-progress'
import { currentUser } from '../router'
import '../styles/epub-reader.css'
import '../styles/reader.css'
import { theme as siteTheme } from '../styles/theme'

const route = useRoute()
const router = useRouter()
const { closeReader, source } = useReaderNavigation()
const id = String(route.params.id)
const listId = typeof route.query.context === 'string' ? /^readlist:(.+)$/.exec(route.query.context)?.[1] : undefined
const incognito = route.query.incognito === 'true'

const readerEl = ref<HTMLElement>()
const containerEl = ref<HTMLElement>()
const book = shallowRef<Book>()
const seriesTitle = ref('')
const seriesBooks = shallowRef<Book[]>([])
const readlistMeta = shallowRef<ReadList>()
const readlistMemberBooks = shallowRef<Book[]>([])
const endCardDismissed = ref(false)
const seriesIndex = computed(() => seriesBooks.value.findIndex(item => item.id === id))
const seriesPrev = computed(() => (seriesIndex.value > 0 ? seriesBooks.value[seriesIndex.value - 1] : undefined))
const seriesNext = computed(() =>
  seriesIndex.value >= 0 && seriesIndex.value + 1 < seriesBooks.value.length
    ? seriesBooks.value[seriesIndex.value + 1]
    : undefined,
)
const readlistIndex = computed(() => readlistMemberBooks.value.findIndex(item => item.id === id))
const readlistPrev = computed(() => (readlistIndex.value > 0 ? readlistMemberBooks.value[readlistIndex.value - 1] : undefined))
const readlistNext = computed(() =>
  readlistIndex.value >= 0 && readlistIndex.value + 1 < readlistMemberBooks.value.length
    ? readlistMemberBooks.value[readlistIndex.value + 1]
    : undefined,
)
const rawManifest = shallowRef<RawWebPubManifest>()
const positions = shallowRef<EpubPosition[]>([])
const fontFamilies = ref<string[]>([])
const settings = ref<EpubReaderSettings>({ ...epubDefaults })
const annotations = ref<EpubAnnotation[]>([])
// What the server is known to hold, and how many writes of an entry are still under way.
const savedAnnotations = new Map<string, EpubAnnotation>()
const pendingAnnotations = new Map<string, number>()

const loaded = ref(false)
const ready = ref(false)
const failure = ref('')
const shown = ref(true)
const drawerOpen = ref(false)
const drawerTab = ref<DrawerTab>('toc')
const helpOpen = ref(false)
const fullscreen = ref(false)
const message = ref('')
const messageAtTop = ref(false)
const syncState = ref<'synced' | 'syncing' | 'pending'>('synced')
const userId = currentUser.value?.id
const progress = !incognito && userId ? createProgressSync({
  userId, bookId: id, canWrite: () => currentUser.value?.id === userId,
  send: ({ locator, modified }) => {
    samplePosition()
    return putProgression(id, locator, modified)
  },
  isConflict: error => error instanceof ApiError && error.status === 409,
  onState: (state, error) => {
    syncState.value = state
    if (error && navigator.onLine && !(error instanceof ApiError && error.status === 0)) notify(t('readerProgressError'))
  },
}) : undefined
const clockText = ref(new Date().toTimeString().slice(0, 5))

const pastLocations = shallowRef<Locator[]>([])
const futureLocations = shallowRef<Locator[]>([])
const historyPending = ref(false)

const currentHref = ref('')
const currentProgression = ref(0)
const currentTotalProgression = ref(0)
const currentPosition = ref(1)
const currentChapterTitle = ref('')
const chapterPages = ref<{ page: number; total: number }>()
const declaredVertical = ref(false)
const cjkBook = ref(false)

const selectionBox = ref<{
  selection: BasicTextSelection
  locator: EpubLocator
  left: number
  top: number
}>()

const searchQuery = ref('')
const searching = ref(false)
const searchDone = ref(false)
const searchProgress = ref({ done: 0, total: 0 })
const searchResults = ref<EpubSearchHit[]>([])

let navigatorInstance: EpubNavigator | undefined
let goWithoutHistory: EpubNavigator['go'] | undefined
let loadAbort = new AbortController()
let searchAbort: AbortController | undefined
let noticeTimer: ReturnType<typeof setTimeout> | undefined
let chapterMeasureFrame = 0
let clockTimer: ReturnType<typeof setInterval> | undefined
let saveTimer: ReturnType<typeof setTimeout> | undefined
let sessionPromise: Promise<{ id: string } | undefined> | undefined
let sessionQueue: Promise<unknown> = Promise.resolve()
let lastLocatorKey = ''
let buildingNavigator = false
let unmounted = false
const previousTitle = document.title

const verticalActive = computed(() => resolveVertical(settings.value.vertical, cjkBook.value, declaredVertical.value))
const rtlReading = computed(() => epubReadingRtl(rawManifest.value?.metadata ?? {}, verticalActive.value))
const narrowReader = window.matchMedia('(max-width: 620px)')
const activeTheme = computed<'ink' | 'paper' | 'sepia'>(() => {
  if (settings.value.theme === 'auto') return siteTheme.value === 'paper' ? 'paper' : 'ink'
  return settings.value.theme
})
const colors = computed(() => themeColors(activeTheme.value))
const totalPositions = computed(() => Math.max(1, positions.value.length))
const percent = computed(() => {
  if (totalPositions.value > 1 && currentPosition.value >= totalPositions.value) return 100
  if (totalPositions.value > 1) {
    return Math.max(0, Math.min(100, Math.round((currentTotalProgression.value || (currentPosition.value - 1) / (totalPositions.value - 1)) * 100)))
  }
  return Math.round(currentProgression.value * 100)
})
const isAtEnd = computed(() => ready.value && isAtEpubEnd(currentPosition.value, totalPositions.value, percent.value))
const activeNextBook = computed(() => listId ? readlistNext.value : seriesNext.value)
const readlistInfo = computed(() => {
  if (!readlistMeta.value) return undefined
  const total = readlistMemberBooks.value.length || readlistMeta.value.bookIds.length
  const index = readlistIndex.value >= 0 ? readlistIndex.value : readlistMeta.value.bookIds.indexOf(id)
  return {
    id: readlistMeta.value.id,
    name: readlistMeta.value.name,
    total,
    index,
  }
})
const endContextBadge = computed(() => {
  if (readlistInfo.value) {
    return t('epubEndByReadlist', {
      current: Math.max(1, readlistInfo.value.index + 1),
      total: Math.max(1, readlistInfo.value.total),
    })
  }
  return t('epubEndBySeries', {
    current: Math.max(1, seriesIndex.value + 1),
    total: Math.max(1, seriesBooks.value.length || 1),
  })
})
const showEndCard = computed(() => isAtEnd.value && !endCardDismissed.value && !drawerOpen.value)
watch(isAtEnd, (atEnd, wasAtEnd) => {
  if (wasAtEnd && !atEnd) endCardDismissed.value = false
})
const chapterPercent = computed(() => Math.round(currentProgression.value * 100))
const title = computed(() => book.value?.metadata.title || book.value?.name || '')
const normalizedManifest = computed(() => rawManifest.value ? normalizeManifestForReadium(rawManifest.value, id, location.origin) : undefined)
const normalizedToc = computed(() => normalizedManifest.value?.toc ?? [])
const tocTitleMap = computed(() => buildTocTitleMap(normalizedToc.value))
const chapters = computed(() => tocMarkers(normalizedToc.value, positions.value))
const rulerChapters = computed(() => sampleRulerMarkers(chapters.value))
const deserializedPositions = computed(() =>
  positions.value
    .map(item => Locator.deserialize(item))
    .filter((item): item is Locator => !!item),
)
const rulerPercent = computed(() => totalPositions.value <= 1 ? 0 : ((currentPosition.value - 1) / (totalPositions.value - 1)) * 100)
const currentBookmarked = computed(() =>
  annotations.value.some(item =>
    item.kind === 'bookmark'
    && item.locator.href.split('#')[0] === currentHref.value.split('#')[0]
    && (item.locator.locations.position ?? 1) === currentPosition.value,
  ),
)

const helpItems = [
  t('epubHelpNav'),
  t('epubHelpDrawers'),
  t('epubHelpChrome'),
  t('epubHelpFontLarger'),
  t('epubHelpFontSmaller'),
]

function notify(text: string, atTop = false) {
  message.value = text
  messageAtTop.value = atTop
  clearTimeout(noticeTimer)
  noticeTimer = setTimeout(() => { message.value = '' }, 2100)
}

function themeColors(mode: 'ink' | 'paper' | 'sepia') {
  if (mode === 'paper') return { backgroundColor: '#f2ecdd', textColor: '#1c1c1c' }
  if (mode === 'sepia') return { backgroundColor: '#e8dbbc', textColor: '#3b2f1e' }
  return { backgroundColor: '#1b1713', textColor: '#e6ddc8' }
}

function resolveFontStack(family: string, respectPublisher: boolean): string | null {
  if (family === 'publisher') {
    return respectPublisher ? null : '"Songti SC", "Noto Serif SC", "Source Han Serif SC", Georgia, serif'
  }
  if (family === 'serif') return '"Songti SC", "Noto Serif SC", "Source Han Serif SC", Georgia, serif'
  if (family === 'sans') return '-apple-system, "PingFang SC", "Hiragino Sans GB", sans-serif'
  return family
}

function buildReadiumPreferences(): EpubPreferences {
  const flow = effectiveFlow(settings.value.flow, settings.value.columns, verticalActive.value)
  const gutter = Math.min(settings.value.margin, Math.max(16, Math.floor(window.innerWidth * 0.14)))
  const fontScale = Math.round((settings.value.fontSize / 16) * 20) / 20
  const horizontalCjk = cjkBook.value && !verticalActive.value
  return new EpubPreferences({
    backgroundColor: colors.value.backgroundColor,
    textColor: colors.value.textColor,
    fontFamily: resolveFontStack(settings.value.fontFamily, settings.value.respectPublisherStyles),
    fontSize: fontScale,
    lineHeight: settings.value.lineHeight,
    pageGutter: gutter,
    scrollPaddingLeft: gutter,
    scrollPaddingRight: gutter,
    scrollPaddingTop: verticalActive.value ? 12 : null,
    scrollPaddingBottom: verticalActive.value ? 12 : null,
    scroll: flow.scroll,
    // Readium falls back to one column when the available width cannot fit two.
    columnCount: flow.scroll ? null : (flow.columnCount ?? 2),
    ...(horizontalCjk && { minimalLineLength: 24, optimalLineLength: 32, maximalLineLength: 34 }),
    textAlign: settings.value.respectPublisherStyles ? null : ('justify' as never),
  })
}

function findChapterTitle(href: string): string {
  const hash = href.indexOf('#')
  const clean = hash >= 0 ? href.slice(0, hash) : href
  return tocTitleMap.value.get(clean) ?? ''
}

function syncFromLocator(locator: Locator) {
  const href = locator.href
  const atEnd = atBookEnd(positions.value, href, locator.locations.progression, navigatorInstance?.viewport.progressions.get(href))
  // 看到全书末尾即按章末记，夹到最后一个 position，后端才会记为读完
  const raw = atEnd ? 1 : locator.locations.progression
  const prog = clampProgressionForBackend(positions.value, href, raw ?? 0)
  const pos = locatorToPosition(positions.value, href, prog)
  const posEntry = positionToLocator(positions.value, pos)
  currentHref.value = href
  currentProgression.value = raw ?? prog
  currentTotalProgression.value = (atEnd ? undefined : locator.locations.totalProgression) ?? posEntry?.locations.totalProgression ?? (totalPositions.value <= 1 ? prog : (pos - 1) / (totalPositions.value - 1))
  currentPosition.value = pos
  currentChapterTitle.value = findChapterTitle(href) || locator.title || ''
}

function buildBackendLocator(): EpubLocator {
  const href = currentHref.value || positions.value[0]?.href || ''
  const progression = clampProgressionForBackend(positions.value, href, currentProgression.value)
  const pos = locatorToPosition(positions.value, href, progression)
  const entry = positionToLocator(positions.value, pos)
  return {
    href,
    type: entry?.type || 'application/xhtml+xml',
    ...(currentChapterTitle.value ? { title: currentChapterTitle.value } : {}),
    locations: {
      position: pos,
      progression,
      totalProgression: entry?.locations.totalProgression ?? currentTotalProgression.value,
    },
  }
}

function sessionPageFromProgress(): number {
  const total = Math.max(1, book.value?.media.pagesCount ?? 1)
  return Math.max(1, Math.min(total, Math.round(currentTotalProgression.value * total)))
}

function startSession() {
  if (incognito || sessionPromise || !book.value?.media.pagesCount) return
  sessionPromise = beginSession(id, sessionPageFromProgress()).catch(() => {
    notify(t('readerSessionError'))
    return undefined
  })
}

function restoreSession(event: PageTransitionEvent) {
  if (event.persisted && ready.value) startSession()
}

function endSession() {
  const closing = sessionPromise
  const last = sessionPageFromProgress()
  sessionPromise = undefined
  if (closing) void closing.then(value => value && trackSession(id, value.id, last, true)).catch(() => {})
}

function samplePosition() {
  const activeSession = sessionPromise
  const number = sessionPageFromProgress()
  if (activeSession) {
    sessionQueue = sessionQueue.then(async () => {
      const value = await activeSession
      if (value) await trackSession(id, value.id, number)
    }).catch(() => {})
  }
}

function progressionKey(locator: EpubLocator) {
  return `${locator.href}:${locator.locations.position}:${(locator.locations.progression ?? 0).toFixed(4)}`
}

function scheduleProgressSave() {
  if (!progress || !ready.value || !currentHref.value) return
  const locator = buildBackendLocator()
  const key = progressionKey(locator)
  if (key === lastLocatorKey) return
  lastLocatorKey = key
  progress.stage(locator)
  clearTimeout(saveTimer)
  if (!navigator.onLine) {
    syncState.value = 'pending'
    return
  }
  syncState.value = 'syncing'
  saveTimer = setTimeout(() => {
    if (navigator.onLine) void progress.enqueue()
  }, 240)
}

function flushProgress() {
  clearTimeout(saveTimer)
  return progress?.flush()
}

function pageHidden() {
  void flushProgress()
  endSession()
}

function visibilityChanged() {
  if (document.hidden) void flushProgress()
}

function applyHighlightDecorations() {
  if (!navigatorInstance) return
  const tints: Record<HighlightColor, string> = {
    red: 'rgba(224, 69, 54, 0.35)',
    gold: 'rgba(201, 168, 106, 0.38)',
    green: 'rgba(111, 174, 131, 0.35)',
    blue: 'rgba(92, 148, 214, 0.35)',
  }
  const decorations: Decoration[] = []
  for (const item of annotations.value) {
    if (item.kind !== 'highlight' || !item.quote) continue
    const locator = Locator.deserialize({
      href: item.locator.href,
      type: item.locator.type || 'application/xhtml+xml',
      locations: item.locator.locations,
      text: {
        highlight: item.quote,
        before: item.locator.text?.before,
        after: item.locator.text?.after,
      },
    })
    if (!locator) continue
    decorations.push({
      id: item.id,
      locator,
      style: {
        type: DecorationStyleType.Highlight,
        tint: tints[item.color],
      },
    })
  }
  navigatorInstance.applyDecorations(decorations, 'highlights')
}

function activeFrameWindow(): Window | undefined {
  const frames = navigatorInstance?._cframes ?? []
  for (const frame of frames) {
    if (frame && !('isDestroyed' in frame && frame.isDestroyed) && frame.iframe?.contentWindow) {
      return frame.iframe.contentWindow
    }
  }
  const iframe = containerEl.value?.querySelector<HTMLIFrameElement>('iframe:not([aria-hidden="true"])')
  return iframe?.contentWindow ?? undefined
}

function measureChapterPages() {
  if (settings.value.footerDisplay !== 'chapter' || chapterMeasureFrame || unmounted) return
  chapterMeasureFrame = requestAnimationFrame(() => {
    chapterMeasureFrame = 0
    const element = activeFrameWindow()?.document.scrollingElement
    if (!element) return
    const horizontal = verticalActive.value || settings.value.flow === 'paginated'
    const viewport = horizontal ? element.clientWidth : element.clientHeight
    if (viewport <= 0) return
    chapterPages.value = chapterPageNumbers(
      horizontal ? element.scrollLeft : element.scrollTop,
      horizontal ? element.scrollWidth : element.scrollHeight,
      viewport,
    )
  })
}

function stepFromSide(side: 'left' | 'right') {
  stepScreen((side === 'left') === rtlReading.value ? 1 : -1)
}

function stepScreen(delta: 1 | -1) {
  if (!navigatorInstance || !ready.value || buildingNavigator) return
  selectionBox.value = undefined
  if (verticalActive.value) {
    const wnd = activeFrameWindow()
    const se = wnd?.document.scrollingElement
    if (se && se.scrollWidth > se.clientWidth + 4) {
      const result = verticalScrollStep(
        { scrollLeft: se.scrollLeft, scrollWidth: se.scrollWidth, clientWidth: se.clientWidth, verticalLR: false },
        delta,
      )
      if (result.action === 'scroll') {
        se.scrollLeft = result.targetLeft
        return
      }
    }
    if (delta > 0) navigatorInstance.goForward(false, () => {})
    else navigatorInstance.goBackward(false, () => {})
    return
  }

  if (settings.value.flow === 'scroll') {
    const wnd = activeFrameWindow()
    const se = wnd?.document.scrollingElement
    if (se && se.scrollHeight > se.clientHeight + 4) {
      const step = Math.max(120, Math.round(se.clientHeight * 0.9))
      if (delta > 0 && se.scrollTop + se.clientHeight < se.scrollHeight - 4) {
        se.scrollTop = Math.min(se.scrollHeight - se.clientHeight, se.scrollTop + step)
        return
      }
      if (delta < 0 && se.scrollTop > 4) {
        se.scrollTop = Math.max(0, se.scrollTop - step)
        return
      }
    }
  }

  if (delta > 0) navigatorInstance.goForward(false, () => {})
  else navigatorInstance.goBackward(false, () => {})
}

function handleTapOrClick(event: FrameClickEvent): boolean {
  if (event.interactiveElement) {
    const parsed = new DOMParser().parseFromString(event.interactiveElement, 'text/html').body.firstElementChild
    if (parsed?.tagName === 'A' && parsed.hasAttribute('href')) return false
  }
  const wnd = activeFrameWindow()
  if (wnd?.getSelection()?.toString()) return false
  if (selectionBox.value) {
    selectionBox.value = undefined
    return true
  }
  const iframe = wnd?.frameElement as HTMLIFrameElement | null | undefined
  const rect = iframe?.getBoundingClientRect()
  const dpr = wnd?.devicePixelRatio || window.devicePixelRatio || 1
  const frameX = event.x / dpr
  const fraction = rect && rect.width > 0
    ? frameX / rect.width
    : frameX / Math.max(1, window.innerWidth)
  if (fraction >= 0.28 && fraction <= 0.72) {
    shown.value = !shown.value
    if (!shown.value) drawerOpen.value = false
    return true
  }
  if (narrowReader.matches || settings.value.pageTurn !== 'buttons') stepFromSide(fraction < 0.28 ? 'left' : 'right')
  return true
}

function handleTextSelection(selection: BasicTextSelection) {
  const quote = selection.text.trim()
  if (!quote || !readerEl.value) {
    selectionBox.value = undefined
    return
  }
  const wnd = activeFrameWindow()
  const iframe = wnd?.frameElement as HTMLIFrameElement | null | undefined
  const iframeRect = iframe?.getBoundingClientRect()
  const readerRect = readerEl.value.getBoundingClientRect()
  let before = ''
  let after = ''
  const domSel = wnd?.getSelection()
  if (domSel && domSel.rangeCount > 0) {
    const range = domSel.getRangeAt(0)
    const fullText = range.startContainer.textContent ?? ''
    before = fullText.slice(Math.max(0, range.startOffset - 24), range.startOffset)
    after = fullText.slice(range.endOffset, range.endOffset + 24)
  }
  const href = selection.locator?.href || currentHref.value
  const backendLoc = buildBackendLocator()
  const locator: EpubLocator = {
    href,
    type: selection.locator?.type || backendLoc.type,
    ...(currentChapterTitle.value ? { title: currentChapterTitle.value } : {}),
    locations: backendLoc.locations,
    text: {
      highlight: quote,
      ...(before ? { before } : {}),
      ...(after ? { after } : {}),
    },
  }
  const rawLeft = (iframeRect ? iframeRect.left - readerRect.left : 0) + selection.x
  const rawTop = (iframeRect ? iframeRect.top - readerRect.top : 0) + selection.y - 46
  selectionBox.value = {
    selection,
    locator,
    left: Math.max(12, Math.min(readerRect.width - 270, rawLeft)),
    top: Math.max(56, Math.min(readerRect.height - 90, rawTop)),
  }
}

function openDrawer(tab: DrawerTab) {
  if (drawerOpen.value && drawerTab.value === tab) {
    drawerOpen.value = false
    return
  }
  drawerTab.value = tab
  drawerOpen.value = true
  shown.value = true
}

function onKeyboard(event: KeyboardEvent) {
  if (!ready.value || event.defaultPrevented || event.isComposing || event.altKey || event.ctrlKey || event.metaKey) return
  const target = event.target as Element | null
  if (target?.closest('input, textarea, select, [contenteditable]')) return

  const key = event.key.toLowerCase()
  if (key === 'escape') {
    if (helpOpen.value) helpOpen.value = false
    else if (selectionBox.value) selectionBox.value = undefined
    else if (drawerOpen.value) drawerOpen.value = false
    else if (!fullscreen.value) shown.value = !shown.value
    return
  }
  if (key === 'f') { event.preventDefault(); void toggleFullscreen(); return }
  if (key === 'm') { event.preventDefault(); shown.value = !shown.value; if (!shown.value) drawerOpen.value = false; return }
  if (key === 't') { event.preventDefault(); openDrawer('toc'); return }
  if (key === 'v') { event.preventDefault(); openDrawer('vols'); return }
  if (key === 'b') { event.preventDefault(); openDrawer('bm'); return }
  if (key === 's') { event.preventDefault(); openDrawer('type'); return }
  if (event.key === '/') { event.preventDefault(); openDrawer('sr'); return }
  if (key === 'h') { event.preventDefault(); helpOpen.value = !helpOpen.value; return }
  if (drawerOpen.value || helpOpen.value) return

  if (key === '+' || key === '-' || key === '−') {
    event.preventDefault()
    const previous = settings.value.fontSize
    const fontSize = Math.max(epubFontMin, Math.min(epubFontMax, previous + (key === '+' ? 1 : -1)))
    if (fontSize !== previous) persistSettings({ fontSize })
    notify(t('epubFontSizeChanged', { previous, size: fontSize }), true)
    return
  }
  if (event.key === 'Home') { event.preventDefault(); jumpToPosition(1); return }
  if (event.key === 'End') { event.preventDefault(); jumpToPosition(totalPositions.value); return }

  let delta: 1 | -1 | 0 = 0
  if (event.key === ' ' || event.key === 'PageDown') delta = event.shiftKey ? -1 : 1
  else if (event.key === 'PageUp') delta = -1
  else if (event.key === 'ArrowLeft') delta = rtlReading.value ? 1 : -1
  else if (event.key === 'ArrowRight') delta = rtlReading.value ? -1 : 1
  else if (event.key === 'ArrowDown') delta = 1
  else if (event.key === 'ArrowUp') delta = -1

  if (delta !== 0) {
    event.preventDefault()
    event.stopPropagation()
    stepScreen(delta)
  }
}

async function mountNavigator(initialLocator?: Locator) {
  if (!containerEl.value || !rawManifest.value) return
  buildingNavigator = true
  try {
    if (navigatorInstance) {
      await navigatorInstance.destroy()
      navigatorInstance = undefined
    }
    containerEl.value.innerHTML = ''
    const readingProgression = rtlReading.value ? 'rtl' : 'ltr'
    const horizontalRtl = rtlReading.value && !verticalActive.value
    const horizontalCjkRtl = cjkBook.value && horizontalRtl
    const forceHorizontal = declaredVertical.value && !verticalActive.value
    const baseNormalized = normalizedManifest.value ?? normalizeManifestForReadium(rawManifest.value, id, location.origin)
    const normalized = {
      ...baseNormalized,
      metadata: {
        ...baseNormalized.metadata,
        readingProgression,
        // Readium 的 CJK + RTL 预设会强制启用竖排滚动。正文保留原始语言。
        ...(horizontalCjkRtl ? { language: undefined } : {}),
      },
    }
    const manifest = Manifest.deserialize(normalized)
    if (!manifest) throw new Error('Invalid EPUB manifest')
    const fetcher = new HttpFetcher((input, init) => fetch(input, { ...init, credentials: 'same-origin' }), manifest.baseURL)
    const baseGet = fetcher.get.bind(fetcher)
    fetcher.get = (link: Link) => {
      const resource = baseGet(link)
      const baseReadAsXML = resource.readAsXML.bind(resource)
      resource.readAsXML = async () => {
        const doc = await baseReadAsXML()
        if (!doc?.documentElement) return doc
        const root = doc.documentElement
        if (!doc.head) {
          root.insertBefore(doc.createElementNS(root.namespaceURI, 'head'), root.firstChild)
        }
        if (horizontalRtl && doc.body) {
          const language = baseNormalized.metadata.language
          const primary = Array.isArray(language) ? language[0] : language
          const languageTag = root.getAttribute('xml:lang') || primary
          if (languageTag && !root.hasAttribute('lang')) root.setAttribute('lang', languageTag)
          const textDirection = doc.body.getAttribute('dir') || root.getAttribute('dir') || (horizontalCjkRtl ? 'ltr' : 'auto')
          // 分栏滚动从右边起；body 保持 rtl 以免 Chromium 把 ltr 传播到视口，正文子元素保留原文字方向。
          doc.body.removeAttribute('dir')
          root.setAttribute('dir', 'rtl')
          root.style.setProperty('direction', 'rtl', 'important')
          const style = doc.createElementNS(root.namespaceURI, 'style')
          const childRule = textDirection === 'ltr' || textDirection === 'rtl'
            ? ` body > :not([dir]) { direction: ${textDirection}; }`
            : ''
          style.textContent = `html, body { direction: rtl !important; }${childRule}`
          doc.head?.append(style)
        }
        if (forceHorizontal && doc.head) {
          const style = doc.createElementNS(root.namespaceURI, 'style')
          style.textContent = 'html, body, body * { writing-mode: horizontal-tb !important; }'
          doc.head.append(style)
        }
        return doc
      }
      return resource
    }
    const publication = new Publication({ manifest, fetcher })
    const sharedPositions = deserializedPositions.value
    const startLocator = initialLocator ?? sharedPositions[0]
    const injectables = fontFamilies.value.map(family => ({
      as: 'link' as const,
      rel: 'stylesheet',
      url: fontCssUrl(family, location.origin),
    }))
    const nav = new EpubNavigator(
      containerEl.value,
      publication,
      {
        frameLoaded: wnd => {
          wnd.addEventListener('keydown', onKeyboard)
          wnd.addEventListener('scroll', measureChapterPages, { passive: true })
          wnd.addEventListener('resize', measureChapterPages)
          measureChapterPages()
        },
        positionChanged: locator => {
          syncFromLocator(locator)
          measureChapterPages()
          if (ready.value) scheduleProgressSave()
        },
        viewportChanged: measureChapterPages,
        timelineItemChanged: () => {},
        tap: handleTapOrClick,
        click: handleTapOrClick,
        zoom: () => {},
        miscPointer: () => {},
        scroll: () => {
          selectionBox.value = undefined
        },
        customEvent: () => {},
        handleLocator: () => false,
        textSelected: handleTextSelection,
        contentProtection: () => {},
        contextMenu: () => {},
        peripheral: () => {},
      },
      sharedPositions,
      startLocator,
      {
        defaults: { constraint: 16 },
        preferences: buildReadiumPreferences(),
        injectables: injectables.length
          ? {
              rules: [{ resources: [/.*/], append: injectables }],
              allowedDomains: [location.origin],
            }
          : undefined,
        upgradeInsecureRequests: location.protocol === 'https:' ? 'always' : 'never',
      },
    )
    navigatorInstance = nav
    const go = nav.go.bind(nav)
    goWithoutHistory = go
    // Readium also calls go() for links inside the iframe. Screen turns use goForward/goBackward.
    nav.go = (target, animated, done) => {
      const origin = ready.value && !buildingNavigator ? nav.currentLocator : undefined
      const hash = target.href.indexOf('#')
      if (hash >= 0 && target.href.length > hash + 1) {
        const resource = nav.publication.manifest.locatorFromLink(new Link({ href: target.href.slice(0, hash) }))
        if (resource) target = resource.copyWithLocations({ fragments: [target.href.slice(hash + 1)] })
      }
      go(target, animated, ok => {
        if (ok && origin && !unmounted && navigatorInstance === nav) {
          const changed = origin.href !== target.href || !!target.locations.fragments?.length
            || (origin.locations.progression ?? 0) !== (target.locations.progression ?? 0)
          if (changed) {
            pastLocations.value = [...pastLocations.value.slice(-99), origin]
            futureLocations.value = []
          }
        }
        done(ok)
      })
    }
    const internalNav = nav as unknown as { _destroyed?: boolean; attachListener?: () => void }
    const baseAttach = internalNav.attachListener?.bind(nav)
    if (baseAttach) {
      internalNav.attachListener = () => {
        if (unmounted || internalNav._destroyed || !nav._cframes.some(Boolean)) return
        baseAttach()
      }
    }
    const ok = await nav.load()
    if (unmounted || loadAbort.signal.aborted) {
      await nav.destroy()
      if (navigatorInstance === nav) navigatorInstance = undefined
      return
    }
    if (!ok) throw new Error('Navigator failed to load')
    if (nav.currentLocator) syncFromLocator(nav.currentLocator)
    applyHighlightDecorations()
  } finally {
    buildingNavigator = false
  }
}

async function load() {
  failure.value = ''
  loaded.value = false
  ready.value = false
  loadAbort.abort()
  loadAbort = new AbortController()
  const { signal } = loadAbort

  try {
    const detail = await getBook(id, signal)
    book.value = detail
    if (!canStream(currentUser.value)) throw new Error(t('apiForbidden'))
    if (detail.media.mediaType !== 'application/epub+zip') {
      await router.replace({ name: 'reader', params: { id }, query: route.query, state: { readerSource: source ?? null } })
      return
    }
    const [manifestData, posData, families, prefs, savedProgression] = await Promise.all([
      getEpubManifest(id, signal),
      getEpubPositions(id, signal),
      getFontFamilies(signal).catch(() => []),
      readPreferences(signal),
      incognito ? Promise.resolve(undefined) : getProgression(id, signal),
    ])
    void Promise.allSettled([
      getSeries(detail.seriesId, signal).then(s => { if (!signal.aborted) seriesTitle.value = s.metadata.title || s.name || detail.seriesTitle }),
      listSeriesBooks(detail.seriesId, new URLSearchParams({ unpaged: 'true', deleted: 'false', sort: 'metadata.numberSort,asc' }), signal)
        .then(res => { if (!signal.aborted) seriesBooks.value = res.content.filter(item => !item.deleted && item.media.status === 'READY') }),
      ...(listId
        ? [
            getReadlist(listId, signal).then(rl => { if (!signal.aborted) readlistMeta.value = rl }),
            readlistBooks(listId, signal).then(res => {
              if (!signal.aborted) readlistMemberBooks.value = res.content.filter(item => !item.deleted && item.media.status === 'READY')
            }),
          ]
        : []),
    ])
    if (signal.aborted) return
    if (detail.media.epubDivinaCompatible || manifestData.metadata.rendition?.layout === 'fixed') {
      await router.replace({ name: 'reader', params: { id }, query: route.query, state: { readerSource: source ?? null } })
      return
    }
    rawManifest.value = manifestData
    positions.value = posData
    fontFamilies.value = families
    settings.value = epubSettings(prefs.epubReader)
    annotations.value = await readEpubAnnotations(id, signal).catch(() => [])
    savedAnnotations.clear()
    for (const item of annotations.value) savedAnnotations.set(item.id, item)
    cjkBook.value = isCjkLanguage(manifestData.metadata.language)
    declaredVertical.value = cjkBook.value && await hasVerticalEpubLayout(id, manifestData, signal).catch(() => false)
    if (signal.aborted) return
    document.title = title.value

    const pending = progress?.restore(savedProgression ? Date.parse(savedProgression.modified) || 0 : 0,
      item => positions.value.some(position => position.href === item.locator.href))
    let initialRaw: EpubLocator | undefined
    if (pending) {
      initialRaw = pending.locator
      syncState.value = 'pending'
    } else if (savedProgression?.locator?.href) {
      initialRaw = {
        ...savedProgression.locator,
        href: savedProgression.locator.href,
      }
    }

    const initialLocator = initialRaw ? Locator.deserialize(initialRaw) ?? undefined : undefined
    loaded.value = true
    await nextTick()
    await mountNavigator(initialLocator)
    if (currentHref.value) lastLocatorKey = progressionKey(buildBackendLocator())
    ready.value = true
    measureChapterPages()
    startSession()
    if (pending && navigator.onLine) void progress?.enqueue()
  } catch (error) {
    if (!signal.aborted) {
      failure.value = error instanceof Error && error.name !== 'ApiError' ? error.message : describeApiError(error)
    }
  }
}

function persistSettings(patch: Partial<EpubReaderSettings>) {
  settings.value = epubSettings({ ...settings.value, ...patch })
  if (patch.footerDisplay === 'chapter') measureChapterPages()
  if (navigatorInstance && patch.footerDisplay === undefined && patch.pageTurn === undefined) {
    void navigatorInstance.submitPreferences(buildReadiumPreferences())
      .then(measureChapterPages)
      .catch(error => notify(describeApiError(error)))
  }
  const userId = currentUser.value?.id
  if (userId) {
    void updateEpubPreferences(userId, () => currentUser.value?.id, patch).catch(error => notify(describeApiError(error)))
  }
}

async function toggleVertical() {
  if (!cjkBook.value || buildingNavigator) return
  const nextPref = verticalActive.value ? (declaredVertical.value ? 'off' : 'auto') : 'on'
  const currentLoc = navigatorInstance?.currentLocator
  settings.value = epubSettings({ ...settings.value, vertical: nextPref })
  const userId = currentUser.value?.id
  if (userId) {
    void updateEpubPreferences(userId, () => currentUser.value?.id, { vertical: nextPref }).catch(error => notify(describeApiError(error)))
  }
  ready.value = false
  try {
    await mountNavigator(currentLoc)
  } finally {
    ready.value = true
  }
  notify(verticalActive.value ? t('epubVerticalScrollOnly') : t('readerVersionNotice'))
}

function moveHistory(step: -1 | 1) {
  const nav = navigatorInstance
  if (!nav || !goWithoutHistory || !ready.value || buildingNavigator || historyPending.value) return
  const origin = nav.currentLocator
  const from = step < 0 ? pastLocations : futureLocations
  const to = step < 0 ? futureLocations : pastLocations
  const target = from.value.at(-1)
  if (!target) return

  // A zero progression on the current resource needs an explicit start anchor.
  const start = (target.locations.progression ?? 0) === 0 && !target.locations.fragments?.length
  const destination = start ? target.copyWithLocations({
    otherLocations: new Map([...(target.locations.otherLocations ?? []), ['cssSelector', 'body']]),
  }) : target
  historyPending.value = true
  selectionBox.value = undefined
  drawerOpen.value = false
  goWithoutHistory(destination, false, ok => {
    historyPending.value = false
    if (!ok || unmounted || navigatorInstance !== nav) return
    from.value = from.value.slice(0, -1)
    to.value = [...to.value.slice(-99), origin]
  })
}

function jumpToHref(href: string) {
  if (!navigatorInstance) return
  const clean = href.split('#')[0]
  const fragment = href.includes('#') ? href.split('#')[1] : undefined
  const link = new Link({ href: clean })
  const baseLoc = navigatorInstance.publication.manifest.locatorFromLink(link)
  const target = fragment && baseLoc
    ? baseLoc.copyWithLocations({ fragments: [fragment] })
    : baseLoc
  if (target) {
    navigatorInstance.go(target, false, () => {})
  } else {
    navigatorInstance.goLink(new Link({ href }), false, () => {})
  }
  drawerOpen.value = false
}

async function jumpToBook(target: Book) {
  const pending = flushProgress()
  if (pending && navigator.onLine) await Promise.race([pending, new Promise(resolve => setTimeout(resolve, 2500))])
  endSession()
  drawerOpen.value = false
  const isReflowEpub = target.media.mediaType === 'application/epub+zip' && !target.media.epubDivinaCompatible
  await router.replace({
    name: isReflowEpub ? 'reader-epub' : 'reader',
    params: { id: target.id },
    query: { ...route.query, page: undefined },
    state: { readerSource: source ?? null },
  })
}

function goBackToContext() {
  if (listId) {
    void router.push({ name: 'readlist', params: { id: listId } })
  } else if (book.value?.seriesId) {
    void router.push({ name: 'series', params: { id: book.value.seriesId } })
  } else {
    closeReader()
  }
}

function jumpToPosition(position: number) {
  const entry = positionToLocator(positions.value, position)
  if (!entry || !navigatorInstance) return
  const locator = Locator.deserialize(entry)
  if (locator) goWithoutHistory?.(locator, false, () => {})
}

function jumpToAnnotation(item: EpubAnnotation) {
  if (!navigatorInstance) return
  const locator = Locator.deserialize(item.locator)
  if (locator) navigatorInstance.go(locator, false, () => {})
  drawerOpen.value = false
}

function jumpToSearchHit(hit: EpubSearchHit) {
  if (!navigatorInstance) return
  const locator = Locator.deserialize({
    href: hit.href,
    type: hit.type || 'application/xhtml+xml',
    locations: { progression: hit.progression, position: hit.position },
    text: { highlight: hit.match, before: hit.before.replace(/^…/, ''), after: hit.after.replace(/…$/, '') },
  })
  if (locator) navigatorInstance.go(locator, false, () => {})
  drawerOpen.value = false
}

// Shows the change at once. When the last write of this entry settles, the entry becomes what the
// server holds, so a failed write neither leaves a ghost nor undoes a later one that succeeded.
async function saveAnnotation(annId: string, nextList: EpubAnnotation[], write: () => Promise<unknown>) {
  const wanted = nextList.find(item => item.id === annId)
  annotations.value = nextList
  applyHighlightDecorations()
  pendingAnnotations.set(annId, (pendingAnnotations.get(annId) ?? 0) + 1)
  try {
    await write()
    if (wanted) savedAnnotations.set(annId, wanted)
    else savedAnnotations.delete(annId)
  } catch (error) {
    notify(describeApiError(error))
  }
  const left = (pendingAnnotations.get(annId) ?? 1) - 1
  if (left) {
    pendingAnnotations.set(annId, left)
    return
  }
  pendingAnnotations.delete(annId)
  const saved = savedAnnotations.get(annId)
  if (!saved) annotations.value = removeAnnotation(annotations.value, annId)
  else if (annotations.value.some(item => item.id === annId)) annotations.value = annotations.value.map(item => item.id === annId ? saved : item)
  else annotations.value = [...annotations.value, saved].sort((a, b) => b.createdAt.localeCompare(a.createdAt))
  applyHighlightDecorations()
}

function addAnnotation(item: EpubAnnotation) {
  void saveAnnotation(item.id, upsertAnnotation(annotations.value, item), () => createEpubAnnotation(id, item))
}

function addBookmarkAtCurrent() {
  const existing = annotations.value.find(item =>
    item.kind === 'bookmark'
    && item.locator.href.split('#')[0] === currentHref.value.split('#')[0]
    && (item.locator.locations.position ?? 1) === currentPosition.value,
  )
  if (existing) {
    deleteAnnotationItem(existing.id)
    notify(t('epubBookmarkRemoved'))
    return
  }
  const wnd = activeFrameWindow()
  const snippet = (wnd?.document.body?.innerText ?? '').replace(/\s+/g, ' ').trim().slice(0, 72)
  const item: EpubAnnotation = {
    id: `bm-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
    kind: 'bookmark',
    color: 'red',
    quote: snippet,
    note: '',
    chapterTitle: currentChapterTitle.value,
    createdAt: new Date().toISOString(),
    locator: buildBackendLocator(),
  }
  addAnnotation(item)
  notify(t('epubBookmarkAdded'))
}

function addHighlightFromSelection(color: HighlightColor, note: string) {
  if (!selectionBox.value) return
  const { selection, locator } = selectionBox.value
  const item: EpubAnnotation = {
    id: `hl-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
    kind: 'highlight',
    color,
    quote: selection.text.trim().slice(0, 500),
    note,
    chapterTitle: currentChapterTitle.value,
    createdAt: new Date().toISOString(),
    locator,
  }
  selectionBox.value = undefined
  activeFrameWindow()?.getSelection()?.removeAllRanges()
  addAnnotation(item)
  notify(t('epubHighlightAdded'))
}

function copySelection() {
  if (!selectionBox.value) return
  const text = selectionBox.value.selection.text.trim()
  selectionBox.value = undefined
  if (text && navigator.clipboard?.writeText) {
    void navigator.clipboard.writeText(text).then(() => notify(t('epubCopied')), () => {})
  }
}

function searchSelection() {
  if (!selectionBox.value) return
  const text = selectionBox.value.selection.text.trim()
  selectionBox.value = undefined
  if (!text) return
  openDrawer('sr')
  void runSearch(text)
}

function deleteAnnotationItem(annId: string) {
  void saveAnnotation(annId, removeAnnotation(annotations.value, annId), () => deleteEpubAnnotation(id, annId))
}

function updateNoteItem(annId: string, note: string) {
  const next = updateAnnotationNote(annotations.value, annId, note)
  const saved = next.find(item => item.id === annId)?.note ?? ''
  void saveAnnotation(annId, next, () => updateEpubAnnotation(id, annId, { note: saved }))
}

async function runSearch(query: string) {
  searchQuery.value = query
  const needle = query.trim()
  searchAbort?.abort()
  searchResults.value = []
  searchDone.value = false
  if (!needle || !rawManifest.value) {
    searching.value = false
    return
  }
  const abort = new AbortController()
  searchAbort = abort
  const normalized = normalizedManifest.value ?? normalizeManifestForReadium(rawManifest.value, id, location.origin)
  const items = normalized.readingOrder
  searching.value = true
  searchProgress.value = { done: 0, total: items.length }

  try {
    for (let i = 0; i < items.length; i++) {
      if (abort.signal.aborted) return
      const item = items[i]
      if (!item.href) continue
      const xhtml = await fetchEpubResourceText(id, item.href, abort.signal)
      if (abort.signal.aborted) return
      const doc = new DOMParser().parseFromString(xhtml, 'text/html')
      const plain = doc.body?.textContent ?? ''
      const chapter = findChapterTitle(item.href) || item.title || item.href
      const hits = searchChapterText(plain, chapter, item.href, item.type || 'application/xhtml+xml', needle, positions.value)
      if (hits.length) searchResults.value = [...searchResults.value, ...hits]
      searchProgress.value = { done: i + 1, total: items.length }
    }
    if (!abort.signal.aborted) searchDone.value = true
  } catch {
    // Aborted or fetch error.
  } finally {
    if (searchAbort === abort) searching.value = false
  }
}

function cancelSearch() {
  searchAbort?.abort()
  searching.value = false
}

async function toggleFullscreen() {
  if (!readerEl.value) return
  if (document.fullscreenElement === readerEl.value) {
    await document.exitFullscreen().catch(() => {})
  } else if (document.fullscreenEnabled) {
    await readerEl.value.requestFullscreen().catch(() => {})
  }
}

function onFullscreenChange() {
  fullscreen.value = document.fullscreenElement === readerEl.value
}

function onOnline() {
  if (ready.value) void progress?.enqueue(true)
}

function onOffline() {
  if (progress?.hasPending()) syncState.value = 'pending'
}

watch(siteTheme, () => {
  if (settings.value.theme === 'auto' && navigatorInstance && ready.value) {
    void navigatorInstance.submitPreferences(buildReadiumPreferences())
  }
})

onMounted(() => {
  window.addEventListener('keydown', onKeyboard)
  window.addEventListener('online', onOnline)
  window.addEventListener('offline', onOffline)
  window.addEventListener('pagehide', pageHidden)
  window.addEventListener('pageshow', restoreSession)
  document.addEventListener('visibilitychange', visibilityChanged)
  document.addEventListener('fullscreenchange', onFullscreenChange)
  clockTimer = setInterval(() => {
    clockText.value = new Date().toTimeString().slice(0, 5)
  }, 30_000)
  void load()
})

onBeforeUnmount(() => {
  unmounted = true
  loadAbort.abort()
  searchAbort?.abort()
  clearTimeout(noticeTimer)
  cancelAnimationFrame(chapterMeasureFrame)
  clearInterval(clockTimer)
  void flushProgress()
  endSession()
  window.removeEventListener('keydown', onKeyboard)
  window.removeEventListener('online', onOnline)
  window.removeEventListener('offline', onOffline)
  window.removeEventListener('pagehide', pageHidden)
  window.removeEventListener('pageshow', restoreSession)
  document.removeEventListener('visibilitychange', visibilityChanged)
  document.removeEventListener('fullscreenchange', onFullscreenChange)
  if (readerEl.value && document.fullscreenElement === readerEl.value) {
    void document.exitFullscreen().catch(() => {})
  }
  void navigatorInstance?.destroy()
  document.title = previousTitle
})
</script>

<template>
  <main
    ref="readerEl"
    class="epub-reader"
    :class="{ show: shown, vertical: verticalActive }"
    :data-ready="ready ? 'true' : 'false'"
    :data-reader-theme="activeTheme"
    :style="{ '--epub-page': colors.backgroundColor, '--epub-ink': colors.textColor }"
    :data-vertical="verticalActive ? 'true' : 'false'"
    :data-flow="effectiveFlow(settings.flow, settings.columns, verticalActive).flow"
    :data-position="currentPosition"
    :data-href="currentHref"
    :data-progression="currentProgression.toFixed(5)"
    :data-sync="syncState"
  >
    <div v-if="!loaded" class="epub-status">
      <p :role="failure ? 'alert' : 'status'">{{ failure || t('readerLoading') }}</p>
      <div class="epub-status-actions">
        <button type="button" @click="closeReader">{{ t('readerBack') }}</button>
        <button v-if="failure" type="button" @click="load">{{ t('readerRetry') }}</button>
      </div>
    </div>

    <template v-else>
      <div class="epub-hairline" :dir="rtlReading ? 'rtl' : 'ltr'">
        <i :style="{ width: percent + '%' }" />
      </div>
      <div class="epub-hairline-label">{{ percent }}%<template v-if="currentChapterTitle"> · {{ currentChapterTitle }}</template></div>

      <header class="epub-chrome epub-mast">
        <div class="epub-mast-line">
          <span>{{ t('epubMastLine') }}</span>
          <span>
            <template v-if="incognito">{{ t('readerIncognito') }}</template>
            <template v-else>
              {{ clockText }} ·
              <span class="epub-sync-state" :data-sync="syncState">
                {{ t(syncState === 'synced' ? 'epubSyncSynced' : syncState === 'syncing' ? 'epubSyncSyncing' : 'epubSyncPending') }}
              </span>
            </template>
          </span>
        </div>
        <div class="epub-mast-title">
          <button type="button" class="epub-back" :title="t('readerBack')" :aria-label="t('readerBack')" @click="closeReader">←</button>
          <h1>{{ title }}</h1>
          <small v-if="currentChapterTitle">{{ currentChapterTitle }}</small>
          <span class="epub-tl">
            <button type="button" :aria-label="t('epubToc')" :aria-pressed="drawerOpen && drawerTab === 'toc'" @click="openDrawer('toc')">
              ☰<span class="epub-tl-txt"> {{ t('epubToc') }}</span>
            </button>
            <button type="button" :aria-label="t('epubVolumes')" :aria-pressed="drawerOpen && drawerTab === 'vols'" @click="openDrawer('vols')">
              ▤<span class="epub-tl-txt"> {{ t('epubVolumes') }}</span>
            </button>
            <button
              type="button"
              class="epub-bmk"
              :class="{ on: currentBookmarked }"
              :aria-label="t('epubBookmarks')"
              :aria-pressed="drawerOpen && drawerTab === 'bm'"
              @click="openDrawer('bm')"
            >
              ❙<span class="epub-tl-txt"> {{ t('epubBookmarks') }}</span>
            </button>
            <button type="button" :aria-label="t('epubSearch')" :aria-pressed="drawerOpen && drawerTab === 'sr'" @click="openDrawer('sr')">
              ⌕<span class="epub-tl-txt"> {{ t('epubSearch') }}</span>
            </button>
            <button type="button" :aria-label="t('epubTypography')" :aria-pressed="drawerOpen && drawerTab === 'type'" @click="openDrawer('type')">
              Aa<span class="epub-tl-txt"> {{ t('epubTypography') }}</span>
            </button>
            <button type="button" :aria-label="t(fullscreen ? 'readerExitFullscreen' : 'readerFullscreen')" :aria-pressed="fullscreen" @click="toggleFullscreen">
              {{ fullscreen ? '▣' : '⛶' }}
            </button>
            <button type="button" :aria-label="t('readerHelp')" @click="helpOpen = true">?</button>
          </span>
        </div>
      </header>

      <div class="epub-book" @click="shown = !shown">
        <div ref="containerEl" class="epub-stage" @click.stop />
      </div>

      <template v-if="settings.pageTurn !== 'tap'">
        <button type="button" class="epub-page-edge left" :aria-label="t(rtlReading ? 'readerNextPage' : 'readerPreviousPage')"
          @click="stepFromSide('left')">‹</button>
        <button type="button" class="epub-page-edge right" :aria-label="t(rtlReading ? 'readerPreviousPage' : 'readerNextPage')"
          @click="stepFromSide('right')">›</button>
      </template>

      <footer class="epub-chrome epub-ruler">
        <div class="epub-ruler-track" :dir="rtlReading ? 'rtl' : 'ltr'">
          <div class="epub-ruler-ticks" />
          <div
            v-for="marker in rulerChapters"
            :key="marker.href + marker.position"
            class="epub-ruler-ch"
            :style="{ insetInlineStart: (marker.ratio * 100) + '%' }"
          >{{ marker.title }}</div>
          <div class="epub-ruler-cursor" :style="{ insetInlineStart: rulerPercent + '%' }">
            <b>{{ t('epubPositionAt', { position: currentPosition }) }}</b>
          </div>
          <input
            type="range"
            min="1"
            :max="totalPositions"
            :value="currentPosition"
            :aria-label="t('readerPosition')"
            @input="jumpToPosition(Number(($event.target as HTMLInputElement).value))"
          >
        </div>
        <div class="epub-ruler-foot">
          <span class="epub-ruler-nav">
            <template v-if="pastLocations.length || futureLocations.length">
              <button type="button" :aria-label="t('epubHistoryBack')" :disabled="historyPending || !pastLocations.length" @click="moveHistory(-1)">↶</button>
              <button type="button" :aria-label="t('epubHistoryForward')" :disabled="historyPending || !futureLocations.length" @click="moveHistory(1)">↷</button>
            </template>
            <button type="button" :aria-label="t('readerPreviousPage')" @click="stepScreen(-1)">{{ rtlReading ? '→' : '←' }}</button>
            <span v-if="settings.footerDisplay === 'chapter' && chapterPages">
              <template v-if="currentChapterTitle">{{ currentChapterTitle }} · </template>{{ t('epubChapterPages', chapterPages) }}
            </span>
            <span v-else>{{ t('epubPositionTotal', { position: currentPosition, total: totalPositions, percent }) }}</span>
            <button type="button" :aria-label="t('readerNextPage')" @click="stepScreen(1)">{{ rtlReading ? '←' : '→' }}</button>
          </span>
          <span v-if="settings.footerDisplay === 'chapter'">{{ t('epubBookPercent', { percent }) }}</span>
          <span v-else>{{ t('epubChapterProgress', { percent: chapterPercent }) }}</span>
          <span v-if="!incognito" class="epub-sync-state" :data-sync="syncState">
            {{ t(syncState === 'synced' ? 'epubSyncFootSynced' : syncState === 'syncing' ? 'epubSyncFootSyncing' : 'epubSyncFootPending') }}
          </span>
        </div>
      </footer>

      <div v-if="showEndCard" class="epub-endcard" role="region" :aria-label="activeNextBook ? t('nextVolume') : t('epubSeriesCompletedHeading')">
        <span class="epub-endcard-cov">
          <img :src="bookThumbnail(activeNextBook ? activeNextBook.id : id)" alt="">
        </span>
        <div class="epub-endcard-body">
          <div class="epub-endcard-top">
            <span class="epub-endcard-from">{{ endContextBadge }}</span>
            <button type="button" class="epub-endcard-close" :aria-label="t('adminClose')" @click="endCardDismissed = true">×</button>
          </div>
          <template v-if="activeNextBook">
            <h4>{{ listId ? t('epubNextBookHeading', { title: activeNextBook.metadata.title || activeNextBook.name }) : t('epubNextVolumeHeading', { title: activeNextBook.metadata.title || activeNextBook.name }) }}</h4>
            <div class="epub-endcard-meta">{{ activeNextBook.size }}</div>
            <div class="epub-endcard-acts">
              <button type="button" class="primary" @click="jumpToBook(activeNextBook)">
                {{ t('epubContinueNext', { label: activeNextBook.metadata.number ? `第 ${activeNextBook.metadata.number} 卷` : '' }) }}
              </button>
              <button type="button" @click="goBackToContext">{{ listId ? t('epubBackToReadlist') : t('epubBackToSeries') }}</button>
              <button type="button" @click="openDrawer('vols')">{{ t('epubViewAllVolumes') }}</button>
            </div>
          </template>
          <template v-else>
            <h4>{{ listId ? t('epubListCompletedHeading') : t('epubSeriesCompletedHeading') }}</h4>
            <div class="epub-endcard-meta">{{ listId ? t('epubListCompletedDesc') : t('epubSeriesCompletedDesc') }}</div>
            <div class="epub-endcard-acts">
              <button type="button" class="primary" @click="goBackToContext">{{ listId ? t('epubBackToReadlist') : t('epubBackToSeries') }}</button>
              <button type="button" @click="openDrawer('vols')">{{ t('epubViewAllVolumes') }}</button>
            </div>
          </template>
        </div>
      </div>

      <EpubDrawer
        :open="drawerOpen"
        :tab="drawerTab"
        :toc="normalizedToc"
        :landmarks="normalizedManifest?.landmarks ?? []"
        :page-list="normalizedManifest?.pageList ?? []"
        :positions="positions"
        :current-href="currentHref"
        :current-position="currentPosition"
        :current-percent="percent"
        :current-book-id="id"
        :series-title="seriesTitle || book?.seriesTitle || ''"
        :series-books="seriesBooks"
        :prev-volume="seriesPrev"
        :next-volume="seriesNext"
        :readlist="readlistInfo"
        :readlist-prev="readlistPrev"
        :readlist-next="readlistNext"
        :annotations="annotations"
        :search-query="searchQuery"
        :searching="searching"
        :search-progress="searchProgress"
        :search-results="searchResults"
        :search-done="searchDone"
        :settings="settings"
        :vertical-active="verticalActive"
        :cjk-book="cjkBook"
        :font-families="fontFamilies"
        @close="drawerOpen = false"
        @tab="drawerTab = $event"
        @jump-href="jumpToHref"
        @jump-book="jumpToBook"
        @add-bookmark="addBookmarkAtCurrent"
        @jump-annotation="jumpToAnnotation"
        @delete-annotation="deleteAnnotationItem"
        @update-note="updateNoteItem"
        @search="runSearch"
        @cancel-search="cancelSearch"
        @jump-search="jumpToSearchHit"
        @update-setting="persistSettings"
        @toggle-vertical="toggleVertical"
      />

      <EpubSelectionBar
        v-if="selectionBox"
        :left="selectionBox.left"
        :top="selectionBox.top"
        @highlight="addHighlightFromSelection"
        @copy="copySelection"
        @search="searchSelection"
      />

      <ReaderHelpDialog v-if="helpOpen" :items="helpItems" @close="helpOpen = false" />
      <p v-if="message" class="epub-toast" :class="{ 'at-top': messageAtTop }" role="status">{{ message }}</p>
    </template>
  </main>
</template>
