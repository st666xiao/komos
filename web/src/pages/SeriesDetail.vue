<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from 'vue'
import { RouterLink, useRoute } from 'vue-router'
import { bookThumbnail, listSeriesBooks, type Book } from '../api/books'
import { describeApiError } from '../api/client'
import { containingCollections, type Collection } from '../api/collections'
import { displayTitles, type DisplayTitle, type DisplayTitles } from '../api/ext'
import { listLibraries } from '../api/libraries'
import { seriesState, updateSeriesState, type SeriesState } from '../api/personal'
import { listReadlists, type ReadList } from '../api/readlists'
import { searchAuthorSeries } from '../api/search'
import { getSeries, seriesThumbnail, type Series } from '../api/series'
import { canDownload, canStream } from '../api/users'
import CatalogManagement from '../components/find-read/CatalogManagement.vue'
import DisplayTitleEditor from '../components/find-read/DisplayTitleEditor.vue'
import ReadStatusActions from '../components/find-read/ReadStatusActions.vue'
import ExternalDetails from '../components/find-read/ExternalDetails.vue'
import CatalogBadges from '../components/catalog/CatalogBadges.vue'
import CatalogDirectRead from '../components/catalog/CatalogDirectRead.vue'
import CoverImage from '../components/catalog/CoverImage.vue'
import ShelfFilterPanel from '../components/shelf/ShelfFilterPanel.vue'
import type { FacetDimension } from '../api/series-facets'
import { t } from '../i18n'
import { missingVolumeNumbers } from '../lib/series-volumes'
import { authorRoleName, facetLabel, parseShelfFilters, toggleShelfPick, type ModeDimension, type ShelfPick } from '../lib/shelf-filters'
import { bookArrival, seriesArrival } from '../lib/wall-arrivals'
import { roomPreferences } from '../lib/room-preferences'
import { authorRoute, bookFormat, bookRoute, bookTitle, circleRoute, libraryRoute, progressPercent, readable, readPage, resumeBook, searchField, seriesRoute, seriesTitle } from '../lib/catalog'
import { currentUser } from '../router'

const route = useRoute()
const id = String(route.params.id)
const focusedBookId = computed(() => (typeof route.query.focusBook === 'string' ? route.query.focusBook : ''))
const controller = new AbortController()
const { signal } = controller
onUnmounted(() => controller.abort())

const series = ref<Series>()
const coverRevision = ref('')
const books = ref<Book[]>([])
const state = ref<SeriesState>()
const saving = ref(false)
const volumeStatuses = {
  all: 'filterAny', unread: 'seriesVolumeUnread', reading: 'reading', read: 'seriesVolumeRead',
} as const
const volumeSorts = {
  number: { label: 'seriesVolumeNumber', value: (book: Book) => book.metadata.numberSort ?? book.number },
  release: { label: 'editFieldReleaseDate', value: (book: Book) => book.metadata.releaseDate },
  added: { label: 'seriesVolumeAdded', value: (book: Book) => book.created },
  file: { label: 'seriesVolumeFileName', value: (book: Book) => book.name },
  pages: { label: 'seriesVolumePages', value: (book: Book) => book.media.pagesCount },
  size: { label: 'seriesVolumeFileSize', value: (book: Book) => book.sizeBytes },
} as const
const volumeViews = ['covers', 'listView'] as const
const sortDirections = { asc: 'seriesVolumeAscending', desc: 'seriesVolumeDescending' } as const
type VolumeSettings = {
  status: keyof typeof volumeStatuses
  format: string
  sort: keyof typeof volumeSorts
  direction: keyof typeof sortDirections
  view: typeof volumeViews[number]
}

const volumeSettingsKey = 'komga.seriesVolumes.' + id
const factsKey = 'komga.seriesFacts.' + (currentUser.value?.id ?? '')
const settings = ref(readVolumeSettings())
const facts = ref<HTMLDetailsElement>()
const factsOpen = ref(false)
try { factsOpen.value = localStorage.getItem(factsKey) === 'open' } catch { /* Storage is optional. */ }
function setFactsOpen(open: boolean) {
  factsOpen.value = open
  try { localStorage.setItem(factsKey, open ? 'open' : 'closed') } catch { /* Storage is optional. */ }
}
function showFacts() {
  setFactsOpen(true)
  void nextTick(() => {
    facts.value?.scrollIntoView({ block: 'start' })
    facts.value?.querySelector('summary')?.focus({ preventScroll: true })
  })
}
const management = ref<InstanceType<typeof CatalogManagement>>()
const sortOpen = ref(false)
const sortButton = ref<HTMLButtonElement>()
const filenameOrder = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' })
watch(settings, value => {
  try {
    localStorage.setItem(volumeSettingsKey, JSON.stringify(value))
  } catch { /* Storage is optional. */ }
}, { deep: true })

