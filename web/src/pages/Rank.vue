<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { useRoute } from 'vue-router'
import { bookThumbnail, getBook, listBooks, type Book } from '../api/books'
import { ApiError, describeApiError } from '../api/client'
import {
  displayTitles,
  ratingsMovers,
  ratingsRefresh,
  ratingsRefreshStatus,
  ratingsWithState,
  type BookRating,
  type DisplayTitles,
  type MoverItem,
  type RatingsRefreshLast,
  type RatingsRefreshStatus,
} from '../api/ext'
import { listLibraries } from '../api/libraries'
import CoverImage from '../components/catalog/CoverImage.vue'
import { t } from '../i18n'
import { bookRouteFrom, bookTitle } from '../lib/catalog'
import {
  deltaMap,
  deltaText,
  freshness,
  hasTodayFlow,
  isNewEntry,
  isTodayDate,
  refreshProgress,
  relativeDayLabel,
  snapshotHintDates,
} from '../lib/rank-flow'
import {
  groupRankBooks,
  hasRead,
  lastReadTime,
  ratingGroups,
  sortedRatingGroups,
  toRankWork,
  workKey,
  type RankWork,
  type RatingField,
  type RatingGroup,
} from '../lib/rank-works'
import { currentUser } from '../router'

const boards = {
  eh: 'scoreEh',
  dl: 'scoreDl',
  sales: 'scoreSales',
  flow: 'rankFlow',
  mine: 'rankMine',
} as const
const fields = { eh: 'eh', dl: 'dl', sales: 'dl_count' } as const
const filters = { all: 'rankAll', unread: 'rankUnread', read: 'rankRead' } as const
const flowRanges = [
  { value: 1, label: '今天' },
  { value: 7, label: '7 天' },
  { value: 30, label: '30 天' },
] as const
type Board = keyof typeof boards
type ReadFilter = keyof typeof filters
type FlowRange = 1 | 7 | 30
type FlowDir = 'up' | 'down'

type FlowHighWork = RankWork<Book> & { eh: number; since: string | null }
type FlowMoverWork = RankWork<Book> & {
  eh: number
  was: number | null
  delta: number | null
  since: string | null
}
type FlowFreshWork = RankWork<Book> & { ba: number; dayLabel: string }

const pageSize = 40
const bookBatchSize = 100
const pollMs = 3000

const route = useRoute()
const rankBookRoute = (id: string) => bookRouteFrom(id, route.fullPath)
const board = computed<Board>(() => {
  const { by } = route.query
  return by === 'dl' || by === 'sales' || by === 'flow' || by === 'mine' ? by : 'eh'
})
const ascending = computed(() => route.query.order === 'asc')
const readFilter = computed<ReadFilter>(() => {
  const value = route.query.read ?? (route.query.unread === '1' ? 'unread' : 'all')
  return value === 'unread' || value === 'read' ? value : 'all'
})
const appliedFilter = computed(() =>
  board.value === 'mine' || board.value === 'flow' ? 'all' : readFilter.value,
)
const flowRange = computed<FlowRange>(() => {
  const n = Number(route.query.range)
  return n === 1 || n === 30 ? n : 7
})
const flowDir = computed<FlowDir>(() => (route.query.dir === 'down' ? 'down' : 'up'))
const rangeLabel = computed(() => (flowRange.value === 1 ? '今天' : `${flowRange.value} 天`))
const isAdmin = computed(() => Boolean(currentUser.value?.roles.includes('ADMIN')))

function destination(by = board.value, asc = ascending.value, read = readFilter.value) {
  if (by === 'flow') {
    return {
      name: 'rank',
      query: {
        by: 'flow',
        range: flowRange.value === 7 ? undefined : String(flowRange.value),
        dir: flowDir.value === 'down' ? 'down' : undefined,
      },
    }
  }
  return {
    name: 'rank',
    query: { by, order: asc ? 'asc' : 'desc', read: read === 'all' ? undefined : read },
  }
}

function flowDestination(range = flowRange.value, dir = flowDir.value) {
  return {
    name: 'rank',
    query: {
      by: 'flow',
      range: String(range),
      dir,
    },
  }
}

const rows = shallowRef<RankWork<Book>[]>([])
const loading = ref(false)
const hasMore = ref(false)
const emptyBoard = ref(false)
const scraperOffline = ref(false)
const error = ref<unknown>()
const nextPage = ref<HTMLElement>()
const titles = shallowRef<DisplayTitles>({ books: {}, series: {} })
const ehDeltaMap = shallowRef<Map<string, number>>(new Map())
const scoreMap = shallowRef<Record<string, BookRating>>({})

const refreshStatus = ref<RatingsRefreshStatus | null>(null)
const refreshSubmitting = ref(false)
const manualRefreshPending = ref(false)
const doneBanner = ref<RatingsRefreshLast | null>(null)

const flowHistoryDays = ref(7)
const flowFirstDay = ref<string | null>(null)
const flowNewHigh = shallowRef<FlowHighWork[]>([])
const flowMovers = shallowRef<FlowMoverWork[]>([])
const flowFresh = shallowRef<FlowFreshWork[]>([])
const expandNewHigh = ref(false)
const expandFresh = ref(false)

function refreshFailed(status: RatingsRefreshStatus): boolean {
  return status.failed ?? Boolean(status.last_error)
}

function refreshActive(status: RatingsRefreshStatus): boolean {
  return status.running || (status.forced && !refreshFailed(status))
}

