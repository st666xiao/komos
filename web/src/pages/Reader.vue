<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import type { Book } from '../api/books'
import { ApiError, describeApiError } from '../api/client'
import { readPreferences, updateComicPreferences } from '../api/personal'
import { sources } from '../api/plugins'
import type { loadPublication, ReaderPage } from '../api/reader'
import { canDownload, canStream } from '../api/users'
import ReaderChrome from '../components/reader/ReaderChrome.vue'
import ReaderImage from '../components/reader/ReaderImage.vue'
import ReaderPanel from '../components/reader/ReaderPanel.vue'
import { t } from '../i18n'
import { defaults, directions, keyStep, layouts, nextStripGap, nextStripMargin, pageDownloadName, readerSettings, spreads, startPage, swipeTurnsPage, zooms, type Direction, type Layout, type ReaderSettings } from '../lib/reader'
import { libraryReaderData, sourceReaderData } from '../lib/reader-data'
import { pluginRequestError, sourceItemLocation, sourceReadLocation } from '../lib/source-ui'
import { useReaderNavigation } from '../lib/reader-navigation'
import { clampView, distance, isZoomed, midpoint, pinchView, scrollShift, unzoomed, visiblePart, zoomSnap, type Point, type Span, type ZoomView } from '../lib/reader-pinch'
import { createProgressSync } from '../lib/reader-progress'
import type { EpubLocator } from '../lib/epub'
import { currentUser } from '../router'
import '../styles/reader.css'

const route = useRoute()
const router = useRouter()
const id = String(route.params.id)
const external = route.name === 'source-reader'
const itemKey = typeof route.query.key === 'string' ? route.query.key : ''
const chapterId = typeof route.query.chapter === 'string' ? route.query.chapter : ''
const { closeReader: navigateBack, source } = useReaderNavigation(external ? sourceItemLocation(id, itemKey) : undefined)
const listId = !external && typeof route.query.context === 'string' ? /^readlist:(.+)$/.exec(route.query.context)?.[1] : undefined
const incognito = route.query.incognito === 'true'
const userId = currentUser.value?.id
const library = external ? undefined : libraryReaderData(id, listId)
const remote = external ? sourceReaderData(id, itemKey, chapterId,
  () => !incognito && !!userId && currentUser.value?.id === userId, () => notify(t('readerProgressError'))) : undefined
const progress = library && !incognito && userId ? createProgressSync({
  userId, bookId: id, canWrite: () => currentUser.value?.id === userId,
  send: ({ locator, modified }) => library.putProgress(locator, modified),
  isConflict: error => error instanceof ApiError && error.status === 409,
  onState: state => { if (state === 'pending') notify(t('readerProgressError')) },
}) : undefined
const book = shallowRef<Book>()
const publication = shallowRef<NonNullable<Awaited<ReturnType<typeof loadPublication>>>>()
const settings = ref<ReaderSettings>({ ...defaults })
const seriesDirection = ref<Direction>()
const directionOverride = ref<Direction>()
let directionBeforeStrip: Exclude<Direction, 'strip'> | undefined
const portrait = ref(window.innerHeight > window.innerWidth)
const listTitle = ref('')
const sourceTitle = ref('')
const sequence = ref<string[]>([])
const page = ref(1)
const shown = ref(true)
const panel = ref<'settings' | 'thumbs' | 'help' | 'manage'>()
const thumbBatch = ref(0)
const fullscreen = ref(false)
const message = ref('')
const failure = ref('')
const pinned = ref(new Set<number>())
const pinsLoaded = ref(false)
const pinPending = ref(false)
let pinRequest = 0
let refreshAfterPin = false
const stage = ref<HTMLElement>()
const scrollArea = ref<HTMLElement>()
const converted = ref(new Set<string>())
const ready = ref(false)
const pageStates = reactive(new Map<number, 'loading' | 'ready' | 'failed'>())
const previousTitle = document.title
const controller = new AbortController()
let noticeTimer: ReturnType<typeof setTimeout>
let scrollFrame = 0
let commandedScroll = false
let boundary: { step: number; time: number } | undefined
let pointer: { id: number; x: number; y: number; started: number; axis?: 'page' | 'scroll' } | undefined
const dragOffset = ref(0)
const dragSettling = ref(false)
// 手机双指放大：只缩放阅读区，顶栏、底栏、菜单和提示不跟着变。
const view = ref<ZoomView>({ ...unzoomed })
let touchGesture:
  | { kind: 'pinch'; start: ZoomView; mid: Point; span: number }
  | { kind: 'pan'; id: number; last: Point; moved: boolean }
  | undefined
const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)')
let session: Promise<{ id: string } | undefined> | undefined
let samples = Promise.resolve()
let openingProgress: { page: number; completed: boolean } | null = null
let firstDisplay = true
let pendingDisplay = true
let turned = false
let lastRecordedPage = 0