const titles = ref<DisplayTitles>({ books: {}, series: {} })
const titlesLoaded = ref(false)
const library = ref('')
const collections = ref<Collection[]>([])
const lists = ref<ReadList[]>([])
const related = ref<Series[]>([])
const error = ref('')
const actionError = ref('')
const admin = computed(() => currentUser.value?.roles.includes('ADMIN') ?? false)
const resume = computed(() => resumeBook(books.value))
const first = computed(() => books.value.find(readable))
const volumes = computed(() => books.value.map(book => ({ book, format: bookFormat(book) })))
const formats = computed(() => [...new Set([...volumes.value.map(volume => volume.format), settings.value.format].filter(Boolean))].sort())
const volumeFilterOpen = ref(false)
const volumeFilterButton = ref<HTMLButtonElement>()
const volumeFilters = ref(parseShelfFilters(undefined, false))
const volumeDimensions: FacetDimension[] = ['tag', 'mediaStatus']
const volumeFacets = computed(() => ({
  total: books.value.length,
  facets: { tag: [...new Set(books.value.flatMap(book => book.metadata.tags))].sort().map(value => ({ value })) },
}))
const requiredTags = computed(() => volumeFilters.value.picks.filter(pick => pick.dimension === 'tag' && !pick.exclude))
const excludedTags = computed(() => volumeFilters.value.picks.filter(pick => pick.dimension === 'tag' && pick.exclude))
const mediaPicks = computed(() => volumeFilters.value.picks.filter(pick => pick.dimension === 'mediaStatus'))
function filterVolume(book: Book) {
  const hasTag = ({ value }: ShelfPick) => typeof value === 'string' && book.metadata.tags.includes(value)
  const matchesTags = volumeFilters.value.all.includes('tag')
    ? requiredTags.value.every(hasTag)
    : !requiredTags.value.length || requiredTags.value.some(hasTag)
  return matchesTags && !excludedTags.value.some(hasTag)
    && (!mediaPicks.value.length || mediaPicks.value.some(pick => pick.value === book.media.status))
}
function toggleVolumePick(pick: ShelfPick) {
  volumeFilters.value.picks = toggleShelfPick(volumeFilters.value.picks, pick)
}
function setVolumeMode(dimension: ModeDimension, all: boolean) {
  const others = volumeFilters.value.all.filter(mode => mode !== dimension)
  volumeFilters.value.all = all ? [...others, dimension] : others
}
function closeVolumeFilters() {
  volumeFilterOpen.value = false
  volumeFilterButton.value?.focus({ preventScroll: true })
}
const visibleVolumes = computed(() => volumes.value.filter(({ book, format }) =>
  (settings.value.status === 'all' || settings.value.status === volumeStatus(book))
  && (!settings.value.format || settings.value.format === format) && filterVolume(book),
).sort((left, right) => compareVolumes(left.book, right.book)))
const expected = computed(() => series.value?.metadata.totalBookCount)
const volumeNumber = (book: Book) => book.metadata.numberSort ?? book.number
const missing = computed(() => missingVolumeNumbers(expected.value, books.value.map(volumeNumber)))
const firstMissing = computed(() => missing.value.between(1, expected.value ?? 0, 10).join('、'))
const showMissing = computed(() => missing.value.count > 0 && settings.value.sort === 'number'
  && settings.value.status === 'all' && !settings.value.format && !volumeFilters.value.picks.length)
const VOLUME_PAGE_SIZE = 120
const volumePage = ref(0)
const volumePages = computed(() => showMissing.value ? Math.ceil((expected.value ?? 0) / VOLUME_PAGE_SIZE) : 1)
const pageFromStart = computed(() => settings.value.direction === 'desc'
  ? volumePages.value - volumePage.value - 1 : volumePage.value)
const visibleRows = computed(() => {
  const present = visibleVolumes.value.map(row => ({ key: row.book.id, number: volumeNumber(row.book), ...row }))
  if (!showMissing.value) return present.map(row => ({ ...row, missing: false as const }))
  const start = pageFromStart.value * VOLUME_PAGE_SIZE + 1
  const end = start + VOLUME_PAGE_SIZE
  const rows = [
    ...present.filter(row => (pageFromStart.value === 0 || row.number >= start)
      && (pageFromStart.value === volumePages.value - 1 || row.number < end))
      .map(row => ({ ...row, missing: false as const })),
    ...missing.value.between(start, end - 1).map(number => ({ key: 'missing-' + number, number, missing: true as const })),
  ]
  return rows.sort((left, right) => (settings.value.direction === 'asc' ? 1 : -1) * (left.number - right.number))
})
watch([showMissing, volumePages, () => settings.value.direction], () => { volumePage.value = 0 }, { flush: 'sync' })
function changeVolumePage(page: number) {
  volumePage.value = page
  document.getElementById('series-volumes')?.scrollIntoView({ block: 'start' })
}
const downloadSize = computed(() => {
  let size = books.value.reduce((total, book) => total + (book.sizeBytes ?? 0), 0)
  for (const unit of ['B', 'KiB', 'MiB', 'GiB', 'TiB']) {
    if (size < 1024 || unit === 'TiB') return `${size.toFixed(unit === 'B' ? 0 : 1)} ${unit}`
    size /= 1024
  }
})
const bookIds = computed(() => new Set(books.value.map(book => book.id)))
const memberLists = computed(() => lists.value.filter(list => list.bookIds.some(id => bookIds.value.has(id))))
const tags = computed(() => [...new Set([...(series.value?.metadata.tags ?? []), ...(series.value?.booksMetadata.tags ?? [])])])
const authors = computed(() => [...new Set(series.value?.booksMetadata.authors.map(author => author.name))])
const description = computed(() => series.value?.metadata.summary || series.value?.booksMetadata.summary)
const showTitleRow = computed(() => titlesLoaded.value && roomPreferences.localizedTitles.value &&
  Boolean(titles.value.series[id] || admin.value))

