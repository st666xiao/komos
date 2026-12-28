<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { bookThumbnail, countLibraryBooks, fullPage, getBook, listBooks, onDeck, pageThumbnail, type Book } from '../api/books'
import { describeApiError } from '../api/client'
import { getAuthorDetail, getCircleDetail, listAuthors, listCircles, type AuthorDetail, type CircleDetail } from '../api/creators'
import { listTags } from '../api/discovery'
import { displayTitles, ratings, ratingsMovers, type BookRating, type DisplayTitles } from '../api/ext'
import { getHomeArt, getHomeFinished, getHomeFollowing, type HomeArtItem, type HomeArtResponse, type HomeFinishedResponse, type HomeFollowingResponse } from '../api/home'
import { listLibraries, type Library } from '../api/libraries'
import { listPins, type PinnedPage } from '../api/personal'
import { listSeries, type Series } from '../api/series'
import CoverImage from '../components/catalog/CoverImage.vue'
import { bookArrival } from '../lib/wall-arrivals'
import BookStrip from '../components/home/BookStrip.vue'
import HomeHero from '../components/home/HomeHero.vue'
import { t } from '../i18n'
import { authorRoute, bookRoute, bookTitle, circleRoute, libraryBooksRoute, libraryRoute, seriesRoute, seriesTitle } from '../lib/catalog'
import {
  clientSettingsState,
  effectiveHomeShowFinished,
  effectiveHomeShowFollowing,
  landingPrefs,
  libraryPrefs,
} from '../lib/client-settings'
import { dailyOrder, issueDate } from '../lib/daily'
import { scheduleDailyArtWarmup } from '../lib/daily-art'
import {
  formatFinishedDate,
  formatFollowingBadge,
  formatFollowingRange,
  formatRelativeDay,
} from '../lib/g7a'
import { artBadgeKey, formatLocalDay, selectArtPoolItems } from '../lib/home-art'
import {
  buildHeroSlides,
  buildTodayPicks,
  extractBookMaker,
  formatMastheadSay,
  formatRelativeTime,
  formatVersionBadge,
  groupArrivalsByDay,
} from '../lib/home-today'
import { landingRoute, pinnedLibraries } from '../lib/library-prefs'
import { detectBookSpread } from '../lib/page-spread'
import { sortedRatingGroups, toRankWork, workKey, type RankWork } from '../lib/rank-works'
import { deltaText } from '../lib/rank-flow'
import { roomPreferences } from '../lib/room-preferences'
import { currentUser } from '../router'

const date = ref(new Date())
const day = computed(() => issueDate(date.value))
const dateLabel = computed(() => new Intl.DateTimeFormat('zh-CN', { dateStyle: 'full' }).format(date.value))
const issue = computed(() => day.value - issueDate(new Date(date.value.getFullYear(), 0, 1)) + 1)
const controller = new AbortController()
const { signal } = controller

const loading = ref(true)
const error = ref('')
const libraries = ref<Library[]>([])
const libraryBookCounts = ref<Record<string, number>>({})
const series = ref<Series[]>([])
const books = ref<Book[]>([])
const booksTotal = ref(0)
const unreadBooks = ref<Book[]>([])
const readBooks = ref<Book[]>([])
const progress = ref<Book[]>([])
const progressTotal = ref(0)
const deck = ref<Book[]>([])
const tags = ref<string[]>([])
const tagCounts = ref<Record<string, number>>({})
const pins = ref<PinnedPage[]>([])
const titles = ref<DisplayTitles>({ books: {}, series: {} })
const scores = ref<Record<string, BookRating>>({})
const rankSource = ref<'eh' | 'dl' | 'dl_count' | 'flow'>('eh')
const rankBusy = ref(false)
const rankedWorks = ref<{ work: RankWork<Book>; score: string; delta?: string }[]>([])
const expandedRankWork = ref<string>()
const tagBooks = ref<Book[]>([])
const selectedTag = ref('')
const following = ref<HomeFollowingResponse>({ total: 0, days: 30, items: [] })
const finished = ref<HomeFinishedResponse>({ total: 0, days: 30, items: [] })
const homeArt = ref<HomeArtResponse>({ lead: null, pool: [] })
const extraBooks = ref<Record<string, Book>>({})
const spreadPairs = ref<Record<string, [number, number]>>({})
const pickIndex = ref(0)
const makerSpot = ref<{
  kind: 'author' | 'circle'
  name: string
  total: number
  unread: number
  coverIds: string[]
} | null>(null)

let clock: number | undefined
let stopWarmup: (() => void) | undefined

const dayStr = computed(() => formatLocalDay(date.value))
const rankedTags = computed(() => dailyOrder(tags.value, day.value, currentUser.value?.id ?? '', 'tags', tag => tag).slice(0, 6))
const activeTag = computed(() => rankedTags.value.includes(selectedTag.value) ? selectedTag.value : rankedTags.value[0])
const pinOrder = computed(() => dailyOrder(pins.value, day.value, currentUser.value?.id ?? '', 'pins', pin => pin.bookId + ':' + pin.page))
const displayedPins = computed(() => pinOrder.value.slice(0, 4))
const featuredPin = computed(() => pinOrder.value[0])
const canStreamPage = computed(() => Boolean(currentUser.value?.roles.includes('PAGE_STREAMING')))
const artPoolItems = computed(() => selectArtPoolItems(homeArt.value.pool, displayedPins.value, 4))

const bookMap = computed(() => {
  const map = new Map<string, Book>()
  for (const list of [books.value, unreadBooks.value, readBooks.value, progress.value, deck.value, Object.values(extraBooks.value)]) {
    for (const book of list) {
      if (!book.deleted) map.set(book.id, book)
    }
  }
  return map
})

const heroSlides = computed(() => {
  const slides = buildHeroSlides({
    pins: pinOrder.value,
    artLead: homeArt.value.lead,
    artPool: homeArt.value.pool,
    fallbackBooks: dailyOrder(books.value, day.value, currentUser.value?.id ?? '', 'pick', b => b.id),
    bookMap: bookMap.value,
    canStreamPage: canStreamPage.value,
    max: 4,
  })
  return slides.map(slide => {
    const pair = spreadPairs.value[slide.bookId]
    if (pair && slide.sourceType !== 'pin' && slide.kind !== 'wide') {
      return { ...slide, pairPages: pair }
    }
    return slide
  })
})

const continueBooks = computed(() => {
  const combined = new Map([...progress.value, ...deck.value].map(book => [book.id, book]))
  return [...combined.values()].filter(book => !book.deleted && book.media.status === 'READY').slice(0, 3)
})