const direction = computed(() => directionOverride.value ?? seriesDirection.value ?? settings.value.direction)
const strip = computed(() => direction.value === 'strip')
const pageLayout = computed(() => portrait.value ? 'single' : settings.value.layout)
const landscapePages = reactive(new Set<number>())
const pages = computed(() => publication.value?.pages ?? [])
const total = computed(() => pages.value.length)
const percent = computed(() => Math.round(100 * page.value / Math.max(total.value, 1)))
const isLandscape = (item: ReaderPage) => landscapePages.has(item.number) || (!!item.width && !!item.height && item.width > item.height)
const groups = computed(() => spreads(pages.value.map(isLandscape), pageLayout.value))
const groupIndex = computed(() => groups.value.findIndex(group => group.includes(page.value)))
const current = computed(() => groups.value[groupIndex.value] ?? [])
const nearby = computed(() => groups.value.slice(Math.max(0, groupIndex.value - 2), groupIndex.value + 3).flat())
const active = computed(() => strip.value ? [page.value] : current.value)
const index = computed(() => sequence.value.indexOf(remote?.chapter ?? id))
const previous = computed(() => index.value > 0 ? sequence.value[index.value - 1] : undefined)
const next = computed(() => index.value >= 0 ? sequence.value[index.value + 1] : undefined)
const currentPage = computed(() => pages.value[page.value - 1])
const displayPages = computed(() => {
  if (strip.value) return pages.value
  return nearby.value.map(n => pages.value[n - 1]).filter(item => item && (!item.frame || active.value.includes(item.number)))
})
const zoom = computed(() => strip.value ? settings.value.stripZoom : settings.value.zoom)
const zoomed = computed(() => isZoomed(view.value))
const zoomStyle = computed(() => zoomed.value ? {
  transform: `translate(${view.value.x}px, ${view.value.y}px) scale(${view.value.scale})`,
  transformOrigin: '0 0',
  touchAction: 'none',
} : {})
const admin = computed(() => currentUser.value?.roles.includes('ADMIN'))
const title = computed(() => sourceTitle.value || book.value?.metadata.title || book.value?.name || '')
const sourceLabel = computed(() => {
  if (!remote) return undefined
  const entry = sources.value.find(entry => entry.id === id)
  return t('sourceReaderSubtitle', { name: entry?.name ?? id })
})
const chapters = computed(() => publication.value?.chapters ?? [])

function notify(text: string) {
  message.value = text
  clearTimeout(noticeTimer)
  noticeTimer = setTimeout(() => { message.value = '' }, 2050)
}

function detectImage(type: string, data: string) {
  const image = new Image()
  image.src = 'data:' + type + ';base64,' + data
  return image.decode().then(() => type, () => '')
}

async function imageSupport() {
  const result = await Promise.all([
    detectImage('image/webp', 'UklGRhoAAABXRUJQVlA4TA0AAAAvAAAAEAcQERGIiP4HAA=='),
    detectImage('image/avif', 'AAAAIGZ0eXBhdmlmAAAAAGF2aWZtaWYxbWlhZk1BMUIAAADybWV0YQAAAAAAAAAoaGRscgAAAAAAAAAAcGljdAAAAAAAAAAAAAAAAGxpYmF2aWYAAAAADnBpdG0AAAAAAAEAAAAeaWxvYwAAAABEAAABAAEAAAABAAABGgAAAB0AAAAoaWluZgAAAAAAAQAAABppbmZlAgAAAAABAABhdjAxQ29sb3IAAAAAamlwcnAAAABLaXBjbwAAABRpc3BlAAAAAAAAAAIAAAACAAAAEHBpeGkAAAAAAwgICAAAAAxhdjFDgQ0MAAAAABNjb2xybmNseAACAAIAAYAAAAAXaXBtYQAAAAAAAAABAAEEAQKDBAAAACVtZGF0EgAKCBgANogQEAwgMg8f8D///8WfhwB8+ErK42A='),
    detectImage('image/jxl', '/woIELASCAgQAFwASxLFgkWAHL0xqnCBCV0qDp901Te/5QM='),
  ])
  converted.value = new Set(['image/webp', 'image/avif', 'image/jxl', 'image/heic', 'image/tiff', 'image/bmp']
    .filter(type => !result.includes(type)))
}

function address(item: ReaderPage) {
  return remote ? remote.page(item.number) : item.frame ?? library!.page(item.number, converted.value.has(item.mediaType))
}

function historyPage() {
  if (route.params.id !== id) return
  if (remote && (route.name !== 'source-reader' || route.query.key !== remote.item || route.query.chapter !== remote.chapter)) return
  void router.replace({ query: { ...route.query, page: String(page.value) }, state: { readerSource: source ?? null } })
}