const isRefreshing = computed(() => !!refreshStatus.value && refreshActive(refreshStatus.value))
const freshInfo = computed(() => freshness(refreshStatus.value?.newest_fetch_at))
const progressRatio = computed(() => refreshProgress(refreshStatus.value))
const refreshDoneCount = computed(() => {
  const galleries = refreshStatus.value?.galleries
  const due = refreshStatus.value?.due
  if (galleries == null || due == null) return 0
  return Math.max(0, Math.min(galleries, galleries - due))
})
const showFlowDot = computed(() => hasTodayFlow(refreshStatus.value))
const snapHint = computed(() => snapshotHintDates(flowFirstDay.value))

const request = new AbortController()
const signal = request.signal
let pollTimer: ReturnType<typeof setInterval> | null = null

function stopPolling() {
  if (pollTimer !== null) {
    clearInterval(pollTimer)
    pollTimer = null
  }
}

onBeforeUnmount(() => {
  stopPolling()
  request.abort()
})

void displayTitles(signal).then(value => { if (!signal.aborted) titles.value = value }).catch(() => {})

const dateFormat = new Intl.DateTimeFormat('zh-CN', { dateStyle: 'medium' })
const numberFormat = new Intl.NumberFormat('zh-CN')
const metric = (work: RankWork<Book>) => {
  if (board.value === 'mine') return dateFormat.format(lastReadTime(work))
  if (board.value === 'flow') return ''
  const score = work.rating[fields[board.value]]!
  return board.value === 'sales' ? numberFormat.format(score) : score.toFixed(2)
}

function rowDeltaText(work: RankWork<Book>): string {
  if (board.value !== 'eh') return ''
  let best: number | undefined
  for (const book of work.books) {
    const d = ehDeltaMap.value.get(book.id)
    if (d != null && (best == null || Math.abs(d) > Math.abs(best))) best = d
  }
  return deltaText(best)
}

function rowDeltaValue(work: RankWork<Book>): number {
  let best = 0
  for (const book of work.books) {
    const d = ehDeltaMap.value.get(book.id)
    if (d != null && Math.abs(d) > Math.abs(best)) best = d
  }
  return best
}

function rowIsNew(work: RankWork<Book>): boolean {
  if (board.value !== 'eh') return false
  const now = Date.now()
  return work.books.some(book => isNewEntry(scoreMap.value[book.id]?.ba, now, 7))
}

const emptyMessage = computed(() =>
  board.value === 'mine'
    ? 'rankMineEmpty'
    : emptyBoard.value || appliedFilter.value === 'all'
      ? 'rankExternalEmpty'
      : 'rankFilterEmpty',
)

const bookCache = new Map<string, Promise<Book | undefined>>()
function loadBook(id: string) {
  const existing = bookCache.get(id)
  if (existing) return existing
  const pending = getBook(id, signal).catch(cause => {
    bookCache.delete(id)
    if (!signal.aborted && !(cause instanceof ApiError && [403, 404].includes(cause.status))) throw cause
    return undefined
  })
  bookCache.set(id, pending)
  return pending
}

async function* catalogPages(libraries: Set<string>, completed = false) {
  const query = new URLSearchParams({ size: String(bookBatchSize), deleted: 'false' })
  for (const id of libraries) query.append('library_id', id)
  if (completed) {
    query.set('read_status', 'READ')
    query.set('sort', 'readProgress.readDate,desc')
  }
  for (let page = 0; !signal.aborted; page++) {
    query.set('page', String(page))
    const result = await listBooks(query, signal)
    yield result.content.filter(book => libraries.has(book.libraryId) && !book.deleted)
    if (!result.content.length || page + 1 >= result.totalPages) break
  }
}

let sources: ReturnType<typeof loadSources> | undefined
async function loadSources() {
  const [libraries, ratingRes] = await Promise.all([
    listLibraries(signal),
    ratingsWithState(signal),
  ])
  const { scores, online, configured } = ratingRes
  const usable = new Set(libraries.filter(library => !library.unavailable).map(library => library.id))
  let eligible: Set<string> | undefined
  if (usable.size > 0 && usable.size < libraries.length && Object.keys(scores).length) {
    // 评分接口未过滤目录失联的书库。重排前只保留可用版本的分值。
    eligible = new Set()
    for await (const books of catalogPages(usable)) {
      for (const book of books) {
        if (!Object.hasOwn(scores, book.id)) continue
        eligible.add(book.id)
        bookCache.set(book.id, Promise.resolve(book))
      }
    }
  }
  return { usable, scores, eligible, online, configured }
}

type Sources = Awaited<ReturnType<typeof loadSources>>
let history: Promise<RankWork<Book>[]> | undefined
async function completedWorks({ usable, scores }: Sources) {
  const completed: Book[] = []
  for await (const books of catalogPages(usable, true)) {
    for (const book of books) {
      if (!book.readProgress?.completed) continue
      completed.push(book)
      bookCache.set(book.id, Promise.resolve(book))
    }
  }
  return groupRankBooks(completed, scores).filter(work => lastReadTime(work) > 0)
}

function startPolling() {
  if (pollTimer !== null) return
  pollTimer = setInterval(() => {
    void pollRefreshStatus()
  }, pollMs)
}

async function handleRefreshFinished(status: RatingsRefreshStatus) {
  sources = undefined
  bookCache.clear()
  reload.value++
  if (manualRefreshPending.value) {
    manualRefreshPending.value = false
    if (status.last) doneBanner.value = status.last
  }
}