const unfinishedTotal = computed(() => Math.max(progressTotal.value, continueBooks.value.length))

const newThisWeekCount = computed(() => {
  const cutoff = date.value.getTime() - 7 * 86_400_000
  return books.value.filter(b => new Date(b.created).getTime() >= cutoff).length
})

const mastheadSay = computed(() => formatMastheadSay(newThisWeekCount.value, unfinishedTotal.value, booksTotal.value))

const pickCandidates = computed(() => {
  const pool = unreadBooks.value.length ? unreadBooks.value : books.value
  return buildTodayPicks({
    unreadBooks: pool,
    readBooks: [...readBooks.value, ...progress.value],
    ratings: scores.value,
    titles: titles.value,
    now: date.value.getTime(),
    daySeed: day.value,
    excludeBookId: featuredPin.value?.bookId,
    max: 8,
  })
})

const currentPick = computed(() => {
  if (!pickCandidates.value.length) return undefined
  return pickCandidates.value[pickIndex.value % pickCandidates.value.length]
})

function nextPick() {
  if (pickCandidates.value.length > 1) {
    pickIndex.value = (pickIndex.value + 1) % pickCandidates.value.length
  }
}

const arrivalGroups = computed(() => groupArrivalsByDay(books.value, date.value.getTime(), 40, booksTotal.value))

const rankSources = computed(() => {
  const base = ([
    { key: 'eh', label: 'scoreEh' }, { key: 'dl', label: 'scoreDl' }, { key: 'dl_count', label: 'scoreSales' },
  ] as const).filter(source => Object.values(scores.value).some(score => Number.isFinite(score[source.key])))
  return base.some(source => source.key === 'eh')
    ? [...base, { key: 'flow', label: 'rankFlowShort' } as const]
    : base
})
const activeRank = computed(() => rankSources.value.find(source => source.key === rankSource.value)?.key ?? rankSources.value[0]?.key)

const visibleLibraries = computed(() =>
  clientSettingsState.ready.value
    ? pinnedLibraries(libraries.value, libraryPrefs.value)
    : libraries.value,
)
const pinnedFilterIds = computed<string[] | undefined>(() => {
  if (!clientSettingsState.ready.value) return undefined
  const all = clientSettingsState.libraries.value
  const pinned = pinnedLibraries(all, libraryPrefs.value)
  if (!all.length || pinned.length === all.length) return undefined
  return pinned.map(lib => lib.id)
})

function homeSeriesTitle(seriesId: string, fallback: string) {
  return titles.value.series[seriesId]?.zh?.trim() || fallback
}

function homeBookTitle(bookId: string, fallback: string) {
  return titles.value.books[bookId]?.zh?.trim() || fallback
}

function bookQuery(size: number) {
  return new URLSearchParams({ size: String(size), deleted: 'false', media_status: 'READY', sort: 'createdDate,desc' })
}

function resumePage(book: Book) {
  return Math.max(1, book.readProgress?.page ?? 1)
}

function resumeLabel(book: Book) {
  const number = book.metadata.number || book.number
  return book.media.pagesCount > 0
    ? t('resume', { number, page: resumePage(book), total: book.media.pagesCount })
    : t('startVolume', { number })
}

function pinLabel(pin: PinnedPage) {
  return t(pin.isColor ? 'pinnedColor' : 'pinnedPage', { page: pin.page })
}

function artLabel(item: Pick<HomeArtItem, 'kind' | 'isColor' | 'page'>) {
  return t(artBadgeKey(item), { page: item.page })
}

function libraryCover(id: string) {
  const match = books.value.find(book => book.libraryId === id)
  return match ? bookThumbnail(match.id) : undefined
}

function showError(cause: unknown) {
  if (!signal.aborted) error.value = describeApiError(cause)
}

async function ensureBookLoaded(bookId: string) {
  if (bookMap.value.has(bookId) || signal.aborted) return
  try {
    const book = await getBook(bookId, signal)
    if (!signal.aborted && !book.deleted) {
      extraBooks.value = { ...extraBooks.value, [bookId]: book }
    }
  } catch (cause) {
    if (!signal.aborted) showError(cause)
  }
}

async function loadLibraryCounts(libs: Library[]) {
  const pending = libs.filter(l => !l.unavailable)
  let cursor = 0
  const workers = Array.from({ length: Math.min(6, pending.length) }, async () => {
    while (cursor < pending.length && !signal.aborted) {
      const lib = pending[cursor++]!
      try {
        const count = await countLibraryBooks(lib.id, signal)
        if (!signal.aborted) {
          libraryBookCounts.value = { ...libraryBookCounts.value, [lib.id]: count }
        }
      } catch {
        // 个别库统计失败不影响首页展示
      }
    }
  })
  await Promise.allSettled(workers)
}

async function loadMakerSpotlight() {
  try {
    const query = new URLSearchParams({ size: '40', sort: 'booksCount,desc' })
    const [authorsRes, circlesRes] = await Promise.allSettled([
      listAuthors(query, signal),
      listCircles(query, signal),
    ])
    if (signal.aborted) return

    type CandidateMaker = { kind: 'author' | 'circle'; name: string; count: number }
    const candidates: CandidateMaker[] = []
    if (authorsRes.status === 'fulfilled') {
      for (const a of authorsRes.value.content) {
        if (a.booksCount >= 2) candidates.push({ kind: 'author', name: a.name, count: a.booksCount })
      }
    }
    if (circlesRes.status === 'fulfilled') {
      for (const c of circlesRes.value.content) {
        if (c.booksCount >= 2) candidates.push({ kind: 'circle', name: c.name, count: c.booksCount })
      }
    }
    if (!candidates.length) {
      makerSpot.value = null
      return
    }
    const ordered = dailyOrder(candidates, day.value, currentUser.value?.id ?? '', 'maker', m => `${m.kind}:${m.name}`)
    const picked = ordered[0]!
    const detail: AuthorDetail | CircleDetail = picked.kind === 'author'
      ? await getAuthorDetail(picked.name, undefined, signal)
      : await getCircleDetail(picked.name, undefined, signal)
    if (signal.aborted) return
    makerSpot.value = {
      kind: picked.kind,
      name: detail.name,
      total: detail.booksCount,
      unread: detail.unreadBooksCount,
      coverIds: detail.coverBookIds.slice(0, 3),
    }
  } catch {
    // 专栏为增强板块，失败时静默隐藏
  }
}