async function load() {
  failure.value = ''
  const signal = controller.signal
  try {
    if (remote) {
      const [data, prefs] = await Promise.all([
        remote.load(signal, incognito),
        readPreferences(signal).catch(() => undefined),
      ])
      if (signal.aborted) return
      if (!data) throw new Error(t('sourceUnavailable'))
      if (!data.publication.pages.length) throw new Error(t('readerEmpty'))
      sourceTitle.value = t('sourceReaderTitle', { item: data.itemTitle, chapter: data.chapterTitle })
      publication.value = data.publication
      openingProgress = data.openingProgress
      page.value = startPage(route.query.page, openingProgress, total.value)
      settings.value = readerSettings(prefs?.comicReader)
      sequence.value = data.sequence
      // 外站标记阅读方向只用于初次打开，读者仍可切换长条。
      const savedSettings = prefs?.comicReader
      if (data.direction && !(typeof savedSettings === 'object' && savedSettings && 'direction' in savedSettings)) {
        settings.value.direction = data.direction
      }
      document.title = title.value
      commandedScroll = strip.value
      ready.value = true
      historyPage()
      if (strip.value) await scrollToPage(page.value)
      if (settings.value.alwaysFullscreen) void enterFullscreen()
      return
    }
    if (!library) return
    const detail = await library.book(signal)
    book.value = detail
    if (!canStream(currentUser.value)) throw new Error(t('apiForbidden'))
    const data = await library.publication(detail, signal)
    if (signal.aborted) return
    if (!data) {
      await router.replace({ name: 'reader-epub', params: { id }, query: route.query, state: { readerSource: source ?? null } })
      return
    }
    if (!data.pages.length) throw new Error(t('readerEmpty'))

    void library.order(detail.seriesId, signal).then(order => {
      if (signal.aborted) return
      listTitle.value = order.name
      sequence.value = order.bookIds
      document.title = [title.value, listTitle.value].filter(Boolean).join(' · ')
    }).catch(() => {})
    if (!data.frameOnly) void refreshPins()
    const [prefs, series, saved] = await Promise.all([
      readPreferences(signal).catch(() => undefined),
      library.series(detail.seriesId, signal).catch(() => undefined),
      incognito ? undefined : library.progress(signal).catch(() => null),
      imageSupport(),
    ])
    if (signal.aborted) return
    settings.value = readerSettings(prefs?.comicReader)
    const directionsByMetadata: Partial<Record<string, Direction>> = { LEFT_TO_RIGHT: 'ltr', RIGHT_TO_LEFT: 'rtl', VERTICAL: 'vertical', WEBTOON: 'strip' }
    seriesDirection.value = series && directionsByMetadata[series.metadata.readingDirection]
    publication.value = data
    const savedFrame = data.frameOnly && saved ? locatorPage(saved.locator) : 0
    openingProgress = savedFrame ? { page: savedFrame, completed: detail.readProgress?.completed ?? savedFrame === total.value } : detail.readProgress
    const pending = saved === null ? undefined : progress?.restore(saved ? Date.parse(saved.modified) || 0 : 0,
      item => locatorPage(item.locator) > 0)
    if (pending) {
      lastRecordedPage = locatorPage(pending.locator)
      openingProgress = { page: lastRecordedPage, completed: lastRecordedPage === total.value }
    }
    page.value = startPage(route.query.page, openingProgress, total.value)
    document.title = [title.value, listTitle.value].filter(Boolean).join(' · ')
    if (seriesDirection.value) notify(t('readerMetaDirection') + ' · ' + directionLabel(direction.value))
    startSession()
    commandedScroll = strip.value
    ready.value = true
    historyPage()
    if (strip.value) await scrollToPage(page.value)
    if (pending && navigator.onLine) void progress?.enqueue()
    if (settings.value.alwaysFullscreen) void enterFullscreen()
  } catch (error) {
    if (!signal.aborted) failure.value = error instanceof Error && !(error.name === 'ApiError')
      ? error.message : remote ? pluginRequestError(error) : describeApiError(error)
  }
}

function locatorPage(locator: EpubLocator) {
  const number = publication.value?.frameOnly
    ? (publication.value.positions.findIndex(item => item.href === locator.href) + 1)
    : locator.locations.position ?? 0
  return Number.isInteger(number) && number > 0 && number <= total.value ? number : 0
}

function persist(pageNumber: number, enqueue = true) {
  const data = publication.value
  const item = data?.pages[pageNumber - 1]
  if ((!progress && !remote) || incognito || !data || !item || pageNumber === lastRecordedPage) return
  lastRecordedPage = pageNumber
  if (remote) {
    remote.record(pageNumber, total.value, enqueue)
    return
  }
  if (!progress) return
  const locator = data.positions[pageNumber - 1] ?? {
    href: item.fileName, type: item.mediaType, locations: { position: pageNumber, totalProgression: pageNumber / total.value },
  }
  progress.stage(locator)
  if (enqueue && navigator.onLine) void progress.enqueue()
}

function saveDisplayedProgress(allowPartial = false) {
  if (!ready.value || !pendingDisplay || commandedScroll || (!progress && !remote) || controller.signal.aborted) return
  const shownPages = active.value.filter(number => pageStates.get(number) === 'ready')
  if (!shownPages.length) return
  const settled = active.value.every(number => {
    const state = pageStates.get(number)
    return state === 'ready' || state === 'failed'
  })
  if (!settled && (!allowPartial || firstDisplay)) return
  firstDisplay = false
  pendingDisplay = !settled
  const number = Math.max(...shownPages)
  // 打开旧位置或从头读时，等到实际翻页再改变已有进度。
  if (!turned && openingProgress && (openingProgress.completed || number < openingProgress.page)) return
  persist(number, !allowPartial)
}

watch(() => active.value.map(number => pageStates.get(number)), () => saveDisplayedProgress(), { flush: 'post' })

function flushProgress() {
  saveDisplayedProgress(true)
  return remote ? remote.flush() : progress?.flush()
}

function pageHidden() {
  void flushProgress()
  endSession()
}

function visibilityChanged() {
  if (document.hidden) void flushProgress()
  else if (ready.value && !publication.value?.frameOnly) void refreshPins()
}