async function pollRefreshStatus() {
  if (signal.aborted) return
  try {
    const status = await ratingsRefreshStatus(signal)
    if (signal.aborted) return
    refreshStatus.value = status
    if (!status.running && status.forced && refreshFailed(status)) {
      stopPolling()
      manualRefreshPending.value = false
    } else if (!status.running && !status.forced) {
      stopPolling()
      await handleRefreshFinished(status)
    }
  } catch {
    stopPolling()
    refreshStatus.value = null
    manualRefreshPending.value = false
  }
}

async function loadRefreshStatus() {
  try {
    const status = await ratingsRefreshStatus(signal)
    if (signal.aborted) return
    refreshStatus.value = status
    if (refreshActive(status)) startPolling()
  } catch {
    if (!signal.aborted) refreshStatus.value = null
  }
}

async function startRefresh() {
  if (!isAdmin.value || isRefreshing.value || refreshSubmitting.value) return
  refreshSubmitting.value = true
  manualRefreshPending.value = true
  doneBanner.value = null
  try {
    const status = await ratingsRefresh()
    if (signal.aborted) return
    refreshStatus.value = status
    if (refreshActive(status)) {
      startPolling()
    } else {
      stopPolling()
      await handleRefreshFinished(status)
    }
  } catch {
    manualRefreshPending.value = false
  } finally {
    refreshSubmitting.value = false
  }
}

interface Ranking {
  groups: { key: string; ids: string[] }[]
  sources: Sources
  filter: ReadFilter
  field?: RatingField
  cursor: number
}
let current: Ranking | undefined

async function hydrateGroup(group: RatingGroup, data: Sources) {
  const books: Book[] = []
  for (let index = 0; index < group.ids.length; index += 8) {
    const versions = await Promise.all(group.ids.slice(index, index + 8).map(loadBook))
    books.push(
      ...versions.filter((book): book is Book => !!book && !book.deleted && data.usable.has(book.libraryId)),
    )
  }
  return toRankWork(group.key, books, data.scores)
}

async function hydrateMoverWorks<T>(
  items: MoverItem[],
  data: Sources,
  known: Map<string, RatingGroup>,
  maxCount: number,
  isCurrent: () => boolean,
  build: (work: RankWork<Book>, item: MoverItem) => T,
): Promise<T[]> {
  const seenKeys = new Set<string>()
  const entries: { group: RatingGroup; item: MoverItem }[] = []
  for (const item of items) {
    if (data.eligible && !data.eligible.has(item.book_id)) continue
    const key = workKey(item.book_id, data.scores)
    if (seenKeys.has(key)) continue
    seenKeys.add(key)
    const group = known.get(key) ?? { key, ids: [item.book_id], rating: { eh: item.eh } }
    entries.push({ group, item })
  }
  const out: T[] = []
  for (let i = 0; i < entries.length && out.length < maxCount; i += 8) {
    const batch = entries.slice(i, i + 8)
    const works = await Promise.all(batch.map(entry => hydrateGroup(entry.group, data)))
    if (!isCurrent()) return out
    for (let j = 0; j < works.length && out.length < maxCount; j++) {
      const work = works[j]
      if (!work) continue
      out.push(build(work, batch[j]!.item))
    }
  }
  return out
}

async function loadFlow(data: Sources, isCurrent: () => boolean) {
  flowNewHigh.value = []
  flowMovers.value = []
  flowFresh.value = []
  const [newRes, dirRes] = await Promise.all([
    ratingsMovers({ days: flowRange.value, dir: 'new', limit: 100 }, signal).catch(() => undefined),
    ratingsMovers({ days: flowRange.value, dir: flowDir.value, limit: 50 }, signal).catch(() => undefined),
  ])
  if (!isCurrent()) return

  const historyDays = newRes?.history_days ?? dirRes?.history_days ?? refreshStatus.value?.history_days ?? 0
  flowHistoryDays.value = historyDays
  flowFirstDay.value = newRes?.first_day ?? dirRes?.first_day ?? null

  const known = new Map(ratingGroups(data.scores, data.eligible).map(group => [group.key, group]))

  if (historyDays >= 2) {
    const highItems = (newRes?.items ?? []).filter(item => item.eh >= 4.5)
    const [highWorks, moverWorks] = await Promise.all([
      hydrateMoverWorks(highItems, data, known, 60, isCurrent, (work, item) => ({
        ...work,
        eh: item.eh,
        since: item.since,
      })),
      hydrateMoverWorks(dirRes?.items ?? [], data, known, 20, isCurrent, (work, item) => ({
        ...work,
        eh: item.eh,
        was: item.was,
        delta: item.delta,
        since: item.since,
      })),
    ])
    if (!isCurrent()) return
    flowNewHigh.value = highWorks
    flowMovers.value = moverWorks
  }

  const now = Date.now()
  const freshEntries = ratingGroups(data.scores, data.eligible)
    .map(group => {
      let maxBa = 0
      for (const id of group.ids) {
        const ba = data.scores[id]?.ba
        if (ba != null && Number.isFinite(ba) && ba > maxBa) maxBa = ba
      }
      return { group, ba: maxBa }
    })
    .filter(entry => isNewEntry(entry.ba, now, flowRange.value))
    .sort(
      (a, b) =>
        b.ba - a.ba ||
        (b.group.rating.eh ?? 0) - (a.group.rating.eh ?? 0) ||
        a.group.key.localeCompare(b.group.key),
    )

  const freshWorks: FlowFreshWork[] = []
  for (let i = 0; i < freshEntries.length && freshWorks.length < 100; i += 8) {
    const batch = freshEntries.slice(i, i + 8)
    const works = await Promise.all(batch.map(entry => hydrateGroup(entry.group, data)))
    if (!isCurrent()) return
    for (let j = 0; j < works.length; j++) {
      const work = works[j]
      if (!work) continue
      const ba = batch[j]!.ba
      freshWorks.push({ ...work, ba, dayLabel: relativeDayLabel(ba, now) })
    }
  }
  if (!isCurrent()) return
  flowFresh.value = freshWorks
}