function updateTitle(title: DisplayTitle | null) {
  if (title) titles.value.series[id] = title
  else delete titles.value.series[id]
}

const original = computed(() => {
  if (!series.value) return ''
  const shown = seriesTitle(series.value, titles.value)
  const candidates = showTitleRow.value ? aliases.value : [series.value.metadata.title, ...aliases.value]
  return candidates.find(title => title && title !== shown)
})
const aliases = computed(() => [...new Set(series.value?.metadata.alternateTitles.map(item => item.title.trim()).filter(Boolean))])
const additionalAliases = computed(() => {
  const item = series.value
  if (!item) return 0
  const shown = seriesTitle(item, titles.value)
  return aliases.value.filter(title => title !== original.value && title !== shown).length
})
const summaryVolume = computed(() => series.value?.metadata.summary ? '' : series.value?.booksMetadata.summaryNumber)
const useChinese = new Intl.DisplayNames('zh-CN', { type: 'language' })
const factLanguage = computed(() => {
  const language = series.value?.metadata.language
  if (!language) return ''
  try { return useChinese.of(language) ?? language } catch { return language }
})
const directions = { LEFT_TO_RIGHT: 'editDirLtr', RIGHT_TO_LEFT: 'seriesFactsRtl',
  VERTICAL: 'editDirVertical', WEBTOON: 'editDirWebtoon' } as const
const direction = computed(() => {
  const value = series.value?.metadata.readingDirection
  if (!value) return ''
  return Object.hasOwn(directions, value) ? t(directions[value as keyof typeof directions]) : value
})
const factAuthors = computed(() => series.value?.booksMetadata.authors.map(author => {
  if (!author.role) return author.name
  return t('seriesFactsAuthorRole', { name: author.name, role: authorRoleName(author.role) })
}) ?? [])
const factLinks = computed(() => series.value?.metadata.links.filter(link => {
  try { return ['https:', 'http:'].includes(new URL(link.url).protocol) } catch { return false }
}) ?? [])
const statuses = {
  ENDED: 'seriesFinished', ONGOING: 'seriesOngoing', HIATUS: 'seriesHiatus', ABANDONED: 'seriesAbandoned',
} as const

function readVolumeSettings(): VolumeSettings {
  const defaults: VolumeSettings = { status: 'all', format: '', sort: 'number', direction: 'asc', view: 'covers' }
  try {
    const saved = JSON.parse(localStorage.getItem(volumeSettingsKey) ?? 'null') as Partial<VolumeSettings> | null
    if (!saved) return defaults
    return {
      status: saved.status && Object.hasOwn(volumeStatuses, saved.status) ? saved.status : defaults.status,
      format: typeof saved.format === 'string' && /^[A-Z0-9]{2,5}$/.test(saved.format) ? saved.format : defaults.format,
      sort: saved.sort && Object.hasOwn(volumeSorts, saved.sort) ? saved.sort : defaults.sort,
      direction: saved.direction && Object.hasOwn(sortDirections, saved.direction) ? saved.direction : defaults.direction,
      view: saved.view && volumeViews.includes(saved.view) ? saved.view : defaults.view,
    }
  } catch {
    return defaults
  }
}

function volumeStatus(book: Book): Exclude<VolumeSettings['status'], 'all'> {
  if (book.readProgress?.completed) return 'read'
  return book.readProgress ? 'reading' : 'unread'
}

function compareVolumes(left: Book, right: Book) {
  const { sort, direction } = settings.value
  const a = volumeSorts[sort].value(left)
  const b = volumeSorts[sort].value(right)
  if (a == null || b == null) return Number(a == null) - Number(b == null)
  const order = typeof a === 'number' && typeof b === 'number' ? a - b : filenameOrder.compare(String(a), String(b))
  return direction === 'asc' ? order : -order
}

function closeSort(returnFocus = false) {
  if (returnFocus && sortOpen.value) sortButton.value?.focus()
  sortOpen.value = false
}

function onSortFocusOut(event: FocusEvent) {
  if (!(event.currentTarget as HTMLElement).contains(event.relatedTarget as Node | null)) closeSort()
}

function volume(book: Book) {
  return book.metadata.number || book.number
}

function progressLabel(book: Book) {
  if (book.readProgress?.completed) return t('seriesVolumeRead')
  if (!book.readProgress) return t('unread')
  return t('pageProgress', { page: readPage(book), total: book.media.pagesCount })
}

function refreshGroups() {
  void containingCollections(id, signal).then(data => { collections.value = data }).catch(() => {})
  void listReadlists(new URLSearchParams({ unpaged: 'true' }), signal).then(data => { lists.value = data.content }).catch(() => {})
}