onMounted(async () => {
  clock = window.setInterval(() => { date.value = new Date() }, 30_000)
  const newSeries = new URLSearchParams({ size: '8', deleted: 'false', sort: 'createdDate,desc' })
  const running = bookQuery(6)
  running.set('read_status', 'IN_PROGRESS')
  running.set('sort', 'readProgress.readDate,desc')
  // 停在最后几页（多半是版权页）的书不占「接着读」；「没读完」的总数仍照实算。
  const unfinished = new URLSearchParams(running)
  unfinished.set('size', '1')
  running.set('credits_as_read', 'true')

  const unreadQ = bookQuery(32)
  unreadQ.set('read_status', 'UNREAD')
  const readQ = bookQuery(20)
  readQ.set('read_status', 'READ')
  readQ.set('sort', 'readProgress.readDate,desc')

  await Promise.allSettled([
    listLibraries(signal).then(value => {
      libraries.value = value
      void loadLibraryCounts(value)
    }).catch(showError),
    listSeries(newSeries, signal).then(value => { series.value = value.content }).catch(showError),
    listBooks(bookQuery(40), signal).then(value => {
      books.value = value.content.filter(book => !book.deleted)
      booksTotal.value = value.totalElements
    }).catch(showError),
    listBooks(unreadQ, signal).then(value => { unreadBooks.value = value.content.filter(b => !b.deleted) }).catch(() => {}),
    listBooks(readQ, signal).then(value => { readBooks.value = value.content.filter(b => !b.deleted) }).catch(() => {}),
    listBooks(running, signal).then(value => { progress.value = value.content }).catch(showError),
    listBooks(unfinished, signal).then(value => { progressTotal.value = value.totalElements }).catch(() => {}),
    onDeck(signal).then(value => { deck.value = value.content }).catch(showError),
    listTags(signal).then(value => { tags.value = value }).catch(showError),
    listPins(signal).then(value => { pins.value = value }).catch(showError),
    displayTitles(signal).then(value => { titles.value = value }).catch(showError),
    ratings(signal).then(value => { scores.value = value }).catch(showError),
    loadMakerSpotlight(),
  ])
  if (!signal.aborted) loading.value = false
})

watch(day, () => {
  selectedTag.value = ''
  pickIndex.value = 0
})

watch(rankedTags, list => {
  for (const tag of list) {
    if (tagCounts.value[tag] !== undefined) continue
    const q = new URLSearchParams({ size: '1', deleted: 'false', media_status: 'READY', tag })
    void listBooks(q, signal).then(res => {
      if (!signal.aborted) {
        tagCounts.value = { ...tagCounts.value, [tag]: res.totalElements }
      }
    }).catch(() => {})
  }
}, { immediate: true })

watch(activeTag, async (tag, _, onCleanup) => {
  tagBooks.value = []
  if (!tag) return
  const request = new AbortController()
  onCleanup(() => request.abort())
  const query = bookQuery(6)
  query.set('tag', tag)
  try {
    const result = await listBooks(query, request.signal)
    if (!request.signal.aborted) tagBooks.value = result.content.filter(book => !book.deleted)
  } catch (cause) {
    if (!request.signal.aborted) showError(cause)
  }
})

watch([pins, homeArt], ([pinList, art]) => {
  const ids = new Set<string>()
  for (const p of pinList.slice(0, 4)) ids.add(p.bookId)
  if (art.lead) ids.add(art.lead.bookId)
  for (const item of art.pool.slice(0, 6)) ids.add(item.bookId)
  for (const id of ids) void ensureBookLoaded(id)
}, { immediate: true })

// 对首条非宽幅、非收藏头条做相邻竖版彩页拼跨页检测（不批量扫全部候选以免挤占出图队列）
watch(
  () => heroSlides.value[0]?.bookId,
  async (bookId, _, onCleanup) => {
    const slide = heroSlides.value[0]
    if (!bookId || !slide || slide.sourceType === 'pin' || slide.kind === 'wide' || spreadPairs.value[bookId]) return
    const req = new AbortController()
    onCleanup(() => req.abort())
    const knownColor = new Set<number>()
    if (homeArt.value.lead?.bookId === bookId && homeArt.value.lead.isColor) {
      knownColor.add(homeArt.value.lead.page)
    }
    for (const item of homeArt.value.pool) {
      if (item.bookId === bookId && item.isColor) knownColor.add(item.page)
    }
    const stamp = String(slide.book.fileLastModified || slide.book.created || '')
    const result = await detectBookSpread(bookId, stamp, knownColor, req.signal)
    if (!req.signal.aborted && result?.isPair && result.pages.length === 2) {
      spreadPairs.value = {
        ...spreadPairs.value,
        [bookId]: [result.pages[0]!, result.pages[1]!],
      }
    }
  },
  { immediate: true },
)

watch(dayStr, async (value, _, onCleanup) => {
  const request = new AbortController()
  onCleanup(() => request.abort())
  try {
    const res = await getHomeArt({ day: value, limit: 12 }, request.signal)
    if (!request.signal.aborted) homeArt.value = res
  } catch (cause) {
    if (!request.signal.aborted) showError(cause)
  }
}, { immediate: true })

watch(activeRank, async (source, _, onCleanup) => {
  if (!source) {
    rankedWorks.value = []
    rankBusy.value = false
    return
  }
  rankBusy.value = true
  const request = new AbortController()
  onCleanup(() => request.abort())
  const entries: { key: string; ids: string[]; score: string; delta?: string }[] = []
  if (source === 'flow') {
    const res = await ratingsMovers({ days: 7, dir: 'up', limit: 20 }, request.signal).catch(() => undefined)
    if (request.signal.aborted) return
    if (!res || res.history_days < 2 || !res.items.length) {
      rankBusy.value = false
      rankedWorks.value = []
      return
    }
    const groups = new Map(sortedRatingGroups(scores.value, 'eh', false).map(group => [group.key, group.ids]))
    for (const item of res.items) {
      const key = workKey(item.book_id, scores.value)
      if (entries.some(entry => entry.key === key)) continue
      entries.push({
        key,
        ids: [item.book_id, ...(groups.get(key) ?? []).filter(id => id !== item.book_id)],
        score: item.eh.toFixed(2),
        delta: deltaText(item.delta, 0) || undefined,
      })
      if (entries.length >= 8) break
    }
  } else {
    for (const group of sortedRatingGroups(scores.value, source, false).slice(0, 6)) {
      const score = group.rating[source]
      if (typeof score === 'number') entries.push({ key: group.key, ids: group.ids, score: String(score) })
    }
  }
  const resolved = await Promise.all(
    entries.map(async entry => {
      const results = await Promise.allSettled(
        entry.ids.slice(0, 4).map(id => getBook(id, request.signal)),
      )
      const members = results.flatMap(r => (r.status === 'fulfilled' && !r.value.deleted ? [r.value] : []))
      const work = toRankWork(entry.key, members, scores.value)
      return work ? { work, score: entry.score, delta: entry.delta } : null
    }),
  )
  if (!request.signal.aborted) {
    rankBusy.value = false
    rankedWorks.value = resolved.filter((x): x is { work: RankWork<Book>; score: string; delta: string | undefined } => Boolean(x))
  }
})