async function loadMore() {
  const ranking = current
  if (!ranking || loading.value || !hasMore.value) return
  const { groups, sources: { scores, usable }, filter, field } = ranking
  loading.value = true
  error.value = undefined
  try {
    const added: RankWork<Book>[] = []
    let cursor = ranking.cursor
    while (added.length < pageSize && cursor < groups.length) {
      const batch = groups.slice(cursor, cursor + Math.min(8, pageSize - added.length))
      const works = await Promise.all(batch.map(async ({ key, ids }) => {
        const books: Book[] = []
        for (let index = 0; index < ids.length; index += 8) {
          const versions = await Promise.all(ids.slice(index, index + 8).map(loadBook))
          books.push(...versions.filter((book): book is Book => !!book && !book.deleted && usable.has(book.libraryId)))
        }
        return toRankWork(key, books, scores)
      }))
      if (current !== ranking || signal.aborted) return
      cursor += batch.length
      for (const work of works) {
        if (!work || (field && work.rating[field] == null)) continue
        const read = work.books.some(hasRead)
        if (filter === 'all' || (filter === 'read') === read) added.push(work)
      }
    }
    rows.value = [...rows.value, ...added]
    ranking.cursor = cursor
    hasMore.value = cursor < groups.length
  } catch (cause) {
    if (current === ranking && !signal.aborted) error.value = cause
  } finally {
    if (current === ranking) loading.value = false
  }
}

const reload = ref(0)
watch([board, flowRange], () => {
  expandNewHigh.value = false
  expandFresh.value = false
})

watch([board, ascending, appliedFilter, flowRange, flowDir, reload], async ([by, asc, filter], _, onCleanup) => {
  let active = true
  onCleanup(() => { active = false })
  current = undefined
  rows.value = []
  flowNewHigh.value = []
  flowMovers.value = []
  flowFresh.value = []
  loading.value = true
  hasMore.value = false
  emptyBoard.value = false
  scraperOffline.value = false
  error.value = undefined
  try {
    const data = await (sources ??= loadSources().catch(cause => {
      sources = undefined
      throw cause
    }))
    if (!active) return
    scoreMap.value = data.scores

    if (!data.online) {
      refreshStatus.value = null
      stopPolling()
      if (by !== 'mine' && data.configured) {
        scraperOffline.value = true
        return
      }
    } else if (!refreshStatus.value) {
      void loadRefreshStatus()
    }

    if (by === 'flow') {
      if (!data.online || !data.usable.size) {
        emptyBoard.value = true
        return
      }
      await loadFlow(data, () => active && !signal.aborted)
      return
    }

    let groups: Ranking['groups'] = []
    const field = by === 'mine' ? undefined : fields[by]
    if (data.usable.size && field) {
      if (by === 'eh' && data.online) {
        const moversRes = await ratingsMovers({ days: 7, dir: 'all', limit: 500 }, signal).catch(() => undefined)
        if (!active) return
        ehDeltaMap.value = moversRes?.items ? deltaMap(moversRes.items) : new Map()
      } else {
        ehDeltaMap.value = new Map()
      }
      groups = sortedRatingGroups(data.scores, field, asc, data.eligible)
    } else if (data.usable.size) {
      ehDeltaMap.value = new Map()
      const completed = await (history ??= completedWorks(data).catch(cause => {
        history = undefined
        throw cause
      }))
      if (!active) return
      const editions = new Map(ratingGroups(data.scores, data.eligible).map(group => [group.key, group.ids]))
      // 每组首次出现的位置就是最近一次读完的位置。沿用后端排序以保留亚秒精度。
      groups = (asc ? [...completed].reverse() : completed)
        .map(work => ({
          key: work.key,
          ids: [...new Set([...work.books.map(book => book.id), ...(editions.get(work.key) ?? [])])],
        }))
    }
    current = { groups, sources: data, filter, field, cursor: 0 }
    hasMore.value = groups.length > 0
    emptyBoard.value = !hasMore.value
  } catch (cause) {
    if (active) error.value = cause
  } finally {
    if (active) loading.value = false
  }
  if (active && by !== 'flow') void loadMore()
}, { immediate: true })

watch(nextPage, (element, _, onCleanup) => {
  if (!element || typeof IntersectionObserver === 'undefined') return
  const observer = new IntersectionObserver(([entry]) => {
    if (entry?.isIntersecting && !error.value) void loadMore()
  }, { rootMargin: '120px' })
  observer.observe(element)
  onCleanup(() => observer.disconnect())
})

function retry() {
  if (scraperOffline.value) sources = undefined
  if (current) void loadMore()
  else reload.value++
}
</script>