async function load() {
  error.value = ''
  try {
    const [detail, volumes] = await Promise.all([
      getSeries(id, signal),
      listSeriesBooks(id, new URLSearchParams({ unpaged: 'true', deleted: 'false', sort: 'metadata.numberSort,asc' }), signal),
    ])
    if (signal.aborted) return
    series.value = detail
    books.value = volumes.content
    refreshGroups()
    const focused = books.value.find(book => book.id === focusedBookId.value)
    if (focused) {
      settings.value.status = 'all'
      settings.value.format = ''
      if (showMissing.value) {
        const page = Math.max(0, Math.min(volumePages.value - 1, Math.floor((volumeNumber(focused) - 1) / VOLUME_PAGE_SIZE)))
        volumePage.value = settings.value.direction === 'desc' ? volumePages.value - page - 1 : page
      }
      await nextTick()
      document.getElementById('volume-' + focusedBookId.value)?.scrollIntoView({ behavior: 'auto', block: 'center' })
    }
  } catch (cause) {
    if (!signal.aborted) error.value = describeApiError(cause)
  }
}

async function toggle(key: 'want' | 'hidden' | 'favorite') {
  if (saving.value || !state.value) return
  saving.value = true
  actionError.value = ''
  try {
    state.value = await updateSeriesState(id, { [key]: !state.value[key] })
  } catch (cause) {
    actionError.value = describeApiError(cause)
  } finally {
    saving.value = false
  }
}

void load().then(() => {
  if (!series.value || signal.aborted) return
  void listLibraries(signal).then(rows => { library.value = rows.find(row => row.id === series.value?.libraryId)?.name ?? '' }).catch(() => {})
  void displayTitles(signal).then(data => { titles.value = data }).catch(() => {}).finally(() => { titlesLoaded.value = true })
  void seriesState(id, signal).then(data => { state.value = data }).catch(cause => {
    if (!signal.aborted) actionError.value = describeApiError(cause)
  })
  if (authors.value[0]) {
    void searchAuthorSeries(authors.value[0], signal).then(data => {
      related.value = data.content.filter(item => item.id !== id).slice(0, 6)
    }).catch(() => {})
  }
})
</script>