function retryProgress() {
  if (remote) void remote.flush()
  else void progress?.enqueue(true)
}

function samplePosition(pageNumber: number) {
  const activeSession = session
  if (activeSession) samples = samples.then(async () => {
    const value = await activeSession
    if (value) await library?.track(value.id, sessionPage(pageNumber))
  }).catch(() => notify(t('readerSessionError')))
}

function sessionPage(number: number) {
  const data = publication.value
  if (!data?.frameOnly) return number
  const progress = data.positions[number - 1]?.locations.totalProgression ?? number / total.value
  return Math.max(1, Math.round(progress * (book.value?.media.pagesCount ?? 1)))
}

function startSession() {
  if (!library || incognito || session || !book.value?.media.pagesCount) return
  session = library.begin(sessionPage(page.value)).catch(() => { notify(t('readerSessionError')); return undefined })
}

function restoreSession(event: PageTransitionEvent) {
  if (event.persisted && ready.value) startSession()
}

function endSession() {
  const closing = session
  const last = sessionPage(page.value)
  session = undefined
  if (closing) void closing.then(value => value && library?.track(value.id, last, true)).catch(() => {})
}

function choose(target: number, scroll = true) {
  const number = Math.max(1, Math.min(total.value, target))
  boundary = undefined
  // 按钮、键盘、进度条、缩略图换页后，新的一页从 1 倍开始；长条滚动时跟随页码不算换页。
  if (scroll && (number !== page.value || strip.value)) resetZoom()
  if (number !== page.value) {
    turned = true
    page.value = number
    historyPage()
    pendingDisplay = firstDisplay || active.value.length > 1
    if (!pendingDisplay) persist(number)
    samplePosition(number)
  }
  if (strip.value && scroll) void scrollToPage(number)
}

async function scrollToPage(number: number) {
  commandedScroll = true
  await nextTick()
  const area = scrollArea.value
  const item = area?.querySelector<HTMLElement>('[data-page="' + number + '"]')
  if (area && item) area.scrollTop += item.getBoundingClientRect().top - area.getBoundingClientRect().top
  requestAnimationFrame(() => {
    commandedScroll = false
    saveDisplayedProgress()
  })
}

function scrollStrip(step: number) {
  const area = scrollArea.value
  if (!area || panel.value) return
  resetZoom()
  const atEdge = step < 0 ? area.scrollTop <= 1 : area.scrollHeight - area.clientHeight - area.scrollTop <= 1
  if (atEdge && page.value === (step < 0 ? 1 : total.value)) {
    turn(step)
    return
  }
  area.scrollBy({
    top: step * area.clientHeight * .95,
    behavior: settings.value.animation && !reduceMotion.matches ? 'smooth' : 'instant',
  })
}

function onScroll() {
  if (commandedScroll || !strip.value) return
  followStrip()
}

// 用屏幕上看得到的阅读区（放大后阅读区本身会超出屏幕）找正在看的那一页。
function followStrip() {
  if (scrollFrame || !strip.value) return
  scrollFrame = requestAnimationFrame(() => {
    scrollFrame = 0
    const area = scrollArea.value
    const rect = stage.value?.getBoundingClientRect()
    if (!area || !rect) return
    const x = rect.left + rect.width / 2
    const y = rect.top + rect.height * .4
    for (const hit of document.elementsFromPoint(x, y)) {
      const item = hit.closest<HTMLElement>('[data-page]')
      if (item && area.contains(item)) { choose(Number(item.dataset.page), false); break }
    }
  })
}

async function moveBook(target: string) {
  await flushProgress()
  endSession()
  if (remote) {
    const location = sourceReadLocation(id, remote.item, target)
    await router.replace({ ...location,
      query: { ...location.query, incognito: incognito ? 'true' : undefined },
      state: { readerSource: source ?? null },
    })
    return
  }
  await router.push({
    name: 'reader', params: { id: target },
    query: { ...route.query, page: undefined },
    state: { readerSource: source ?? null },
  })
}

function closeReader() {
  if (remote) void flushProgress()?.then(navigateBack)
  else navigateBack()
}

function nextChapter() {
  if (next.value) void moveBook(next.value)
}

function adjacentBook(step: number) {
  const adjacent = step > 0 ? next.value : previous.value
  if (adjacent) void moveBook(adjacent)
}

function turn(step: number) {
  if (!ready.value || panel.value) return
  const target = strip.value ? page.value + step : groups.value[groupIndex.value + step]?.[0]
  if (target && target >= 1 && target <= total.value) {
    choose(target === groups.value.at(-1)?.[0] && !strip.value ? total.value : target)
    return
  }
  const adjacent = step > 0 ? next.value : previous.value
  if (boundary?.step === step && performance.now() - boundary.time < 2400) {
    boundary = undefined
    if (adjacent) void moveBook(adjacent)
    else if (step > 0) closeReader()
    return
  }
  boundary = { step, time: performance.now() }
  notify(t(external
    ? step > 0 ? adjacent ? 'sourceConfirmNext' : 'sourceConfirmExit' : adjacent ? 'sourceConfirmPrevious' : 'readerAtStart'
    : step > 0 ? adjacent ? 'readerConfirmNext' : 'readerConfirmExit' : adjacent ? 'readerConfirmPrevious' : 'readerAtStart'))
}