<template>
  <section class="ranking">
    <header class="rk-head">
      <div class="rk-head__row">
        <h1>{{ t('rank') }}</h1>
        <div
          v-if="refreshStatus"
          :class="['rk-fresh', { 'is-old': !isRefreshing && freshInfo.old, 'is-run': isRefreshing }]"
        >
          <span class="rk-fresh__dot" />
          <span v-if="isRefreshing">
            正在刷新
            <span v-if="refreshStatus.galleries != null && refreshStatus.due != null" class="rk-fresh__n">
              {{ refreshDoneCount.toLocaleString('en-US') }} / {{ refreshStatus.galleries.toLocaleString('en-US') }}
            </span>
          </span>
          <span
            v-else-if="refreshStatus.forced && refreshFailed(refreshStatus)"
            class="rk-fresh__err"
            :title="refreshStatus.last_error ?? undefined"
          >
            刷新没完成：E 站暂时连不上，后台会自动重试
          </span>
          <span v-else>
            E 站评分 · {{ freshInfo.text }} 更新
            <template v-if="refreshStatus.galleries != null">
              · <span class="rk-fresh__n">{{ refreshStatus.galleries.toLocaleString('en-US') }}</span> 部
            </template>
          </span>
          <button
            v-if="isAdmin"
            type="button"
            :disabled="isRefreshing || refreshSubmitting"
            title="立即重拉所有已绑定本子的 E 站评分（几分钟，可以继续浏览）"
            @click="startRefresh"
          >
            <span class="rk-fresh__ic">↻</span>{{ isRefreshing ? t('rankRefreshingBtn') : t('rankRefreshBtn') }}
          </button>
        </div>
      </div>
      <span
        v-if="isRefreshing && refreshStatus?.galleries != null && refreshStatus?.due != null"
        class="rk-prog"
        :style="{ width: `${(progressRatio * 100).toFixed(1)}%` }"
      />
    </header>

    <div v-if="doneBanner" class="rk-done-note">
      <span>
        刷新完成：<b>{{ doneBanner.changed }} 部</b>评分有变化，<b>{{ doneBanner.new_high }} 部</b>新晋高分
      </span>
      <RouterLink :to="{ name: 'rank', query: { by: 'flow' } }" @click="doneBanner = null">
        {{ t('rankRefreshDoneBtn') }} →
      </RouterLink>
      <button type="button" class="rk-done-note__x" aria-label="关闭" @click="doneBanner = null">✕</button>
    </div>

    <nav class="boards" :aria-label="t('rankSource')">
      <RouterLink v-for="(label, by) in boards" :key="by" :to="destination(by)"
        :aria-current="board === by ? 'true' : undefined">
        {{ t(label) }}<span v-if="by === 'flow' && showFlowDot && board !== 'flow'" class="rk-tab-dot" title="今天有新变化" />
      </RouterLink>
    </nav>

    <div v-if="board === 'flow'" class="filters">
      <nav :aria-label="t('rankFlowRange')">
        <RouterLink
          v-for="r in flowRanges"
          :key="r.value"
          :to="flowDestination(r.value, flowDir)"
          :aria-current="flowRange === r.value ? 'true' : undefined"
        >{{ r.label }}</RouterLink>
      </nav>
    </div>
    <div v-else class="filters">
      <nav :aria-label="t('rankOrder')">
        <RouterLink :to="destination(board, false)" :aria-current="!ascending ? 'true' : undefined">
          {{ t(board === 'mine' ? 'rankRecentFirst' : 'rankDescending') }}
        </RouterLink>
        <RouterLink :to="destination(board, true)" :aria-current="ascending ? 'true' : undefined">
          {{ t(board === 'mine' ? 'rankOldestFirst' : 'rankAscending') }}
        </RouterLink>
      </nav>
      <nav v-if="board !== 'mine'" :aria-label="t('rankReadFilter')">
        <RouterLink v-for="(label, filter) in filters" :key="filter" :to="destination(board, ascending, filter)"
          :aria-current="readFilter === filter ? 'true' : undefined">{{ t(label) }}</RouterLink>
      </nav>
    </div>

    <div v-if="scraperOffline" class="notice empty" role="status">
      <p>{{ t('extMatchOfflineTitle') }}</p>
      <button type="button" @click="retry">{{ t('rankRetry') }}</button>
    </div>
    <template v-else-if="board === 'flow'">
      <div v-if="error" class="notice" role="alert">
        <p>{{ describeApiError(error) }}</p>
        <button type="button" @click="retry">{{ t('rankRetry') }}</button>
      </div>
      <p v-else-if="emptyBoard" class="notice empty" role="status">{{ t('rankExternalEmpty') }}</p>
      <p v-else-if="loading && !flowNewHigh.length && !flowMovers.length && !flowFresh.length" class="notice" role="status">{{ t('loading') }}</p>
      <template v-else>
        <div v-if="flowHistoryDays < 2" class="fl-sec">
          <div class="fl-empty">
            <b>评分快照从 {{ snapHint.start }} 开始记。</b><br>
            涨跌要和前一天比，最早明天（{{ snapHint.tomorrow }}）凌晨自动刷新后才会有；“7 天”要等到 {{ snapHint.week }} 左右才完整。<br>
            现在可以先看下面的新进榜。
          </div>
        </div>
        <template v-else>
          <section class="fl-sec">
            <div class="fl-h">
              <h2>{{ t('rankFlowNewHigh') }}</h2>
              <p>{{ rangeLabel }}里才有人评分、一出来就到 4.5 以上</p>
              <button
                v-if="flowNewHigh.length > 6"
                type="button"
                class="fl-more"
                @click="expandNewHigh = !expandNewHigh"
              >
                {{ expandNewHigh ? '收起' : `全部 ${flowNewHigh.length} 部 →` }}
              </button>
            </div>
            <p v-if="!flowNewHigh.length" class="fl-empty-inline">{{ rangeLabel }}内暂时没有新晋高分作品。</p>
            <ol v-else-if="expandNewHigh" role="list">
              <li v-for="(work, index) in flowNewHigh" :key="work.key">
                <span class="position" aria-hidden="true">{{ index + 1 }}</span>
                <RouterLink class="cover" :to="rankBookRoute(work.book.id)" tabindex="-1" aria-hidden="true">
                  <CoverImage :src="work.book.media.status === 'READY' ? bookThumbnail(work.book.id) : undefined" :unread="!work.book.readProgress" :eager="index < 5" />
                </RouterLink>
                <div class="work">
                  <RouterLink class="title" :to="rankBookRoute(work.book.id)">
                    <span v-if="index < 2 && isTodayDate(work.since)" class="rk-chip">今天</span>{{ bookTitle(work.book, titles) }}
                  </RouterLink>
                </div>
                <div class="metric-col">
                  <strong class="metric">{{ work.eh.toFixed(2) }}</strong>
                  <small class="rk-sub-note">{{ t('rankFlowNewHigh') }}</small>
                </div>
              </li>
            </ol>
            <div v-else class="fl-shelf">
              <RouterLink
                v-for="(item, index) in flowNewHigh.slice(0, 6)"
                :key="item.key"
                :to="rankBookRoute(item.book.id)"
                class="fl-card"
              >
                <div class="fl-card__cv">
                  <CoverImage :src="item.book.media.status === 'READY' ? bookThumbnail(item.book.id) : undefined" :unread="!item.book.readProgress" :eager="index < 3" />
                  <span class="fl-card__score">{{ item.eh.toFixed(2) }}</span>
                  <span v-if="index < 2 && isTodayDate(item.since)" class="fl-card__tag">今天</span>
                </div>
                <b :title="bookTitle(item.book, titles)">{{ bookTitle(item.book, titles) }}</b>
              </RouterLink>
            </div>
          </section>

          <section class="fl-sec">
            <div class="fl-h">
              <h2>{{ flowDir === 'up' ? t('rankFlowRising') : t('rankFlowFalling') }}</h2>
              <p>和 {{ rangeLabel }}前比</p>
              <nav class="fl-dir" :aria-label="t('rankFlowDir')">
                <RouterLink :to="flowDestination(flowRange, 'up')" :aria-current="flowDir === 'up' ? 'true' : undefined">{{ t('rankFlowUp') }}</RouterLink>
                <RouterLink :to="flowDestination(flowRange, 'down')" :aria-current="flowDir === 'down' ? 'true' : undefined">{{ t('rankFlowDown') }}</RouterLink>
              </nav>
            </div>
            <p v-if="!flowMovers.length" class="fl-empty-inline">{{ rangeLabel }}内暂时没有评分{{ flowDir === 'up' ? '上升' : '下降' }}记录。</p>
            <ol v-else role="list">
              <li v-for="(work, index) in flowMovers" :key="work.key">
                <span class="position" aria-hidden="true">{{ index + 1 }}</span>
                <RouterLink class="cover" :to="rankBookRoute(work.book.id)" tabindex="-1" aria-hidden="true">
                  <CoverImage :src="work.book.media.status === 'READY' ? bookThumbnail(work.book.id) : undefined" :unread="!work.book.readProgress" :eager="index < 5" />
                </RouterLink>
                <div class="work">
                  <RouterLink class="title" :to="rankBookRoute(work.book.id)">{{ bookTitle(work.book, titles) }}</RouterLink>
                  <div v-if="work.books.length > 1" class="versions" role="group" :aria-label="t('rankVersions')">
                    <RouterLink v-for="book in work.books.slice(1)" :key="book.id" :to="rankBookRoute(book.id)">
                      {{ bookTitle(book, titles) }}
                    </RouterLink>
                  </div>
                </div>
                <div class="metric-col">
                  <strong class="metric">{{ work.eh.toFixed(2) }}</strong>
                  <span v-if="work.delta != null && deltaText(work.delta, 0)" :class="['rk-d', work.delta > 0 ? 'is-up' : 'is-dn']">{{ deltaText(work.delta, 0) }}</span>
                  <span v-if="work.was != null" class="rk-was">原 {{ work.was.toFixed(2) }}</span>
                </div>
              </li>
            </ol>
          </section>
        </template>

        <section class="fl-sec">
          <div class="fl-h">
            <h2>{{ t('rankFlowFresh') }}</h2>
            <p>{{ flowHistoryDays < 2 ? '最近刚配上 E 站、第一次进榜的书' : `${rangeLabel}里刚配上 E 站、第一次进榜的书` }}</p>
            <button
              v-if="flowFresh.length > 4"
              type="button"
              class="fl-more"
              @click="expandFresh = !expandFresh"
            >
              {{ expandFresh ? '收起' : `全部 ${flowFresh.length} 部 →` }}
            </button>
          </div>
          <p v-if="!flowFresh.length" class="fl-empty-inline">{{ rangeLabel }}内没有新绑定 E 站的书。</p>
          <ol v-else role="list">
            <li v-for="(work, index) in expandFresh ? flowFresh : flowFresh.slice(0, 4)" :key="work.key">
              <span class="position" aria-hidden="true">{{ index + 1 }}</span>
              <RouterLink class="cover" :to="rankBookRoute(work.book.id)" tabindex="-1" aria-hidden="true">
                <CoverImage :src="work.book.media.status === 'READY' ? bookThumbnail(work.book.id) : undefined" :unread="!work.book.readProgress" :eager="index < 4" />
              </RouterLink>
              <div class="work">
                <RouterLink class="title" :to="rankBookRoute(work.book.id)">
                  <span class="rk-chip is-ink">{{ work.dayLabel }}</span>{{ bookTitle(work.book, titles) }}
                </RouterLink>
                <div v-if="work.books.length > 1" class="versions" role="group" :aria-label="t('rankVersions')">
                  <RouterLink v-for="book in work.books.slice(1)" :key="book.id" :to="rankBookRoute(book.id)">
                    {{ bookTitle(book, titles) }}
                  </RouterLink>
                </div>
              </div>
              <div class="metric-col">
                <strong class="metric">{{ work.rating.eh != null ? work.rating.eh.toFixed(2) : '—' }}</strong>
                <small class="rk-sub-note">{{ t('rankFirstIn') }}</small>
              </div>
            </li>
          </ol>
        </section>
      </template>
    </template>

    <template v-else>
      <ol v-if="rows.length" role="list" :aria-label="t('rankResults')">
        <li v-for="(work, index) in rows" :key="work.key">
          <span class="position" aria-hidden="true">{{ index + 1 }}</span>
          <RouterLink class="cover" :to="rankBookRoute(work.book.id)" tabindex="-1" aria-hidden="true">
            <CoverImage :src="work.book.media.status === 'READY' ? bookThumbnail(work.book.id) : undefined" :unread="!work.book.readProgress" :eager="index < 5" />
          </RouterLink>
          <div class="work">
            <RouterLink class="title" :to="rankBookRoute(work.book.id)">
              <span v-if="rowIsNew(work)" class="rk-chip">新进榜</span>{{ bookTitle(work.book, titles) }}
            </RouterLink>
            <p class="meta rank-book-details">
              <template v-if="work.book.metadata.authors.length">
                {{ [...new Set(work.book.metadata.authors.map(author => author.name))].join('、') }} ·
              </template>
              {{ t('pagesCount', { count: work.book.media.pagesCount }) }} ·
              {{ t(work.book.readProgress?.completed ? 'rankRead' : work.book.readProgress ? 'reading' : 'rankUnread') }}
            </p>
            <div v-if="work.books.length > 1" class="versions" role="group" :aria-label="t('rankVersions')">
              <RouterLink v-for="book in work.books.slice(1)" :key="book.id" :to="rankBookRoute(book.id)">
                {{ bookTitle(book, titles) }}
              </RouterLink>
            </div>
          </div>
          <div class="metric-col">
            <strong class="metric">{{ metric(work) }}</strong>
            <span v-if="rowDeltaText(work)" :class="['rk-d', rowDeltaValue(work) > 0 ? 'is-up' : 'is-dn']" title="近 7 天">{{ rowDeltaText(work) }}</span>
          </div>
        </li>
      </ol>
      <div v-if="error" class="notice" role="alert">
        <p>{{ describeApiError(error) }}</p>
        <button type="button" @click="retry">{{ t('rankRetry') }}</button>
      </div>
      <p v-else-if="loading" class="notice" role="status">{{ t('loading') }}</p>
      <div v-else-if="hasMore" ref="nextPage" class="notice">
        <button type="button" @click="loadMore">{{ t('rankLoadMore') }}</button>
      </div>
      <p v-else-if="!rows.length" class="notice empty" role="status">{{ t(emptyMessage) }}</p>
    </template>
  </section>