watch(
  [() => clientSettingsState.ready.value, pinnedFilterIds, effectiveHomeShowFollowing, effectiveHomeShowFinished],
  async ([ready, libIds, showFollow, showFin], _, onCleanup) => {
    if (!ready) return
    if (libIds && libIds.length === 0) {
      following.value = { total: 0, days: 30, items: [] }
      finished.value = { total: 0, days: 30, items: [] }
      return
    }
    const request = new AbortController()
    onCleanup(() => request.abort())
    const jobs: Promise<void>[] = []
    if (showFollow) {
      jobs.push(
        getHomeFollowing({ days: 30, limit: 12, libraryId: libIds }, request.signal)
          .then(res => { if (!request.signal.aborted) following.value = res })
          .catch(cause => { if (!request.signal.aborted) showError(cause) }),
      )
    } else {
      following.value = { total: 0, days: 30, items: [] }
    }
    if (showFin) {
      jobs.push(
        getHomeFinished({ days: 30, limit: 6, libraryId: libIds }, request.signal)
          .then(res => { if (!request.signal.aborted) finished.value = res })
          .catch(cause => { if (!request.signal.aborted) showError(cause) }),
      )
    } else {
      finished.value = { total: 0, days: 30, items: [] }
    }
    await Promise.allSettled(jobs)
  },
  { immediate: true },
)

watch(
  [loading, currentUser, () => roomPreferences.dailyArtCoversOnly.value, pins, homeArt, books],
  ([isLoading, user, coversOnly, pinList, art, bookList]) => {
    if (isLoading || !user || (!pinList.length && !art.pool.length && !bookList.length)) return
    stopWarmup?.()
    const bookTitles = Object.fromEntries(
      Object.entries(titles.value.books).map(([id, v]) => [id, v.zh]),
    )
    stopWarmup = scheduleDailyArtWarmup({
      user,
      coversOnly,
      pins: pinList,
      artPool: art.lead ? [art.lead, ...art.pool] : art.pool,
      coverBooks: bookList.slice(0, 6),
      bookTitles,
      pageUrl: (id, p) => (canStreamPage.value ? `${fullPage(id, p)}?contentNegotiation=false` : pageThumbnail(id, p)),
      coverUrl: id => bookThumbnail(id),
    })
  },
)

onBeforeUnmount(() => {
  controller.abort()
  stopWarmup?.()
  window.clearInterval(clock)
})
</script>