function directionLabel(value: Direction) {
  return t({ ltr: 'readerLtr', rtl: 'readerRtl', vertical: 'readerVertical', strip: 'readerStrip' }[value] as 'readerLtr' | 'readerRtl' | 'readerVertical' | 'readerStrip')
}

function setSetting<K extends keyof ReaderSettings>(key: K, value: ReaderSettings[K]) {
  if (key === 'direction') {
    const previous = direction.value
    if (value === 'strip' && previous !== 'strip') directionBeforeStrip = previous
    if (seriesDirection.value) {
      directionOverride.value = value as Direction
      notify(t('readerTemporaryDirection', { direction: directionLabel(direction.value) }))
      return
    }
  }
  settings.value = { ...settings.value, [key]: value }
  const userId = currentUser.value?.id
  if (userId) void updateComicPreferences(userId, () => currentUser.value?.id, { [key]: value })
    .catch(error => notify(describeApiError(error)))
  if (key === 'margin' || key === 'gap') {
    notify(key === 'margin' ? `${t('readerMargin')} · ${value}%` : `${t('readerGap')} · ${value} px`)
  } else {
    notify(key === 'direction' ? directionLabel(direction.value) : t('readerVersionNotice'))
  }
  if (key === 'alwaysFullscreen') {
    if (value) void enterFullscreen()
    else if (document.fullscreenElement) void toggleFullscreen()
  }
}

function toggleStrip() {
  const preferred = settings.value.direction
  const paged = directionBeforeStrip ?? (preferred === 'strip' ? defaults.direction : preferred)
  setSetting('direction', strip.value ? paged : 'strip')
}

function selectPagedLayout(value: Layout) {
  setSetting('layout', value)
  if (strip.value) toggleStrip()
}

function viewportChanged() {
  portrait.value = window.innerHeight > window.innerWidth
  resetZoom()
}

watch(strip, enabled => { if (enabled && ready.value) void scrollToPage(page.value) })
watch([direction, pageLayout, zoom], () => resetZoom())

function openPanel(name: typeof panel.value) {
  if (external && (name === 'thumbs' || name === 'manage')) return
  panel.value = panel.value === name ? undefined : name
  if (panel.value === 'thumbs') thumbBatch.value = Math.floor((page.value - 1) / settings.value.thumbnails)
}

async function enterFullscreen() {
  if (!document.fullscreenElement && document.fullscreenEnabled) {
    await stage.value?.requestFullscreen().catch(() => {})
  }
}

async function toggleFullscreen() {
  if (stage.value && document.fullscreenElement === stage.value) await document.exitFullscreen().catch(() => {})
  else await enterFullscreen()
}

function fullscreenChanged() { fullscreen.value = document.fullscreenElement === stage.value }

async function refreshPins() {
  if (!library) return
  if (pinPending.value) {
    refreshAfterPin = true
    return
  }
  const request = ++pinRequest
  const signal = controller.signal
  try {
    const pins = await library.pins(signal)
    if (signal.aborted || request !== pinRequest || currentUser.value?.id !== userId) return
    pinned.value = new Set(pins.map(pin => pin.page))
    pinsLoaded.value = true
  } catch {
    // 阅读和上一次的收藏状态仍可用，下次切回时继续刷新。
  }
}

async function togglePin() {
  const number = page.value
  if (!library || pinPending.value) return
  pinPending.value = true
  pinRequest++
  try {
    const add = !pinned.value.has(number)
    await library.pin(number, add)
    if (add) pinned.value.add(number)
    else pinned.value.delete(number)
  } catch (error) {
    notify(describeApiError(error))
  } finally {
    pinPending.value = false
    if (refreshAfterPin && !controller.signal.aborted) {
      refreshAfterPin = false
      void refreshPins()
    }
  }
}

async function downloadPage() {
  const item = currentPage.value
  if (!library || !item || item.frame || !canDownload(currentUser.value)) return
  try {
    const file = await library.image(item, publication.value?.pdf)
    const url = URL.createObjectURL(file)
    const anchor = document.createElement('a')
    anchor.href = url
    anchor.download = pageDownloadName(title.value, item.number, file.name)
    anchor.click()
    setTimeout(() => URL.revokeObjectURL(url), 1000)
  } catch (error) { notify(describeApiError(error)) }
}

async function setCover(entity: 'books' | 'series' | 'readlists') {
  const item = currentPage.value
  const owner = entity === 'books' ? id : entity === 'series' ? book.value?.seriesId : listId
  if (!library || !admin.value || !item || item.frame || !owner) return
  try {
    await library.cover(entity, owner, item, converted.value.has(item.mediaType))
    panel.value = undefined
    notify(t('readerCoverSaved'))
  } catch (error) { notify(describeApiError(error)) }
}

function switchChrome() {
  shown.value = !shown.value
  panel.value = undefined
}

function resetZoom() {
  touchGesture = undefined
  if (zoomed.value) view.value = { ...unzoomed }
}

function stageOrigin(): Point {
  const rect = stage.value?.getBoundingClientRect()
  return { x: rect?.left ?? 0, y: rect?.top ?? 0 }
}

function touchPoint(touch: Touch): Point {
  const origin = stageOrigin()
  return { x: touch.clientX - origin.x, y: touch.clientY - origin.y }
}