</template>

<style scoped>
.ranking {
  --rk-down: #7f9bb8;
  max-width: 960px;
  margin-inline: auto;
  padding-block: 24px 56px;
  container-type: inline-size;
}
:global([data-theme="paper"]) .ranking {
  --rk-down: #3d6488;
}
.rk-head { position: relative; margin-bottom: 16px; }
.rk-head__row { display: flex; flex-wrap: wrap; align-items: flex-end; justify-content: space-between; gap: 10px 16px; }
h1 { margin: 0; font: 700 clamp(30px, 6cqw, 52px) var(--serif); }
.rk-fresh { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 10px; color: var(--dim); font-size: 13px; }
.rk-fresh__dot { width: 7px; height: 7px; border-radius: 50%; background: var(--ok); flex: none; }
.rk-fresh.is-old .rk-fresh__dot { background: var(--hanko); }
.rk-fresh.is-run .rk-fresh__dot { background: var(--ink); animation: rk-pulse 1s infinite; }
@keyframes rk-pulse { 50% { opacity: .25; } }
.rk-fresh__n { color: var(--text); font-family: var(--mono); }
.rk-fresh__err { color: var(--hanko); }
.rk-fresh button {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 5px 11px;
  border: var(--btn-w) solid var(--ink);
  border-radius: var(--btn-radius);
  background: var(--raised);
  color: var(--text);
  font-size: 13px;
}
.rk-fresh button:hover:not([disabled]) { background: var(--ink); color: var(--paper); }
.rk-fresh button[disabled] { opacity: .7; cursor: default; }
.rk-fresh__ic { display: inline-block; font-family: var(--mono); }
.rk-fresh.is-run .rk-fresh__ic { animation: rk-spin 1.2s linear infinite; }
@keyframes rk-spin { to { transform: rotate(360deg); } }
.rk-prog {
  position: absolute;
  left: 0;
  bottom: -6px;
  height: 3px;
  background: var(--hanko);
  transition: width .4s;
}
.rk-done-note {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px 12px;
  margin-bottom: 14px;
  padding: 8px 12px;
  border: 2px solid var(--hanko);
  background: var(--raised);
  font-size: 13px;
}
.rk-done-note b { color: var(--hanko); }
.rk-done-note a { margin-inline-start: auto; font-weight: 700; white-space: nowrap; }
.rk-done-note__x { border: 0; background: none; padding: 0 4px; color: var(--dim); }