<template>
  <article class="find-read">
    <p v-if="error" role="alert">{{ error }}</p>
    <p v-else-if="!series" role="status">{{ t('loading') }}</p>
    <template v-if="series">
      <nav class="fr-crumb">
        <RouterLink :to="libraryRoute()">{{ t('libraries') }}</RouterLink>
        <template v-if="library"><span>/</span><RouterLink :to="libraryRoute(series.libraryId)">{{ library }}</RouterLink></template>
        <span>/</span><span>{{ seriesTitle(series, titles) }}</span>
      </nav>

      <section class="fr-head">
        <div class="series-cover">
          <CoverImage :src="first ? seriesThumbnail(id) + (coverRevision ? '?v=' + encodeURIComponent(coverRevision) : '') : undefined"
            :new-since="seriesArrival(series)" eager />
          <span v-if="series.metadata.status === 'ENDED'" class="stamp">{{ t('seriesFinished') }}</span>
        </div>
        <div class="fr-title">
          <span class="kicker">{{ t('seriesHeading') }} · {{ t('bookCount', { count: series.booksCount }) }}</span>
          <h1>{{ seriesTitle(series, titles) }}</h1>
          <DisplayTitleEditor v-if="showTitleRow" entity="series" :id="id" :title="titles.series[id]"
            :original="series.metadata.title || series.name" :admin="admin" @updated="updateTitle" />
          <p v-if="original || additionalAliases" class="meta">
            {{ original }}
            <button v-if="additionalAliases" type="button" class="fr-text-link" @click="showFacts">
              {{ t('seriesAdditionalAliases', { count: additionalAliases }) }}
            </button>
          </p>
          <p v-if="expected" class="series-expected meta">{{ t('seriesExpectedVolumes', { count: expected }) }}</p>
          <div v-if="missing.count" class="series-missing">
            <span class="fr-chip">{{ t('seriesMissingVolumes', { count: missing.count }) }}</span>
            <span>{{ t(missing.count > 10 ? 'seriesMissingNumbersMore' : 'seriesMissingNumbers', { numbers: firstMissing }) }}
              <small class="meta">（{{ t('seriesMissingBasis') }}）</small>
            </span>
            <button v-if="admin" type="button" class="fr-text-link" @click="management?.openEditor(true)">
              {{ t('seriesEditExpectedVolumes') }}
            </button>
          </div>
          <dl class="fr-facts">
            <template v-if="authors.length">
              <dt>{{ t('author') }}</dt>
              <dd class="fr-tags"><RouterLink v-for="author in authors" :key="author" class="fr-text-link" :to="authorRoute(author, series.libraryId)">{{ author }}</RouterLink></dd>
            </template>
            <template v-if="series.metadata.publisher || series.booksMetadata.releaseDate">
              <dt>{{ t('publisher') }}</dt>
              <dd>
                <RouterLink v-if="series.metadata.publisher" class="fr-text-link" :to="circleRoute(series.metadata.publisher, series.libraryId)">{{ series.metadata.publisher }}</RouterLink>
                <template v-if="series.metadata.publisher && series.booksMetadata.releaseDate"> · </template>
                <template v-if="series.booksMetadata.releaseDate">{{ series.booksMetadata.releaseDate }}</template>
              </dd>
            </template>
            <template v-if="tags.length">
              <dt>{{ t('tags') }}</dt>
              <dd class="fr-tags"><RouterLink v-for="tag in tags" :key="tag" class="fr-chip" :to="searchField('标签', tag)">{{ tag }}</RouterLink></dd>
            </template>
          </dl>
          <div class="fr-actions">
            <RouterLink v-if="resume && canStream(currentUser)" class="fr-button primary" :to="bookRoute(resume.id, resume.readProgress?.completed ? 1 : readPage(resume))">
              {{ resume.readProgress && !resume.readProgress.completed && resume.media.pagesCount
                ? t('resume', { number: volume(resume), page: readPage(resume), total: resume.media.pagesCount })
                : t('startFromVolume', { number: volume(resume) }) }}
            </RouterLink>
            <RouterLink v-if="first && resume && first.id !== resume.id && canStream(currentUser)"
              class="fr-button second" :to="bookRoute(first.id, 1)">{{ t('startFromVolume', { number: volume(first) }) }}</RouterLink>
            <span class="act-sep" aria-hidden="true" />
            <button v-for="key in (['favorite', 'want', 'hidden'] as const)" :key="key" type="button" class="fr-chip"
              :disabled="saving || !state"
              :aria-pressed="Boolean(state?.[key])" @click="toggle(key)"><i class="act-glyph" :class="key" aria-hidden="true" />{{ t(key) }}</button>
            <span class="act-sep" aria-hidden="true" />
            <a v-if="canDownload(currentUser) && books.length" class="fr-button" :href="'/api/v1/series/' + encodeURIComponent(id) + '/file'">
              {{ t('seriesDownloadZip') }} · {{ downloadSize }}
            </a>
            <ReadStatusActions entity="series" :id="id" :refresh="load"
              :can-mark-read="series.booksCount > series.booksReadCount"
              :can-mark-unread="series.booksReadCount + series.booksInProgressCount > 0" />
            <CatalogManagement v-if="admin" ref="management" entity="series" :id="id" :series="series" :books="books" :first-book="first"
              :library-name="library" :display-title="seriesTitle(series, titles)" :download-size="downloadSize"
              @cover-changed="coverRevision = $event" @changed="load" />
          </div>
          <p v-if="actionError" class="fr-message" role="alert">{{ actionError }}</p>
          <details v-if="description" class="series-summary"><summary>{{ t('summary') }}</summary><p>{{ description }}</p></details>
          <div class="series-progress">
            <b>{{ t('seriesReadStat', { read: series.booksReadCount, total: series.booksCount }) }}</b>
            <span class="meta">{{ t(statuses[series.metadata.status as keyof typeof statuses] ?? 'seriesOngoing') }}</span>
            <span class="fr-progress"><i :style="{ width: (100 * series.booksReadCount / (series.booksCount || 1)) + '%' }" /></span>
          </div>
        </div>
      </section>

      <section class="fr-section" aria-labelledby="series-volumes">
        <header class="fr-section-head">
          <h2 id="series-volumes">{{ t('volumes') }}</h2>
          <span v-if="books.length" class="meta">{{ t('seriesVolumeCount', { total: books.length, read: series.booksReadCount, shown: visibleVolumes.length }) }}</span>
          <div v-if="books.length" class="volume-tools">
            <div class="fr-switch" role="group" :aria-label="t('readStatus')">
              <button v-for="(label, status) in volumeStatuses" :key="status" type="button"
                :aria-pressed="settings.status === status" @click="settings.status = status">{{ t(label) }}</button>
            </div>
            <select v-model="settings.format" class="volume-select" :aria-label="t('fileFormat')">
              <option value="">{{ t('seriesVolumeAllFormats') }}</option>
              <option v-for="format in formats" :key="format" :value="format">{{ format }}</option>
            </select>
            <div class="volume-sort" @focusout="onSortFocusOut" @keydown.esc.stop.prevent="closeSort(true)">
              <button ref="sortButton" class="fr-button" type="button" :aria-expanded="sortOpen"
                aria-controls="series-volume-sort" @click="sortOpen = !sortOpen">
                {{ t('sort') }}：{{ t(volumeSorts[settings.sort].label) }} {{ settings.direction === 'asc' ? '↑' : '↓' }}
              </button>
              <div v-show="sortOpen" id="series-volume-sort" class="volume-sort-panel">
                <button v-for="({ label }, sort) in volumeSorts" :key="sort" type="button"
                  :aria-pressed="settings.sort === sort" @click="settings.sort = sort; closeSort(true)">
                  {{ t(label) }} <span v-if="settings.sort === sort" aria-hidden="true">✓</span>
                </button>
                <hr>
                <button v-for="(label, direction) in sortDirections" :key="direction" type="button"
                  :aria-pressed="settings.direction === direction" @click="settings.direction = direction; closeSort(true)">
                  {{ t(label) }} <span v-if="settings.direction === direction" aria-hidden="true">✓</span>
                </button>
              </div>
            </div>
            <div class="fr-switch" role="group" :aria-label="t('seriesVolumeView')">
              <button v-for="view in volumeViews" :key="view" type="button"
                :aria-pressed="settings.view === view" @click="settings.view = view">{{ t(view) }}</button>
            </div>
            <button ref="volumeFilterButton" type="button" class="fr-button" :aria-label="t('shelfFilters')"
              :aria-expanded="volumeFilterOpen" @click="volumeFilterOpen = !volumeFilterOpen">
              {{ t('shelfFilters') }} <b v-if="volumeFilters.picks.length">{{ volumeFilters.picks.length }}</b>
            </button>
          </div>
        </header>
        <div class="volume-layout" :class="{ 'has-filter': volumeFilterOpen }">
          <div>
            <p v-if="!books.length && !visibleRows.length">{{ t('emptyBooks') }}</p>
            <p v-else-if="!visibleRows.length" role="status">{{ t('seriesVolumeEmpty') }}</p>
            <div v-else :class="settings.view === 'covers' ? 'fr-grid volume-covers' : 'volume-list'">
              <div v-if="settings.view === 'listView'" class="volume-row volume-columns" aria-hidden="true">
                <span></span><span>{{ t('seriesVolumeNumber') }}</span><span>{{ t('editFieldReleaseDate') }}</span>
                <span>{{ t('seriesVolumePages') }}</span><span>{{ t('fileSize') }}</span><span>{{ t('seriesVolumeProgress') }}</span>
              </div>
              <template v-for="row in visibleRows" :key="row.key">
                <div v-if="row.missing" class="volume-row missing-volume">
                  <span class="missing-cover" aria-hidden="true" />
                  <span class="volume-name">{{ t('volume', { number: row.number }) }}</span>
                </div>
                <div v-else :id="'volume-' + row.book.id" class="volume-card catalog-card-actions">
                  <RouterLink class="volume-row"
                    :class="{ done: row.book.readProgress?.completed, focused: row.book.id === focusedBookId }"
                    :data-focused="row.book.id === focusedBookId ? 'true' : undefined"
                    :to="bookRoute(row.book.id)" :title="bookTitle(row.book, titles)">
                    <span class="volume-cover">
                      <CoverImage :src="readable(row.book) ? bookThumbnail(row.book.id) : undefined" :unread="!row.book.readProgress"
                        :new-since="bookArrival(row.book)" :small-ribbon="settings.view === 'listView'" />
                      <CatalogBadges :bad="row.book.media.status === 'ERROR' || row.book.media.status === 'UNSUPPORTED'" />
                    </span>
                    <span class="volume-name">
                      <b>{{ bookTitle(row.book, titles) }}</b>
                      <span class="meta">{{ t('volume', { number: volume(row.book) }) }}<template v-if="row.format"> · {{ row.format }}</template></span>
                    </span>
                    <template v-if="settings.view === 'listView'">
                      <span class="meta volume-field volume-date"><time v-if="row.book.metadata.releaseDate" :datetime="row.book.metadata.releaseDate">{{ row.book.metadata.releaseDate }}</time><template v-else>—</template></span>
                      <span class="meta volume-field volume-pages">{{ row.book.media.pagesCount ? t('seriesVolumePageCount', { pages: row.book.media.pagesCount }) : '—' }}</span>
                      <span class="meta volume-field volume-size">{{ row.book.size || '—' }}</span>
                    </template>
                    <span class="meta volume-progress">{{ progressLabel(row.book) }}</span>
                    <template v-if="settings.view === 'covers' && volumeStatus(row.book) === 'reading' && row.book.media.pagesCount">
                      <span class="fr-progress" aria-hidden="true"><i :style="{ width: progressPercent(row.book) + '%' }" /></span>
                    </template>
                  </RouterLink>
                  <CatalogDirectRead v-if="canStream(currentUser)" :book="row.book" />
                </div>
              </template>
            </div>
            <nav v-if="volumePages > 1" class="fr-actions volume-paging" :aria-label="t('paging')">
              <button type="button" class="fr-button" :disabled="volumePage === 0" @click="changeVolumePage(volumePage - 1)">{{ t('previousPage') }}</button>
              <span class="meta">{{ t('pageOf', { page: volumePage + 1, pages: volumePages }) }}</span>
              <button type="button" class="fr-button" :disabled="volumePage + 1 >= volumePages" @click="changeVolumePage(volumePage + 1)">{{ t('nextPage') }}</button>
            </nav>
          </div>
          <ShelfFilterPanel v-if="volumeFilterOpen" books :book-dimensions="volumeDimensions" :filters="volumeFilters"
            :result="volumeFacets" :total="visibleVolumes.length" :title="seriesTitle(series, titles)"
            :admin="admin" :saving="false" notice="" error="" @close="closeVolumeFilters"
            @clear="volumeFilters = parseShelfFilters(undefined, false)" @pick="toggleVolumePick" @mode="setVolumeMode" />
        </div>
      </section>

      <details ref="facts" class="series-facts fr-section" :open="factsOpen">
        <summary @click.prevent="setFactsOpen(!factsOpen)">{{ t('seriesFacts') }}</summary>
        <dl class="fr-facts">
          <template v-if="aliases.length"><dt>{{ t('seriesFactsAliases') }}</dt><dd>{{ aliases.join(' · ') }}</dd></template>
          <template v-if="factLanguage"><dt>{{ t('seriesFactsLanguage') }}</dt><dd>{{ factLanguage }}</dd></template>
          <template v-if="series.metadata.ageRating != null"><dt>{{ t('seriesFactsRating') }}</dt>
            <dd>{{ facetLabel('ageRating', String(series.metadata.ageRating)) }}</dd>
          </template>
          <template v-if="direction"><dt>{{ t('seriesFactsDirection') }}</dt><dd>{{ direction }}</dd></template>
          <template v-if="series.metadata.publisher"><dt>{{ t('publisher') }}</dt><dd>{{ series.metadata.publisher }}</dd></template>
          <template v-if="summaryVolume"><dt>{{ t('seriesFactsSummaryFrom') }}</dt>
            <dd>{{ t('seriesFactsSummaryFallback', { volume: t('volume', { number: summaryVolume }) }) }}</dd>
          </template>
          <template v-if="factAuthors.length"><dt>{{ t('author') }}</dt><dd>{{ factAuthors.join(' · ') }}</dd></template>
          <template v-if="factLinks.length"><dt>{{ t('seriesFactsLinks') }}</dt><dd class="fr-tags">
            <a v-for="(link, index) in factLinks" :key="index" class="fr-text-link" :href="link.url" target="_blank" rel="noopener noreferrer">
              {{ link.label || link.url }} ↗
            </a>
          </dd></template>
          <template v-if="series.url"><dt>{{ t('seriesFactsFolder') }}</dt><dd class="meta">{{ series.url }}</dd></template>
          <template v-if="series.created"><dt>{{ t('seriesFactsAddedLabel') }}</dt><dd class="meta">{{ series.created.slice(0, 10) }}</dd></template>
          <template v-if="series.lastModified"><dt>{{ t('seriesFactsModifiedLabel') }}</dt><dd class="meta">{{ series.lastModified.slice(0, 10) }}</dd></template>
        </dl>
      </details>

      <ExternalDetails :series-id="id" :books-count="series.booksCount" :admin="admin" />

      <section v-if="collections.length || memberLists.length" class="fr-section">
        <header class="fr-section-head"><h2>{{ t('containingGroups') }}</h2></header>
        <div class="fr-actions">
          <RouterLink v-for="collection in collections" :key="collection.id" class="fr-button" :to="{ name: 'collection', params: { id: collection.id } }">{{ collection.name }}</RouterLink>
          <RouterLink v-for="list in memberLists" :key="list.id" class="fr-button" :to="{ name: 'readlist', params: { id: list.id } }">{{ list.name }}</RouterLink>
        </div>
      </section>
      <section v-if="related.length" class="fr-section">
        <header class="fr-section-head">
          <h2>{{ t('sameAuthor') }}</h2>
          <RouterLink class="fr-text-link" :to="authorRoute(authors[0], series.libraryId)">{{ t('creatorAllWorks') }}</RouterLink>
        </header>
        <div class="fr-grid">
          <RouterLink v-for="item in related" :key="item.id" :to="seriesRoute(item.id)">
            <CoverImage :src="item.booksCount ? seriesThumbnail(item.id) : undefined" :new-since="seriesArrival(item)" />
            <b>{{ seriesTitle(item, titles) }}</b>
          </RouterLink>
        </div>
      </section>
    </template>
  </article>