/**
 * 屏幕上漫画图片的范围（1 倍坐标，可能超出阅读区，超出的部分要靠滚动看）。量的是图片本身，
 * 不是外面的格子：按高度、原始大小时图片会比格子宽。长条模式纵向从第一页开头量到最后一页末尾，
 * 不含末尾的留白；横向只看阅读区里的那几页。
 */
function zoomContent(area: HTMLElement): { x: Span; y: Span } | undefined {
  const height = area.clientHeight
  const origin = stageOrigin()
  const { scale, x, y } = view.value
  let left = Infinity, right = -Infinity, top = Infinity, bottom = -Infinity
  for (const item of area.querySelectorAll<HTMLElement>('.reader-image:not(.reader-preload)')) {
    if (!strip.value && !active.value.includes(Number(item.dataset.page))) continue
    const rect = (item.querySelector('img, iframe') ?? item).getBoundingClientRect()
    const itemTop = (rect.top - origin.y - y) / scale
    const itemBottom = (rect.bottom - origin.y - y) / scale
    top = Math.min(top, itemTop)
    bottom = Math.max(bottom, itemBottom)
    if (strip.value && (itemBottom <= 0 || itemTop >= height)) continue
    left = Math.min(left, (rect.left - origin.x - x) / scale)
    right = Math.max(right, (rect.right - origin.x - x) / scale)
  }
  if (!(left < right) || !(top < bottom)) return undefined
  return { x: { start: left, end: right }, y: { start: top, end: bottom } }
}

function applyView(next: ZoomView, scroll = false) {
  const area = scrollArea.value
  if (!area || !isZoomed(next)) {
    view.value = { ...unzoomed }
    return
  }
  const size = { width: area.clientWidth, height: area.clientHeight }
  const content = zoomContent(area) ?? { x: { start: 0, end: size.width }, y: { start: 0, end: size.height } }
  // 阅读区会裁掉区外的内容，所以画面只能在「阅读区里看得到的那部分图片」范围内移动。
  const shown = { x: visiblePart(content.x, size.width), y: visiblePart(content.y, size.height) }
  const { view: clamped, overflow } = clampView(next, shown, size)
  view.value = clamped
  // 拖到边上还继续拖，就滚动阅读区，把区外的图片滚进来（长条模式靠它继续往下读），滚到图片边为止。
  if (scroll) {
    const down = scrollShift(overflow.y, clamped.scale, content.y, size.height)
    const across = scrollShift(overflow.x, clamped.scale, content.x, size.width)
    if (down) area.scrollTop += down
    if (across) area.scrollLeft += across
  }
}

function beginPinch(touches: TouchList) {
  const a = touchPoint(touches[0])
  const b = touchPoint(touches[1])
  touchGesture = { kind: 'pinch', start: { ...view.value }, mid: midpoint(a, b), span: distance(a, b) }
  clearDrag(true)
}

function beginPan(touch: Touch) {
  touchGesture = { kind: 'pan', id: touch.identifier, last: touchPoint(touch), moved: false }
}

function touchStart(event: TouchEvent) {
  if (event.touches.length >= 2) beginPinch(event.touches)
  else if (zoomed.value && event.touches.length === 1) beginPan(event.touches[0])
}

function touchMove(event: TouchEvent) {
  const gesture = touchGesture
  if (!gesture) return
  if (gesture.kind === 'pinch') {
    if (event.touches.length < 2) return
    if (event.cancelable) event.preventDefault()
    const a = touchPoint(event.touches[0])
    const b = touchPoint(event.touches[1])
    applyView(pinchView(gesture.start, gesture.mid, gesture.span, midpoint(a, b), distance(a, b)))
    return
  }
  const touch = Array.from(event.touches).find(item => item.identifier === gesture.id)
  if (!touch || !zoomed.value) return
  if (event.cancelable) event.preventDefault()
  const point = touchPoint(touch)
  const dx = point.x - gesture.last.x
  const dy = point.y - gesture.last.y
  gesture.last = point
  if (!dx && !dy) return
  gesture.moved = true
  applyView({ ...view.value, x: view.value.x + dx, y: view.value.y + dy }, true)
  if (strip.value) followStrip()
}

function touchEnd(event: TouchEvent) {
  const gesture = touchGesture
  if (!gesture) return
  if (gesture.kind === 'pinch') {
    if (event.touches.length >= 2) {
      beginPinch(event.touches)
      return
    }
    if (view.value.scale < zoomSnap) view.value = { ...unzoomed }
    if (zoomed.value && event.touches.length === 1) beginPan(event.touches[0])
    else touchGesture = undefined
    return
  }
  if (Array.from(event.touches).some(item => item.identifier === gesture.id)) return
  touchGesture = undefined
}

/** 双指手势不交给浏览器：否则整页（连同顶栏、底栏）会被缩放。 */
function blockPageZoom(event: TouchEvent) {
  if (event.touches.length > 1 && event.cancelable) event.preventDefault()
}

function clearDrag(settle = false) {
  pointer = undefined
  dragSettling.value = settle
  dragOffset.value = 0
}

function pointerStart(event: PointerEvent) {
  if (!event.isPrimary) {
    clearDrag(true)
    return
  }
  if (event.button !== 0 || (event.target as HTMLElement).closest('button')) return
  clearDrag()
  pointer = { id: event.pointerId, x: event.clientX, y: event.clientY, started: performance.now() }
}