.boards, .filters, .filters nav, .fl-dir { display: flex; flex-wrap: wrap; }
.boards { gap: 2px 10px; border-block: 1px solid var(--ink); }
.boards a { position: relative; padding: 12px 10px 10px; border-bottom: 3px solid transparent; font-weight: 700; white-space: nowrap; }
.boards a[aria-current=true] { border-color: var(--hanko); color: var(--hanko); }
.rk-tab-dot { position: absolute; top: 8px; right: 2px; width: 6px; height: 6px; border-radius: 50%; background: var(--hanko); }
.filters { gap: 8px 18px; margin-block: 14px 18px; }
.filters nav, .fl-dir { gap: 4px; }
.filters a, .fl-dir a, button {
  padding: 6px 10px;
  border: 1px solid var(--line);
  border-radius: var(--btn-radius);
  color: var(--dim);
}
.filters a[aria-current=true], .fl-dir a[aria-current=true] {
  border-color: var(--ink);
  background: var(--raised-2);
  color: var(--text);
}
a:hover { color: var(--hanko); }
ol { border-top: 1px solid var(--line); list-style: none; padding: 0; margin: 0; }
li {
  display: grid;
  grid-template-columns: 2.6rem 56px minmax(0, 1fr) auto;
  align-items: center;
  gap: 14px;
  padding-block: calc(10px + (var(--row-y) - 16px) / 2);
  border-bottom: 1px solid var(--line);
}
.position { font: 25px var(--serif); color: var(--hanko); text-align: center; }
.title { font: 700 19px var(--serif); overflow-wrap: anywhere; }
.versions { display: flex; flex-wrap: wrap; gap: 4px 12px; margin-top: 4px; color: var(--dim); font-size: 13px; overflow-wrap: anywhere; }
.versions a { text-decoration: underline; text-underline-offset: 3px; }
.metric-col { display: flex; flex-direction: column; align-items: flex-end; gap: 2px; }
.metric { font: 700 16px var(--mono); text-align: end; color: var(--hanko); }
.rk-d { font: 700 12px var(--mono); white-space: nowrap; }
.rk-d.is-up { color: var(--hanko); }
.rk-d.is-dn { color: var(--rk-down); }
.rk-was { font: 11px var(--mono); color: var(--dim); white-space: nowrap; }
.rk-sub-note { font: 11px var(--mono); color: var(--dim); white-space: nowrap; }
.rk-chip {
  display: inline-block;
  padding: 0 5px;
  margin-right: 6px;
  border: 1px solid var(--hanko);
  color: var(--hanko);
  font: 600 11px/1.5 var(--sans);
  vertical-align: 1px;
  white-space: nowrap;
}
.rk-chip.is-ink { border-color: var(--ink); color: var(--text); }