<template>
  <div class="edition">
    <header class="mast">
      <h1>{{ t('today') }}</h1>
      <div class="issue">
        <b>{{ t('issue', { number: issue }) }}</b>
        <time>{{ dateLabel }}</time>
      </div>
      <p v-if="mastheadSay" class="mast-say">{{ mastheadSay }}</p>
    </header>
    <p v-if="error" role="alert" class="notice">{{ error }}</p>

    <section class="library" aria-labelledby="library-title">
      <header class="library-head">
        <h2 id="library-title">{{ t('browseCatalog') }}</h2>
        <nav class="quick" aria-label="书库快捷入口">
          <RouterLink :to="libraryRoute()">{{ t('allLibraries') }}<span aria-hidden="true"> ↗</span></RouterLink>
          <RouterLink :to="{ name: 'collections' }">{{ t('collections') }}</RouterLink>
          <RouterLink :to="{ name: 'rank' }">{{ t('homeQuickRank') }}</RouterLink>
          <RouterLink :to="{ name: 'sieve' }">{{ t('homeQuickSieve') }}</RouterLink>
          <RouterLink :to="{ name: 'hidden' }">{{ t('homeQuickShelf') }}</RouterLink>
        </nav>
      </header>
      <div v-if="visibleLibraries.length" class="lib-list">
        <RouterLink v-for="library in visibleLibraries" :key="library.id" class="lib-card" :to="landingRoute(library.id, landingPrefs[library.id])">
          <CoverImage class="little-cover" :src="libraryCover(library.id)" />
          <span>
            <b>{{ library.name }}</b>
            <small v-if="library.unavailable">{{ t('unavailableLibrary') }}</small>
            <small v-else-if="libraryBookCounts[library.id] !== undefined">
              {{ t('bookCount', { count: libraryBookCounts[library.id]!.toLocaleString() }) }}
            </small>
          </span>
          <span class="arrow" aria-hidden="true">↗</span>
        </RouterLink>
      </div>
      <div v-else-if="!loading && libraries.length" class="lib-empty-pinned">
        <div>
          <b>{{ t('homeNoPinnedTitle') }}</b>
          <p class="meta">{{ t('homeNoPinnedHelp') }}</p>
        </div>
        <RouterLink class="home-go-pin" :to="{ name: 'me', params: { section: 'display' } }">{{ t('homeGoPin') }}</RouterLink>
      </div>
      <p v-else class="notice" role="status">{{ t(loading ? 'loading' : 'emptyLibraries') }}</p>
    </section>

    <div class="first">
      <HomeHero :slides="heroSlides" :titles="titles" :loading="loading" />
      <div class="rail">
        <section class="continue" aria-labelledby="continue-title">
          <div class="rail-head">
            <h2 id="continue-title">{{ t('keepReading') }}</h2>
            <RouterLink
              v-if="unfinishedTotal > 0"
              class="rail-more"
              :to="{ ...libraryBooksRoute('all'), query: { read: 'IN_PROGRESS' } }"
            >
              {{ t('homeContinueUnfinished', { count: unfinishedTotal }) }}
            </RouterLink>
          </div>
          <div v-if="continueBooks.length" class="continue-list">
            <article v-for="(book, index) in continueBooks" :key="book.id" class="continue-item">
              <CoverImage class="little-cover" :src="bookThumbnail(book.id)" :eager="index === 0"
                :new-since="bookArrival(book)" small-ribbon />
              <div>
                <b>{{ bookTitle(book, titles) }}</b>
                <small v-if="book.readProgress?.readDate" class="continue-ago">
                  {{ formatRelativeTime(book.readProgress.readDate, date.getTime()) }}
                </small>
                <progress v-if="book.readProgress && book.media.pagesCount" :value="resumePage(book)" :max="book.media.pagesCount"
                  :aria-label="resumeLabel(book)" />
                <RouterLink class="resume" :class="{ primary: index === 0 }" :to="bookRoute(book.id, resumePage(book))">
                  {{ resumeLabel(book) }}
                </RouterLink>
              </div>
            </article>
          </div>
          <p v-else class="notice">{{ t(loading ? 'loading' : 'nothingToResume') }}</p>
        </section>

        <section class="tobira" aria-labelledby="pick-title">
          <div class="rail-head">
            <div>
              <span class="kicker">{{ t('foreword') }}</span>
              <h2 id="pick-title">{{ t('pick') }}</h2>
            </div>
            <button
              v-if="pickCandidates.length > 1"
              type="button"
              class="pick-swap"
              @click="nextPick"
            >
              {{ t('homePickChange') }}
            </button>
          </div>
          <template v-if="currentPick">
            <RouterLink class="pick" :to="bookRoute(currentPick.book.id)">
              <CoverImage class="pick-cover" :src="bookThumbnail(currentPick.book.id)"
                :unread="!currentPick.book.readProgress" :new-since="bookArrival(currentPick.book)" small-ribbon />
              <span>
                <b>{{ bookTitle(currentPick.book, titles) }}</b>
                <small v-if="currentPick.metaLine" class="pick-meta">{{ currentPick.metaLine }}</small>
                <small>{{ t('openBook') }} →</small>
              </span>
            </RouterLink>
            <p v-if="currentPick.reason" class="pick-why">{{ currentPick.reason }}</p>
          </template>
          <p v-else class="notice">{{ t(loading ? 'loading' : 'emptyBooks') }}</p>
        </section>
      </div>
    </div>

    <section v-if="effectiveHomeShowFollowing && following.items.length" class="block g7-following" aria-labelledby="following-title">
      <header class="section-head">
        <h2 id="following-title">{{ t('homeFollowing') }}</h2>
        <span class="meta">{{ t('homeFollowingLead') }}</span>
        <RouterLink class="g7-more" :to="libraryRoute()">{{ t('homeFollowingAll', { count: following.total }) }}</RouterLink>
      </header>
      <div class="g7-strip">
        <RouterLink
          v-for="item in following.items.slice(0, 6)"
          :key="item.seriesId"
          class="g7-card"
          :to="{ name: 'series', params: { id: item.seriesId }, query: { focusBook: item.firstNewBookId } }"
        >
          <span class="g7-cov">
            <CoverImage :src="bookThumbnail(item.firstNewBookId)" :new-since="item.firstNewCreatedAt" />
            <span class="g7-badge">{{ formatFollowingBadge(item.newCount, item.unit) }}</span>
          </span>
          <div class="g7-t">{{ homeSeriesTitle(item.seriesId, item.seriesTitle) }}</div>
          <div class="g7-m">{{ formatFollowingRange(item.firstNewNumber, item.lastNewNumber, item.newCount, item.unit) }} · {{ formatRelativeDay(item.latestNewAt, date.getTime()) }}</div>
        </RouterLink>
      </div>
    </section>

    <section v-if="effectiveHomeShowFinished && finished.items.length" class="block g7-finished" aria-labelledby="finished-title">
      <header class="section-head">
        <h2 id="finished-title">{{ t('homeFinished') }}</h2>
        <span class="meta">{{ t('homeFinishedSummary', { days: finished.days, count: finished.total }) }}</span>
        <RouterLink class="g7-more" :to="{ name: 'me' }">{{ t('homeFinishedHistory') }}</RouterLink>
      </header>
      <div class="g7-finlist">
        <div v-for="item in finished.items.slice(0, 6)" :key="item.bookId" class="g7-fin">
          <RouterLink class="g7-fin-cov" :to="bookRoute(item.bookId)">
            <CoverImage :src="bookThumbnail(item.bookId)" />
          </RouterLink>
          <RouterLink class="g7-fin-t" :to="bookRoute(item.bookId)">{{ homeBookTitle(item.bookId, item.bookTitle) }}</RouterLink>
          <span class="g7-fin-r">
            <b>{{ formatFinishedDate(item.finishedAt, date.getTime()) }}</b>
            <RouterLink v-if="item.nextStatus === 'unread_next' && item.nextBookId" class="g7-fin-next" :to="bookRoute(item.nextBookId)">
              {{ t('homeFinishedNextVol', { number: item.nextBookNumber || '' }) }}
            </RouterLink>
            <RouterLink v-else-if="item.nextStatus === 'reading_next' && item.nextBookId" :to="bookRoute(item.nextBookId)">
              {{ t('homeFinishedReadingNext') }}
            </RouterLink>
            <span v-else-if="item.nextStatus === 'ended'">{{ t('homeFinishedEnded') }}</span>
            <span v-else>{{ t('homeFinishedAwaiting') }}</span>
          </span>
        </div>
      </div>
    </section>

    <section class="block rank" aria-labelledby="rank-title">
      <header class="section-head">
        <h2 id="rank-title">{{ t('rank') }}</h2>
        <RouterLink class="rank-link" :to="{ name: 'rank', query: { by: activeRank === 'dl_count' ? 'sales' : activeRank } }">
          {{ t('rankFull') }} <span aria-hidden="true">→</span>
        </RouterLink>
        <div class="choices">
          <button v-for="source in rankSources" :key="source.key" type="button"
            :aria-pressed="activeRank === source.key" @click="rankSource = source.key">{{ t(source.label) }}</button>
        </div>
      </header>
      <ol v-if="rankedWorks.length && !rankBusy">
        <li v-for="({ work, score, delta }, index) in rankedWorks" :key="work.key">
          <div class="rank-row">
            <RouterLink :to="bookRoute(work.book.id)">
              <span class="rank-number" aria-hidden="true">{{ index + 1 }}</span>
              <CoverImage class="little-cover" :src="work.book.media.status === 'READY' ? bookThumbnail(work.book.id) : undefined"
                :unread="!work.book.readProgress" :new-since="bookArrival(work.book)" small-ribbon />
              <span class="rank-info">
                <b>{{ bookTitle(work.book, titles) }}</b>
                <span class="rank-sub">
                  <small>{{ score }}<span v-if="delta" class="rank-delta">{{ delta }}</span></small>
                  <span v-if="extractBookMaker(work.book)" class="rank-author">· {{ extractBookMaker(work.book)!.name }}</span>
                </span>
              </span>
            </RouterLink>
            <button
              v-if="work.books.length > 1"
              type="button"
              class="rank-versions-btn"
              :aria-expanded="expandedRankWork === work.key"
              @click="expandedRankWork = expandedRankWork === work.key ? undefined : work.key"
            >
              {{ formatVersionBadge(work.books.length) }}
            </button>
            <div v-if="expandedRankWork === work.key && work.books.length > 1" class="rank-versions-list">
              <RouterLink v-for="alt in work.books.slice(1)" :key="alt.id" :to="bookRoute(alt.id)">
                {{ bookTitle(alt, titles) }}
              </RouterLink>
            </div>
          </div>
        </li>
      </ol>
      <p v-else-if="rankBusy" class="notice">{{ t('loading') }}</p>
    </section>

    <section class="block" aria-labelledby="tags-title">
      <header class="section-head"><h2 id="tags-title">{{ t('tagsToday') }}</h2></header>
      <div v-if="activeTag" class="tag-edition">
        <div class="choices">
          <button v-for="tag in rankedTags" :key="tag" type="button" :aria-pressed="activeTag === tag"
            @click="selectedTag = tag">
            {{ tag }}<small v-if="tagCounts[tag] !== undefined" class="tag-num">{{ tagCounts[tag] }}</small>
          </button>
        </div>
        <div class="tag-pane">
          <div>
            <h3>{{ activeTag }}</h3>
            <RouterLink :to="{ ...libraryRoute(), query: { tag: activeTag } }">
              {{ t('homeTagSeeAll', { count: tagCounts[activeTag] ?? tagBooks.length }) }}
            </RouterLink>
          </div>
          <BookStrip :books="tagBooks" :titles="titles" />
        </div>
      </div>
      <p v-else class="notice">{{ t(loading ? 'loading' : 'emptyTags') }}</p>
    </section>

    <section class="block arrivals-wrap" :class="{ 'with-maker': Boolean(makerSpot) }" aria-labelledby="new-title">
      <div>
        <header class="section-head">
          <h2 id="new-title">{{ t('newArrivals') }}</h2>
          <RouterLink class="g7-more" :to="{ ...libraryBooksRoute('all'), query: { overview: 'new' } }">{{ t('homeNewAll') }}</RouterLink>
        </header>
        <div v-if="arrivalGroups.length || series.length" class="arrivals">
          <div class="arrival-days">
            <div v-for="group in arrivalGroups" :key="group.key" class="day-group">
              <div class="day-head">
                <b>{{ group.label }}</b>
                <span class="meta">{{ group.dateLabel }}</span>
                <span class="day-count">{{ group.books.length }}{{ group.more ? '+' : '' }} 本</span>
              </div>
              <div class="day-strip">
                <RouterLink v-for="book in group.books" :key="book.id" class="day-card" :to="bookRoute(book.id)">
                  <span class="day-cov">
                    <CoverImage :src="bookThumbnail(book.id)" :unread="!book.readProgress" :new-since="bookArrival(book)" />
                  </span>
                  <strong>{{ bookTitle(book, titles) }}</strong>
                </RouterLink>
              </div>
            </div>
          </div>
          <div v-if="series.length">
            <h3>{{ t('newSeries') }}</h3>
            <ul class="new-series">
              <li v-for="item in series.slice(0, 4)" :key="item.id">
                <RouterLink :to="seriesRoute(item.id)">
                  <b>{{ seriesTitle(item, titles) }}</b>
                  <span class="meta">{{ item.created.slice(0, 10) }}</span>
                </RouterLink>
              </li>
            </ul>
          </div>
        </div>
        <p v-else class="notice">{{ t(loading ? 'loading' : 'emptyBooks') }}</p>
      </div>

      <aside v-if="makerSpot" class="maker-spot" aria-labelledby="maker-title">
        <header class="section-head">
          <h2 id="maker-title">
            {{ t('homeMakerSpotlight', { role: t(makerSpot.kind === 'circle' ? 'homeMakerCircle' : 'homeMakerAuthor') }) }}
          </h2>
        </header>
        <div class="maker-card">
          <div class="maker-fan" aria-hidden="true">
            <span v-for="(id, idx) in makerSpot.coverIds" :key="id" class="fan-item" :class="`fan-${idx}`">
              <CoverImage :src="bookThumbnail(id)" :new-since="bookArrival(bookMap.get(id))" />
            </span>
          </div>
          <h3 class="maker-name">{{ makerSpot.name }}</h3>
          <p class="meta">{{ t('homeMakerStats', { total: makerSpot.total, unread: makerSpot.unread }) }}</p>
          <RouterLink
            class="maker-link"
            :to="makerSpot.kind === 'circle' ? circleRoute(makerSpot.name) : authorRoute(makerSpot.name)"
          >
            {{ t('homeMakerViewAll', { role: t(makerSpot.kind === 'circle' ? 'homeMakerCircle' : 'homeMakerAuthor') }) }} →
          </RouterLink>
        </div>
      </aside>
    </section>

    <section class="block pool" aria-labelledby="pool-title">
      <header class="section-head"><h2 id="pool-title">{{ t('artPool') }}</h2></header>
      <div class="pools">
        <div>
          <h3>{{ t('pinPool') }}</h3>
          <div v-if="displayedPins.length" class="pins">
            <RouterLink v-for="pin in displayedPins" :key="pin.bookId + ':' + pin.page"
              :to="bookRoute(pin.bookId, pin.page)">
              <CoverImage :class="{ colored: pin.isColor }" :poster="false" :src="pageThumbnail(pin.bookId, pin.page)" />
              <span class="meta">{{ pinLabel(pin) }}</span>
            </RouterLink>
          </div>
          <p v-else class="notice">{{ t(loading ? 'loading' : 'noPins') }}</p>
        </div>
        <div>
          <h3>{{ t('coverPool') }}</h3>
          <div v-if="artPoolItems.length" class="pins">
            <RouterLink v-for="item in artPoolItems" :key="item.bookId + ':' + item.page"
              :to="bookRoute(item.bookId, item.page)">
              <CoverImage :class="{ colored: item.isColor }" :poster="false" :src="pageThumbnail(item.bookId, item.page)" />
              <span class="meta">{{ artLabel(item) }}</span>
            </RouterLink>
          </div>
          <BookStrip v-else-if="books.length" :books="books.slice(0, 4)" :titles="titles" />
          <p v-else class="notice">{{ t(loading ? 'loading' : 'emptyBooks') }}</p>
        </div>
      </div>
    </section>
  </div>