function dragDistance(event: PointerEvent, start: NonNullable<typeof pointer>) {
  const dx = event.clientX - start.x
  const dy = event.clientY - start.y
  return direction.value === 'vertical' ? { along: dy, across: dx } : { along: dx, across: dy }
}

function dragStep(distance: number) {
  return Math.sign(distance) * (direction.value === 'rtl' ? 1 : -1)
}

function pointerMove(event: PointerEvent) {
  if (zoomed.value || touchGesture?.kind === 'pinch') return
  if (!pointer || event.pointerId !== pointer.id || strip.value || !settings.value.gestures || event.pointerType === 'mouse') return
  const { along, across } = dragDistance(event, pointer)
  if (!pointer.axis && Math.max(Math.abs(along), Math.abs(across)) >= 8) {
    pointer.axis = Math.abs(along) > Math.abs(across) ? 'page' : 'scroll'
    if (pointer.axis === 'page') (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId)
  }
  if (pointer.axis !== 'page' || reduceMotion.matches || !settings.value.animation) return
  const hasPage = groups.value[groupIndex.value + dragStep(along)]
  dragOffset.value = along * (hasPage ? 1 : .25)
}

function pointerEnd(event: PointerEvent) {
  const start = pointer
  if (!start || event.pointerId !== start.id) return
  clearDrag(true)
  if ((event.target as HTMLElement).closest('button') || window.getSelection()?.toString()) return
  const vertical = direction.value === 'vertical'
  const { along, across } = dragDistance(event, start)
  if (settings.value.alwaysFullscreen) void enterFullscreen()
  if (zoomed.value) {
    // 放大后：拖动只移动画面，点两侧不翻页，点中间照常显示或收起菜单。
    if (Math.max(Math.abs(along), Math.abs(across)) >= 12) return
    const bounds = stage.value!.getBoundingClientRect()
    const fraction = strip.value || vertical
      ? (event.clientY - bounds.top) / bounds.height : (event.clientX - bounds.left) / bounds.width
    if (strip.value ? fraction >= .25 && fraction <= .75 : fraction >= .27 && fraction <= .73) switchChrome()
    return
  }
  if (Math.max(Math.abs(along), Math.abs(across)) >= 12 || start.axis) {
    if (strip.value || !settings.value.gestures || start.axis === 'scroll' || Math.abs(along) <= Math.abs(across)) return
    const step = dragStep(along)
    if (event.pointerType === 'mouse') {
      if (Math.abs(along) >= 45) turn(step)
    } else if (swipeTurnsPage(along, performance.now() - start.started, vertical ? innerHeight : innerWidth)) {
      if (groups.value[groupIndex.value + step]) dragSettling.value = false
      turn(step)
    }
    return
  }
  if (strip.value) {
    const bounds = (event.currentTarget as HTMLElement).getBoundingClientRect()
    const fraction = (event.clientY - bounds.top) / bounds.height
    if (fraction < .25) scrollStrip(-1)
    else if (fraction > .75) scrollStrip(1)
    else switchChrome()
    return
  }
  const fraction = vertical ? event.clientY / innerHeight : event.clientX / innerWidth
  const sign = direction.value === 'rtl' ? -1 : 1
  if (fraction >= .27 && fraction <= .73) switchChrome()
  else turn((fraction < .27 ? -1 : 1) * sign)
}

function keyboard(event: KeyboardEvent) {
  const target = event.target
  if (!ready.value || event.altKey || event.ctrlKey || event.metaKey
      || (target instanceof Element && target.closest('input, select, textarea, [contenteditable]'))) return
  const key = event.key.toLowerCase()
  if (key === 'escape') { if (panel.value) panel.value = undefined; else if (!fullscreen.value) switchChrome(); return }
  if (key === 'f') { event.preventDefault(); void toggleFullscreen(); return }
  const shortcut = ({ m: switchChrome, s: () => openPanel('settings'), t: external ? undefined : () => openPanel('thumbs'), h: () => openPanel('help') })[key]
  if (shortcut) { event.preventDefault(); shortcut(); return }
  if (panel.value) return
  if (key === ' ' || key === 'enter') {
    if (event.repeat || (target instanceof Element && target.closest('button, a[href], summary'))) return
    event.preventDefault()
    switchChrome()
    return
  }
  const step = keyStep(event.key, direction.value)
  if (step) {
    event.preventDefault()
    if (strip.value) scrollStrip(step)
    else turn(step)
    return
  }
  if (key === 'home' || key === 'end') { event.preventDefault(); choose(key === 'home' ? 1 : total.value); return }
  if (key === 'd') setSetting('layout', layouts[(layouts.indexOf(settings.value.layout) + 1) % layouts.length])
  if (key === 'c') {
    if (strip.value) setSetting('stripZoom', settings.value.stripZoom === 'width' ? 'original' : 'width')
    else setSetting('zoom', zooms[(zooms.indexOf(settings.value.zoom) + 1) % zooms.length])
  }
  if (strip.value && key === 'p') setSetting('margin', nextStripMargin(settings.value.margin))
  if (strip.value && key === 'n') setSetting('gap', nextStripGap(settings.value.gap))
  const desired = 'lrvw'.indexOf(key)
  if (key.length === 1 && desired >= 0) setSetting('direction', directions[desired])
}