.fl-sec { margin-bottom: 28px; }
.fl-h { display: flex; flex-wrap: wrap; align-items: baseline; gap: 6px 12px; margin-bottom: 10px; }
.fl-h h2 { margin: 0; font: 700 20px var(--serif); }
.fl-h p { margin: 0; color: var(--dim); font-size: 13px; }
.fl-dir, .fl-more { margin-inline-start: auto; }
.fl-more { background: var(--raised); color: var(--dim); font-size: 13px; }
.fl-shelf { display: grid; grid-template-columns: repeat(6, minmax(0, 1fr)); gap: 12px; }
.fl-card { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
.fl-card__cv { position: relative; border: 1px solid var(--ink); background: var(--raised-2); }
.fl-card__score {
  position: absolute;
  left: 0;
  bottom: 0;
  padding: 2px 6px;
  background: var(--ink);
  color: var(--paper);
  font: 700 13px var(--mono);
}
.fl-card__tag {
  position: absolute;
  right: 0;
  top: 0;
  padding: 1px 6px;
  background: var(--hanko);
  color: var(--on-hanko);
  font-size: 11px;
}
.fl-card b {
  font-size: 13px;
  line-height: 1.35;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
  overflow-wrap: anywhere;
}
.fl-empty { padding: 18px 16px; border: 1px dashed var(--line); background: var(--raised); color: var(--dim); line-height: 1.7; font-size: 14px; }
.fl-empty b { color: var(--text); }
.fl-empty-inline { color: var(--dim); padding-block: 10px; font-size: 14px; }

.notice { padding-block: 16px; color: var(--dim); }
.empty { padding: 22px 16px; border: 1px solid var(--line); background: var(--raised); }
.rank-book-details { margin-block: 3px 0; overflow-wrap: anywhere; }

@container (max-width: 640px) {
  .fl-shelf { display: flex; overflow-x: auto; gap: 10px; scrollbar-width: none; padding-bottom: 4px; }
  .fl-card { flex: 0 0 116px; }
}
@container (max-width: 480px) {
  .boards { gap: 0 4px; }
  .boards a { padding-inline: 5px; font-size: 13px; }
  .filters a, .fl-dir a { font-size: 13px; }
  li { grid-template-columns: 1.65rem 42px minmax(0, 1fr) auto; gap: 8px; }
  .position { font-size: 19px; }
  .title { font-size: 16px; }
  .metric { font-size: 12px; }
}
</style>