</template>

<style scoped>
/* 2026-12-09 UI 精度 A：按钮分三级（主按钮红色实心 → 从第 1 卷细黑框 → 其余无框文字），位置不变 */
.act-glyph { font-style: normal; color: var(--faint); }
.act-glyph.favorite::before { content: "♡"; }
.act-glyph.want::before { content: "☆"; }
.act-glyph.hidden::before { content: "⊘"; }
[aria-pressed=true] > .act-glyph { color: var(--hanko); }
[aria-pressed=true] > .act-glyph.favorite::before { content: "♥"; }
[aria-pressed=true] > .act-glyph.want::before { content: "★"; }
.fr-actions { align-items: center; gap: 4px; }
.fr-actions > .primary { margin-inline-end: 4px; }
.fr-actions > .second { border-color: var(--ink); background: none; }
.fr-actions > .fr-chip,
.fr-actions > :deep(.fr-button:not(.primary):not(.second)),
.fr-actions :deep(summary.fr-button) { border-color: transparent; background: none; color: var(--dim); padding-inline: 8px; }
.fr-actions > .fr-chip:hover,
.fr-actions > :deep(.fr-button:not(.primary):not(.second):hover),
.fr-actions :deep(summary.fr-button:hover) { border-color: transparent; color: var(--text); }
.fr-actions > .fr-chip[aria-pressed=true] { border-color: transparent; color: var(--text); }
.act-sep { width: 1px; height: 18px; margin-inline: 6px; background: var(--line); }
.series-cover :deep(.picture) { border-color: var(--line); box-shadow: 0 12px 30px rgba(0, 0, 0, .18); }
.fr-facts .fr-chip { border-color: transparent; background: var(--raised-2); }
.fr-section-head { border-bottom-width: 1px; border-bottom-color: var(--line); }
.series-cover { position: relative; }
.series-cover .stamp { position: absolute; top: 5px; right: -6px; width: auto; padding: 0 7px; font-size: 13px; }
.fr-actions .fr-chip { min-height: 36px; }
.series-summary { margin-top: 16px; max-width: 74ch; }
.series-summary summary { cursor: pointer; color: var(--dim); }
.series-summary p { white-space: pre-line; }
.series-progress { display: flex; flex-wrap: wrap; align-items: baseline; gap: 6px 12px; margin-top: 18px; max-width: 480px; }
.series-expected { margin-block: 6px; }
.series-missing { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 12px; margin-block: 12px; }
.series-missing .fr-chip, .missing-volume { color: var(--warn); }
.series-facts { border: 1px solid var(--line); background: var(--raised); }
.series-facts summary { padding: 10px 14px; cursor: pointer; font: 600 17px var(--serif); }
.series-facts .fr-facts { margin: 0; padding: 4px 14px 14px; overflow-wrap: anywhere; }
.volume-layout.has-filter { display: grid; align-items: start; grid-template-columns: minmax(0, 1fr) minmax(235px, 300px); gap: var(--gap); }
@media (max-width: 760px) { .volume-layout.has-filter { display: block; } }
.missing-cover { display: block; width: 100%; aspect-ratio: 2 / 3; border: 1px dashed var(--warn); }
.missing-volume .volume-name { margin-block: 5px; }
.volume-paging { justify-content: center; margin-block: 10px; }
.volume-tools { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin-inline-start: auto; font-size: 13px; }
.volume-tools .fr-switch { margin-inline-start: 0; border-color: transparent; }
.volume-tools .fr-switch button[aria-pressed=true] { color: var(--text); background: none; box-shadow: inset 0 -2px 0 var(--text); }
.volume-tools > .fr-button, .volume-sort > .fr-button { border-color: transparent; background: none; color: var(--dim); }
.volume-tools > .fr-button:hover, .volume-sort > .fr-button:hover { color: var(--text); }
.volume-tools .fr-switch > button { min-height: 34px; }
.volume-select {
  min-height: 36px; padding: 4px 8px; border: 1px solid transparent; background: none; color: var(--dim); font: inherit;
}
.volume-sort { position: relative; }
.volume-sort-panel {
  position: absolute; z-index: 4; inset: calc(100% + 4px) 0 auto auto; width: min(220px, calc(100vw - 32px)); padding: 5px 0;
  border: 1px solid var(--ink); background: var(--paper); box-shadow: var(--shadow);
}
.volume-sort-panel button { display: flex; justify-content: space-between; align-items: center; width: 100%; padding: 7px 12px; }
.volume-sort-panel button:hover { color: var(--hanko); }
.volume-sort-panel button[aria-pressed=true] { background: var(--raised); box-shadow: inset 3px 0 var(--hanko); }
.volume-sort-panel hr { border: 0; border-top: 1px solid var(--line); margin: 4px 0; }
.volume-card, .volume-cover { position: relative; min-width: 0; }
.volume-cover, .volume-covers .volume-row { display: block; }
.volume-row:hover b { color: var(--hanko); }
.volume-row.focused { outline: 2px solid var(--hanko); outline-offset: 2px; background: var(--raised); }
.volume-row.done .picture { opacity: .42; }
.volume-name, .volume-name > .meta, .volume-covers .volume-progress { display: block; }
.volume-covers .fr-progress { margin-block-start: 5px; }
.volume-list .volume-row {
  display: grid; grid-template-columns: 40px minmax(0, 1fr) minmax(92px, 13%) minmax(52px, 9%) minmax(62px, 10%) minmax(70px, 10%);
  align-items: center; gap: 10px 14px; padding: calc(8px + (var(--row-y) - 16px) / 2) 4px; border-bottom: 1px solid var(--line);
}
.volume-list .volume-columns { color: var(--dim); border-color: var(--line); font-size: 12px; }
.volume-list :is(.volume-field, .volume-progress, .volume-columns > :nth-child(n + 3)) { text-align: end; }
@container room (max-width: 720px) { .series-cover { width: 58%; max-width: 240px; justify-self: center; } }
@container room (max-width: 620px) {
  .volume-tools { position: relative; margin-inline-start: 0; flex-basis: 100%; }
  .volume-sort { position: static; }
  .volume-sort-panel { inset-inline: 0 auto; }
  .volume-list .volume-columns { display: none; }
  .volume-list .volume-row {
    grid-template-columns: 36px repeat(3, minmax(0, 1fr));
    grid-template-areas: "cover name name name" "cover date pages progress" "cover size size size";
    justify-items: start; gap: 2px 8px;
  }
  .volume-list .volume-cover { grid-area: cover; width: 100%; }
  .volume-list .volume-name { grid-area: name; }
  .volume-list .volume-date { grid-area: date; }
  .volume-list .volume-pages { grid-area: pages; }
  .volume-list .volume-size { grid-area: size; }
  .volume-list .volume-progress { grid-area: progress; }
  .volume-list :is(.volume-field, .volume-progress) { text-align: start; }
}
</style>