onMounted(() => {
  window.addEventListener('keydown', keyboard)
  window.addEventListener('resize', viewportChanged)
  window.addEventListener('pagehide', pageHidden)
  window.addEventListener('pageshow', restoreSession)
  window.addEventListener('online', retryProgress)
  document.addEventListener('visibilitychange', visibilityChanged)
  document.addEventListener('fullscreenchange', fullscreenChanged)
  void load()
})
onBeforeUnmount(() => {
  void flushProgress()
  controller.abort()
  endSession()
  clearTimeout(noticeTimer)
  cancelAnimationFrame(scrollFrame)
  window.removeEventListener('keydown', keyboard)
  window.removeEventListener('resize', viewportChanged)
  window.removeEventListener('pagehide', pageHidden)
  window.removeEventListener('pageshow', restoreSession)
  window.removeEventListener('online', retryProgress)
  document.removeEventListener('visibilitychange', visibilityChanged)
  document.removeEventListener('fullscreenchange', fullscreenChanged)
  if (stage.value && document.fullscreenElement === stage.value) void document.exitFullscreen().catch(() => {})
  document.title = previousTitle
})
</script>

<template>
  <main ref="stage" class="comic-reader" :data-skin="settings.skin" :data-bg="settings.background"
    :data-direction="direction" :data-layout="pageLayout" :data-current="ready ? page : undefined"
    :class="{ 'reader-motion': settings.animation }" @touchmove="blockPageZoom">
    <div v-if="!ready" class="reader-status">
      <p :role="failure ? 'alert' : 'status'">{{ failure || t('readerLoading') }}</p>
      <button @click="closeReader">{{ t('readerBack') }}</button>
      <button v-if="failure" @click="load">{{ t('readerRetry') }}</button>
    </div>
    <template v-else>
      <div ref="scrollArea" class="reader-stage" :class="{ 'reader-strip': strip, 'reader-swipe-settling': dragSettling, 'reader-zoomed': zoomed }" :data-zoom="zoom"
        :style="{ '--strip-margin': settings.margin + '%', '--strip-gap': settings.gap + 'px',
          '--reader-drag-x': (direction === 'vertical' ? 0 : dragOffset) + 'px',
          '--reader-drag-y': (direction === 'vertical' ? dragOffset : 0) + 'px', ...zoomStyle }"
        @touchstart="touchStart" @touchmove="touchMove" @touchend="touchEnd" @touchcancel="touchEnd"
        @scroll.passive="onScroll" @pointerdown="pointerStart" @pointermove="pointerMove" @pointerup="pointerEnd" @pointercancel="clearDrag(true)" @lostpointercapture.self="clearDrag(true)">
        <ReaderImage v-for="item in displayPages" :key="item.number" :page="item" :src="address(item)"
          :active="active.includes(item.number)" :lazy="strip" :measure="external"
          @state="state => pageStates.set(item.number, state)"
          @landscape="landscapePages.add(item.number)"
          :class="{ 'reader-preload': !strip && !active.includes(item.number), 'spread-half': !strip && current.length === 2,
            'cover-slot': !strip && pageLayout === 'spread' && page === 1 && active.includes(item.number) && !isLandscape(item) }"
          :style="!strip ? { order: direction === 'rtl' ? -item.number : item.number } : undefined" />
      </div>
      <ReaderChrome v-if="shown" :skin="settings.skin" :title="title" :subtitle="listTitle || book?.seriesTitle || ''"
        :page="page" :total="total" :percent="percent" :rtl="direction === 'rtl'" :incognito="incognito"
        :chapters="chapters" :pinned="pinned.has(page)" :can-pin="pinsLoaded" :pin-pending="pinPending"
        :source-label="sourceLabel" :next-chapter="external && page === total && !!next"
        :fullscreen="fullscreen" :admin="!!admin" :actions="!external && (!!previous || !!next || (!publication?.frameOnly && (!!admin || canDownload(currentUser))))" :layout="settings.layout" :strip="strip" @close="closeReader" @pin="togglePin"
        @panel="openPanel" @jump="choose" @fullscreen="toggleFullscreen" @turn="turn" @layout="selectPagedLayout"
        @strip="toggleStrip" @next-chapter="nextChapter" />
      <div v-else class="reader-hairline" :dir="direction === 'rtl' ? 'rtl' : 'ltr'">
        <span>{{ percent }}%</span><i :style="{ width: percent + '%' }" />
      </div>
      <ReaderPanel v-if="panel" :panel="panel" :settings="settings" :direction="direction" :temporary-direction="!!seriesDirection"
        :page="page" :total="total" :batch="thumbBatch" :frame-only="!!publication?.frameOnly" :list-id="listId"
        :download="canDownload(currentUser)" :admin="!!admin" :previous="!!previous" :next="!!next"
        :external="external" :thumbnail="number => library?.thumbnail(number) ?? ''" @close="panel = undefined" @setting="setSetting"
        @batch="thumbBatch = $event" @jump="choose($event); panel = undefined" @download="downloadPage"
        @cover="setCover" @book="adjacentBook" />
      <p v-if="message" class="reader-toast" role="status">{{ message }}</p>
    </template>
  </main>
</template>