</template>

<style scoped>
.edition { container: edition / inline-size; }
.mast { display: flex; flex-wrap: wrap; align-items: end; gap: 14px 22px; padding: 0 0 20px; border-bottom: 1px solid var(--line); }
.mast h1 { font: clamp(32px, 5cqw, 44px)/1 var(--serif); letter-spacing: .12em; }
.issue { color: var(--dim); font: 11px/1.7 var(--mono); }
.issue b { display: block; color: var(--text); font-weight: 600; }
.mast-say { margin-inline-start: auto; color: var(--dim); font: 12px/1.5 var(--mono); }
.library { padding: 15px 0 20px; }
.library-head, .section-head { display: flex; align-items: center; gap: 12px; margin-bottom: 12px; }
h2 { font: 21px/1.2 var(--serif); letter-spacing: .06em; }
.library h2, .rail h2 { font-size: 18px; }
.quick { margin-inline-start: auto; display: flex; flex-wrap: wrap; gap: 10px 15px; font-size: 12px; }
.quick a:first-child { color: var(--text); font-weight: 650; border-bottom: 2px solid var(--text); }
.quick a:hover { color: var(--hanko); }
.lib-list { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 10px; }
.lib-card { display: flex; align-items: center; gap: 10px; padding: 8px; min-width: 0; background: var(--raised); border: 1px solid transparent; }
.lib-card b, .lib-card small { display: block; overflow-wrap: anywhere; }
.lib-card small { font-size: 10px; color: var(--dim); }
.lib-card:hover, .lib-card:focus-visible { border-color: var(--line); }
.lib-empty-pinned { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 12px; padding: 14px 16px; border: 1px dashed var(--line); background: var(--raised); }
.lib-empty-pinned b { display: block; font-size: 14px; }
.home-go-pin { display: inline-flex; align-items: center; padding: 6px 14px; border: var(--btn-w) solid var(--ink); border-radius: var(--btn-radius); background: var(--hanko); border-color: var(--hanko); color: var(--on-hanko); font-size: 13px; white-space: nowrap; }
.little-cover { width: 32px; flex: none; border: 1px solid var(--line); }
.arrow { margin-inline-start: auto; color: var(--faint); }
.first { display: grid; grid-template-columns: minmax(0, 1fr) minmax(240px, 28%); gap: clamp(18px, 3cqw, 34px); align-items: start; }
.rail { display: grid; gap: calc(18px + var(--gap) - 16px); min-width: 0; }
.rail-head { display: flex; align-items: baseline; justify-content: space-between; gap: 8px; }
.rail-more { font: 11px var(--mono); color: var(--dim); white-space: nowrap; }
.continue-list { margin-top: 8px; }
.continue-item { display: grid; grid-template-columns: auto minmax(0, 1fr); align-items: center; gap: 10px; padding: calc(8px + (var(--row-y) - 16px) / 2) 0; border-top: 1px solid var(--line); }
.continue-item > div { min-width: 0; }
.continue-item b { display: block; font-size: 12px; overflow-wrap: anywhere; }
.continue-ago { display: block; font: 10px var(--mono); color: var(--dim); margin-top: 2px; }
.resume { display: inline-block; margin-top: 4px; padding: 3px 7px; border: 1px solid var(--line); border-radius: var(--btn-radius); font-size: 12px; }
.resume:hover { border-color: var(--hanko); }
.resume.primary { color: var(--text); border-color: var(--ink); }
progress { display: block; width: 100%; height: 4px; margin: 5px 0 3px; appearance: none; border: 0; background: var(--line); }
progress::-webkit-progress-bar { background: transparent; }
progress::-webkit-progress-value { background: var(--hanko); transform-origin: left; animation: brush 900ms var(--snap); }
progress::-moz-progress-bar { background: var(--hanko); }
@keyframes brush { from { transform: scaleX(0); } }
.tobira { padding: 12px 0 0; border-top: 1px solid var(--line); }
.pick-swap {
  padding: 2px 0;
  border: 0;
  background: transparent;
  color: var(--dim);
  font-size: 11px;
}
.pick-swap:hover { color: var(--hanko); }
.pick { display: grid; gap: 10px; grid-template-columns: minmax(0, 62px) minmax(0, 1fr); align-items: center; margin-top: 9px; }
.pick-cover { border: 1px solid var(--line); }
.pick b { display: block; font: 600 18px/1.2 var(--serif); overflow-wrap: anywhere; }
.pick-meta { display: block; margin-top: 3px; font: 11px var(--mono); color: var(--dim); }
.pick small:last-child { display: block; margin-top: 4px; color: var(--dim); }
.pick-why { margin-top: 8px; padding-top: 7px; border-top: 1px solid var(--line); font-size: 12px; color: var(--dim); line-height: 1.45; }
.block { margin-top: calc(30px + var(--gap) - 16px); }
.section-head { border-top: 1px solid var(--line); padding-top: 12px; flex-wrap: wrap; }
.choices { display: flex; flex-wrap: wrap; gap: 6px; }
.choices button { display: inline-flex; align-items: center; gap: 5px; padding: 4px 9px; border: 1px solid var(--line); border-radius: var(--btn-radius); background: var(--raised); font-size: 12px; overflow-wrap: anywhere; }
.choices button[aria-pressed=true] { border-color: var(--ink); color: var(--hanko); }
.tag-num { font: 10px var(--mono); color: var(--dim); }
.rank-link { font-size: 13px; text-decoration: underline; text-underline-offset: 3px; }
.rank ol { list-style: none; padding: 0; display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 8px 16px; }
.rank-row { border-bottom: 1px solid var(--line); padding: 4px 0 8px; }
.rank li a { display: flex; align-items: center; gap: 9px; overflow-wrap: anywhere; }
.rank-info { min-width: 0; }
.rank-info b { display: block; }
.rank-sub { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; color: var(--dim); font: 11px var(--mono); }
.rank-author { color: var(--dim); }
.rank-number { font: 23px var(--serif); color: var(--hanko); }
.rank small { display: flex; align-items: baseline; gap: 6px; color: var(--dim); font: 11px var(--mono); }
.rank-delta { color: var(--hanko); font-weight: 700; }
.rank-versions-btn {
  margin-top: 4px;
  padding: 1px 6px;
  border: 1px solid var(--line);
  border-radius: var(--btn-radius);
  background: var(--raised);
  color: var(--dim);
  font: 10px var(--mono);
}
.rank-versions-btn:hover { border-color: var(--ink); color: var(--hanko); }
.rank-versions-list { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 4px; padding-left: 24px; font-size: 11px; }
.rank-versions-list a { color: var(--dim); text-decoration: underline; }
.tag-pane, .pools { display: grid; gap: calc(18px + var(--gap) - 16px) calc(26px + var(--gap) - 16px); align-items: start; }
.tag-pane { grid-template-columns: minmax(0, 165px) minmax(0, 1fr); margin-top: 13px; }
.tag-pane > div, .pools > div { min-width: 0; }
h3 { margin: 0 0 9px; font: 600 16px/1.3 var(--serif); overflow-wrap: anywhere; }
.tag-pane a { color: var(--dim); font-size: 12px; }
.arrivals-wrap { display: grid; grid-template-columns: minmax(0, 1fr); gap: 24px; align-items: start; }
.arrivals-wrap.with-maker { grid-template-columns: minmax(0, 1fr) minmax(240px, 300px); }
.arrivals { display: grid; gap: 18px; }
.day-group + .day-group { margin-top: 14px; }
.day-head { display: flex; align-items: baseline; gap: 8px; margin-bottom: 8px; }
.day-head b { font: 600 14px var(--serif); }
.day-count { margin-inline-start: auto; font: 11px var(--mono); color: var(--dim); }
.day-strip { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, 96px), 1fr)); gap: 10px; }
.day-card { min-width: 0; }
.day-cov { position: relative; display: block; border: 1px solid var(--ink); box-shadow: 2px 2px var(--line); }
.day-card strong { display: block; margin-top: 5px; font: 600 12px/1.3 var(--serif); overflow-wrap: anywhere; }
.day-card:hover strong { color: var(--hanko); }
.new-series { list-style: none; padding: 0; }
.new-series a { display: flex; justify-content: space-between; gap: 8px; padding: calc(7px + (var(--row-y) - 16px) / 2) 0; border-top: 1px solid var(--line); overflow-wrap: anywhere; }
.new-series .meta { flex: none; }
.maker-card {
  border: 1px solid var(--ink);
  background: var(--raised);
  padding: 16px;
  text-align: center;
}
.maker-fan {
  position: relative;
  height: 138px;
  display: flex;
  align-items: center;
  justify-content: center;
  margin-bottom: 12px;
}
.fan-item {
  position: absolute;
  width: 78px;
  border: 1px solid var(--ink);
  box-shadow: 2px 3px 8px rgba(0, 0, 0, .25);
  background: var(--raised-2);
}
.fan-0 { z-index: 2; transform: translateY(-4px); }
.fan-1 { z-index: 1; transform: translate(-44px, 4px) rotate(-7deg); }
.fan-2 { z-index: 1; transform: translate(44px, 4px) rotate(7deg); }
.maker-name { margin-bottom: 4px; }
.maker-link {
  display: inline-block;
  margin-top: 10px;
  padding: 5px 10px;
  border: 1px solid var(--ink);
  border-radius: var(--btn-radius);
  font-size: 12px;
}
.maker-link:hover { border-color: var(--hanko); color: var(--hanko); }
.pools { grid-template-columns: repeat(2, minmax(0, 1fr)); }
.pins { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, calc(96px + var(--poster-min) - 108px)), 1fr)); gap: calc(10px + var(--gap) - 16px); }
.pins a > span:first-child { border: 1px solid var(--line); }
.pins a > .colored:first-child { border-color: var(--gold); }
.notice { color: var(--dim); padding-block: 6px; }
[role=alert] { color: var(--error-text); }
.g7-more { margin-inline-start: auto; font: 12px var(--mono); color: var(--dim); }
.g7-more:hover { color: var(--hanko); }
.g7-strip { display: grid; grid-template-columns: repeat(6, minmax(0, 1fr)); gap: var(--gap); }
.g7-card { min-width: 0; display: block; }
.g7-card:hover .g7-t { color: var(--hanko); }
.g7-cov { position: relative; display: block; border: 1px solid var(--line); }
.g7-badge { position: absolute; left: 6px; bottom: 6px; z-index: 1; padding: 1px 7px; font: 11px var(--mono); background: var(--hanko); color: var(--on-hanko); }
.g7-t { margin-top: 8px; font-size: 13px; line-height: 1.4; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
.g7-m { font: 11px var(--mono); color: var(--dim); margin-top: 2px; overflow-wrap: anywhere; }
.g7-finlist { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px 28px; }
.g7-fin { display: grid; grid-template-columns: 44px minmax(0, 1fr) auto; gap: 12px; align-items: center; padding: calc(6px + (var(--row-y) - 16px) / 2) 0; border-bottom: 1px solid var(--line); }
.g7-fin-cov { display: block; border: 1px solid var(--line); filter: saturate(.25) brightness(.7); }
.g7-fin-t { font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.g7-fin-t:hover { color: var(--hanko); }
.g7-fin-r { font: 11px var(--mono); color: var(--dim); text-align: right; white-space: nowrap; }
.g7-fin-r b { display: block; color: var(--text); font-weight: 500; }
.g7-fin-next { color: var(--hanko); }
@container edition (max-width: 900px) {
  .g7-strip { grid-template-columns: repeat(4, minmax(0, 1fr)); }
  .g7-card:nth-child(n+5) { display: none; }
  .arrivals-wrap.with-maker { grid-template-columns: minmax(0, 1fr); }
}
@container edition (max-width: 650px) {
  .mast { align-items: center; padding-bottom: 13px; }
  .mast-say { display: none; }
  .first, .pools, .tag-pane { grid-template-columns: minmax(0, 1fr); }
  .lib-list { display: flex; overflow-x: auto; padding: 2px 2px 6px; scrollbar-width: thin; }
  .lib-card { flex: 0 0 clamp(135px, 48%, 185px); }
  .rank ol { grid-template-columns: minmax(0, 1fr); }
  .rail { gap: calc(14px + var(--gap) - 16px); }
  .block { margin-top: calc(24px + var(--gap) - 16px); }
  .g7-strip { display: flex; overflow-x: auto; gap: calc(12px + var(--gap) - 16px); scroll-snap-type: x mandatory; padding-bottom: 4px; }
  .g7-card { flex: 0 0 112px; scroll-snap-align: start; }
  .g7-card:nth-child(n+5) { display: block; }
  .g7-finlist { grid-template-columns: minmax(0, 1fr); }
}
@media (prefers-reduced-motion: reduce) {
  progress::-webkit-progress-value { animation: none; }
}
</style>
