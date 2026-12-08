<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { RouterLink, useRoute, useRouter } from 'vue-router'
import { bookThumbnail, listBookAuthors, listBookTags, listFilteredBooks, type Author, type Book } from '../api/books'
import { describeApiError } from '../api/client'
import { displayTitles, type DisplayTitles } from '../api/ext'
import { listLibraries, type Library } from '../api/libraries'
import { readPreferences, updateBookState, updatePreferences } from '../api/personal'
import { favoriteIds } from '../api/triage'
import { canStream } from '../api/users'
import CatalogBadges from '../components/catalog/CatalogBadges.vue'
import CatalogDirectRead from '../components/catalog/CatalogDirectRead.vue'
import CoverImage from '../components/catalog/CoverImage.vue'
import AddToReadlistModal from '../components/collections/AddToReadlistModal.vue'
import BulkEditMetadataDrawer from '../components/find-read/BulkEditMetadataDrawer.vue'
import ShelfFilterPanel from '../components/shelf/ShelfFilterPanel.vue'
import ShelfWallTools from '../components/shelf/ShelfWallTools.vue'
import HideUndoToast from '../components/triage/HideUndoToast.vue'
import { parseShelfFilters, shelfCondition, shelfFilterCount, toggleShelfPick, type ModeDimension, type ShelfFilters, type ShelfPick } from '../lib/shelf-filters'
import { bookArrival } from '../lib/wall-arrivals'
import { changeHiddenBatch, useHiddenUndo } from '../lib/hidden-batch'
import { useWallLayout, useWallOverview, wallLibraryScope } from '../lib/shelf-wall'
import TriageNav from '../components/triage/TriageNav.vue'
import { t } from '../i18n'
import { bookRoute, bookTitle, libraryBooksRoute, progressPercent, readable } from '../lib/catalog'
import { libraryPrefs, pinnedUserLibraries } from '../lib/client-settings'
import { orderLibraries } from '../lib/library-prefs'
import { currentUser } from '../router'

const PAGE_SIZE = 60

const sortOptions = [
  { value: 'createdDate,desc', labelKey: 'booksSortAdded' },
  { value: 'readProgress.readDate,desc', labelKey: 'booksSortRead' },
  { value: 'metadata.releaseDate,desc', labelKey: 'booksSortRelease' },
  { value: 'metadata.title,asc', labelKey: 'booksSortTitle' },
  { value: 'media.pagesCount,desc', labelKey: 'booksSortPages' },
  { value: 'fileSize,desc', labelKey: 'booksSortSize' },
] as const

const readOptions = [
  { value: '', labelKey: 'filterAny' },
  { value: 'UNREAD', labelKey: 'triageUnread' },
  { value: 'IN_PROGRESS', labelKey: 'reading' },
  { value: 'READ', labelKey: 'read' },
] as const

type SortOption = (typeof sortOptions)[number]['value']

const route = useRoute()
const router = useRouter()
const id = String(route.params.id ?? 'all')
const isPinned = id === 'pinned'
const libraryId = id === 'all' || isPinned ? '' : id
const libraryScope = computed(() => wallLibraryScope(id))
const indexQuery = { library: libraryId || undefined }
const { layout, layoutError, savingLayout, restoreLayout, saveLayout } = useWallLayout(id)
const admin = computed(() => Boolean(currentUser.value?.roles.includes('ADMIN')))

const libraries = ref<Library[]>([])
const titles = ref<DisplayTitles>({ books: {}, series: {} })
const availableTags = ref<string[]>([])
const availableAuthors = ref<Author[]>([])

const sort = ref<SortOption>('createdDate,desc')
const savingSort = ref(false)
const sortError = ref('')
const sortKey = 'shelfBookSort.' + id
const filters = computed(() => parseShelfFilters(route.query.filters ?? { read: route.query.read }, admin.value))
const read = computed(() => typeof filters.value.read === 'string' ? filters.value.read : '')
const filterOpen = ref(false)
const filterButton = ref<HTMLButtonElement>()
const filterError = ref('')
const filterOptions = computed(() => ({
  total: totalElements.value,
  facets: {
    tag: availableTags.value.map(value => ({ value })),
    author: availableAuthors.value.map(value => ({ value })),
  },
}))
const condition = computed(() => shelfCondition(filters.value, '', false))
const overviewCriteria = computed(() => JSON.stringify([condition.value, filters.value.hideReadExceptFavorites]))
const filterCount = computed(() => shelfFilterCount({ ...filters.value, read: '' }))
function writeFilters(changes: Partial<ShelfFilters>) {
  void router.replace({ query: {
    ...route.query, read: undefined, filters: JSON.stringify({ ...filters.value, ...changes }),
  } })
}
function togglePick(pick: ShelfPick) {
  writeFilters({ picks: toggleShelfPick(filters.value.picks, pick) })
}
function toggleMode(dimension: ModeDimension, all: boolean) {
  const remaining = filters.value.all.filter(mode => mode !== dimension)
  writeFilters({ all: all ? [...remaining, dimension] : remaining })
}
function clearFilters() {
  void router.replace({ query: { ...route.query, read: undefined, filters: undefined } })
}
function closeFilters() {
  filterOpen.value = false
  filterButton.value?.focus({ preventScroll: true })
}

const books = ref<Book[]>([])
const favorites = ref<Set<string>>(new Set())
const nextPage = ref(0)
const totalElements = ref(0)
const totalPages = ref(0)
const busy = ref(true)
const loadingMore = ref(false)
const initialized = ref(false)
const blocked = ref(false)
const overviewEnabled = computed(() => initialized.value && !blocked.value)
const revision = ref(0)
const overviewRevision = ref(0)
const { feed, counts } = useWallOverview(overviewEnabled, libraryScope, async (key, signal) => {
  const query = new URLSearchParams({ size: '1', wall_feed: key })
  if (libraryScope.value !== undefined) query.set('library_id', libraryScope.value)
  if (filters.value.hideReadExceptFavorites) query.set('hide_read_except_favorites', 'true')
  const result = await listFilteredBooks(query, condition.value, signal)
  return result.totalElements
}, overviewRevision, overviewCriteria)
const error = ref('')
const mutationError = ref('')

const editing = ref(false)
const selectedIds = ref<Set<string>>(new Set())
const hiding = ref(false)
const { pending: hiddenUndo, rememberHidden, restoreHidden } = useHiddenUndo(updateBookState)
const readlistOpen = ref(false)
const bulkEditOpen = ref(false)

const sentinelRef = ref<HTMLElement | null>(null)

const pageController = new AbortController()
let loadController: AbortController | undefined

function abortLoad() {
  loadController?.abort()
  loadController = undefined
}

onBeforeUnmount(() => {
  pageController.abort()
  abortLoad()
})

const title = computed(() => (
  isPinned ? t('wallPinnedTitle') : libraryId
    ? libraries.value.find(library => library.id === libraryId)?.name ?? t('libraries')
    : t('allLibraries')
))
const orderedLibraries = computed(() => orderLibraries(libraries.value, libraryPrefs.value))

const hasMore = computed(() => nextPage.value < totalPages.value)
const selectedBookIds = computed(() => [...selectedIds.value])
const selectedBooks = computed(() => books.value.filter(book => selectedIds.value.has(book.id)))

async function fetchPage(signal: AbortSignal) {
  const query = new URLSearchParams({ page: String(nextPage.value), size: String(PAGE_SIZE), sort: sort.value })
  if (libraryScope.value !== undefined) query.set('library_id', libraryScope.value)
  if (feed.value) query.set('wall_feed', feed.value)
  if (filters.value.hideReadExceptFavorites) query.set('hide_read_except_favorites', 'true')
  try {
    const result = await listFilteredBooks(query, condition.value, signal)
    if (signal.aborted) return
    const existing = new Set(books.value.map(book => book.id))
    books.value = [...books.value, ...result.content.filter(book => !existing.has(book.id))]
    totalElements.value = result.totalElements
    totalPages.value = result.totalPages
    nextPage.value += 1
  } catch (cause) {
    if (!signal.aborted) error.value = describeApiError(cause)
  }
}

async function resetAndLoad(preserveSelection = false) {
  if (!initialized.value || blocked.value) return
  abortLoad()
  const request = new AbortController()
  loadController = request

  books.value = []
  nextPage.value = 0
  totalElements.value = 0
  totalPages.value = 0
  error.value = ''
  mutationError.value = ''
  if (!preserveSelection) selectedIds.value = new Set()
  busy.value = true
  loadingMore.value = false

  await fetchPage(request.signal)
  if (!request.signal.aborted) busy.value = false
}

async function loadMore() {
  if (!initialized.value || blocked.value || busy.value || loadingMore.value || !hasMore.value || !loadController) return
  const request = loadController
  loadingMore.value = true
  await fetchPage(request.signal)
  if (!request.signal.aborted) loadingMore.value = false
}

watch([libraryScope, filterOpen, revision], (_, __, onCleanup) => {
  if (!filterOpen.value) return
  const request = new AbortController()
  const { signal } = request
  onCleanup(() => request.abort())
  availableTags.value = []
  availableAuthors.value = []
  filterError.value = ''
  if (libraryScope.value === '') return
  const showError = (cause: unknown) => { if (!signal.aborted) filterError.value = describeApiError(cause) }
  void listBookTags(libraryScope.value ?? '', signal).then(rows => {
    if (!signal.aborted) availableTags.value = rows
  }).catch(showError)
  void listBookAuthors(libraryScope.value ?? '', signal).then(rows => {
    if (!signal.aborted) availableAuthors.value = rows
  }).catch(showError)
})

onMounted(async () => {
  const { signal } = pageController
  void displayTitles(signal).then(value => {
    if (!signal.aborted) titles.value = value
  }).catch(() => {})
  void favoriteIds('book', isPinned ? 'all' : id, signal).then(ids => {
    if (!signal.aborted) favorites.value = ids
  }).catch(() => {})
  const [libraryResult, prefsResult] = await Promise.allSettled([listLibraries(signal), readPreferences(signal)])
  if (signal.aborted) return
  if (libraryResult.status === 'fulfilled') {
    libraries.value = libraryResult.value
    if (libraryId && !libraries.value.some(library => library.id === libraryId)) {
      error.value = t('libraryUnavailable')
      blocked.value = true
    }
  } else {
    error.value = describeApiError(libraryResult.reason)
    blocked.value = true
  }
  if (prefsResult.status === 'fulfilled') {
    restoreLayout(prefsResult.value)
    const saved = sortOptions.find(option => option.value === prefsResult.value[sortKey])
    if (saved) sort.value = saved.value
  } else {
    sortError.value = describeApiError(prefsResult.reason)
  }
  initialized.value = true
  if (blocked.value) busy.value = false
})

watch([initialized, libraryScope, sort, condition, feed, revision], () => {
  if (!initialized.value || blocked.value) return
  void resetAndLoad()
})

async function saveSort(next: SortOption) {
  if (savingSort.value || sort.value === next) return
  const previous = sort.value
  sort.value = next
  savingSort.value = true
  sortError.value = ''
  try {
    await updatePreferences({ [sortKey]: next })
  } catch (cause) {
    sort.value = previous
    sortError.value = describeApiError(cause)
  } finally {
    savingSort.value = false
  }
}

watch(sentinelRef, (el, _, onCleanup) => {
  if (!el || typeof IntersectionObserver === 'undefined') return
  const observer = new IntersectionObserver(entries => {
    if (entries.some(entry => entry.isIntersecting)) void loadMore()
  }, { rootMargin: '160px 0px' })
  observer.observe(el)
  onCleanup(() => observer.disconnect())
})

function toggleSelect(bookId: string) {
  const next = new Set(selectedIds.value)
  if (next.has(bookId)) next.delete(bookId)
  else next.add(bookId)
  selectedIds.value = next
}

function selectVisiblePage() {
  const next = new Set(selectedIds.value)
  for (const book of books.value) next.add(book.id)
  selectedIds.value = next
}

function clearSelection() {
  selectedIds.value = new Set()
}

function finishEditing() {
  editing.value = false
  clearSelection()
}

async function hideSelected() {
  if (hiding.value || !selectedIds.value.size) return
  hiding.value = true
  mutationError.value = ''
  try {
    const { succeeded, failed, firstError } = await changeHiddenBatch(updateBookState, [...selectedIds.value], true)
    if (pageController.signal.aborted) return
    if (succeeded.length) {
      const done = new Set(succeeded)
      const removed = books.value.filter(book => done.has(book.id)).length
      books.value = books.value.filter(book => !done.has(book.id))
      totalElements.value = Math.max(0, totalElements.value - removed)
      const remaining = new Set(selectedIds.value)
      for (const bookId of succeeded) remaining.delete(bookId)
      selectedIds.value = remaining
      overviewRevision.value++
      rememberHidden(succeeded)
    }
    if (failed.length) mutationError.value = describeApiError(firstError)
  } finally {
    if (!pageController.signal.aborted) hiding.value = false
  }
}

async function undoHidden() {
  if (hiding.value || !hiddenUndo.value) return
  const { signal } = pageController
  hiding.value = true
  mutationError.value = ''
  try {
    const result = await restoreHidden(signal)
    if (!result || signal.aborted) return
    if (result.succeeded.length) {
      overviewRevision.value++
      await resetAndLoad(true)
    }
    if (!signal.aborted && result.failed.length) mutationError.value = describeApiError(result.firstError)
  } finally {
    if (!signal.aborted) hiding.value = false
  }
}

function onReadlistSaved() {
  readlistOpen.value = false
  clearSelection()
}

function onBulkSaved() {
  bulkEditOpen.value = false
  revision.value++
  overviewRevision.value++
}
</script>

<template>
  <section class="shelf">
    <HideUndoToast v-if="hiddenUndo" :count="hiddenUndo.ids.length" :busy="hiding" :raised="editing && selectedIds.size > 0" @undo="undoHidden" />
    <header class="shelf-heading">
      <h1>{{ title }}</h1>
      <span v-if="!busy && !error" class="meta">
        <template v-if="isPinned && pinnedUserLibraries.length">{{ pinnedUserLibraries.map(library => library.name).join(' · ') }} · </template>
        {{ t('bookCount', { count: totalElements }) }}
      </span>
    </header>
    <nav class="shelf-nav" :aria-label="t('browseCatalog')">
      <RouterLink :to="libraryBooksRoute()">{{ t('allLibraries') }}</RouterLink>
      <RouterLink v-if="pinnedUserLibraries.length" :to="libraryBooksRoute('pinned')">{{ t('wallPinned') }}</RouterLink>
      <RouterLink v-for="library in orderedLibraries" :key="library.id" :to="libraryBooksRoute(library.id)">
        {{ library.name }}
      </RouterLink>
      <RouterLink :to="{ name: 'collections', query: indexQuery }">{{ t('collections') }}</RouterLink>
      <RouterLink :to="{ name: 'readlists', query: indexQuery }">{{ t('indexReadlists') }}</RouterLink>
      <RouterLink :to="{ name: 'rank' }">{{ t('rank') }}</RouterLink>
      <RouterLink v-if="!libraries.length && !busy && admin" :to="{ name: 'admin' }">
        {{ t('manageLibraries') }}
      </RouterLink>
    </nav>

    <TriageNav :library="id" />

    <div v-if="!blocked" class="filters">
      <span class="g1b-seg">
        <button
          v-for="opt in sortOptions"
          :key="opt.value"
          type="button"
          :aria-pressed="sort === opt.value"
          :disabled="!initialized || savingSort || Boolean(feed)"
          @click="saveSort(opt.value)"
        >
          {{ t(opt.labelKey) }}
        </button>
      </span>
      <span class="g1b-seg">
        <button
          v-for="opt in readOptions"
          :key="opt.value"
          type="button"
          :aria-pressed="read === opt.value"
          @click="writeFilters({ read: opt.value })"
        >
          {{ t(opt.labelKey) }}
        </button>
      </span>
      <button ref="filterButton" type="button" class="fr-button" :aria-label="t('shelfFilters')" :aria-expanded="filterOpen" @click="filterOpen = !filterOpen">
        {{ t('shelfFilters') }} <b v-if="filterCount">{{ filterCount }}</b>
      </button>
      <button
        v-if="!editing && books.length"
        type="button"
        class="g1b-btn ghost books-edit-btn"
        @click="editing = true"
      >
        {{ t('triageEdit') }}
      </button>
    </div>
    <ShelfWallTools v-if="!blocked" :layout="layout" :counts="counts" :feed="feed"
      :disabled="!initialized || savingLayout" @layout="saveLayout" />

    <div class="shelf-layout" :class="{ 'has-filter': filterOpen && !blocked }">
      <div>
        <div v-if="editing && !blocked" class="sel-toolbar">
          <span class="meta">{{ t('bulkSelectedBooksCount', { count: selectedIds.size }) }}</span>
          <button type="button" class="g1b-chip" :disabled="!books.length" @click="selectVisiblePage">
            {{ t('bulkSelectPage') }}
          </button>
          <button type="button" class="g1b-chip" :disabled="!selectedIds.size" @click="clearSelection">
            {{ t('bulkClearSelect') }}
          </button>
          <button type="button" class="g1b-btn" @click="finishEditing">{{ t('triageDone') }}</button>
        </div>

        <p v-if="mutationError" role="alert" class="notice">{{ mutationError }}</p>
        <p v-if="sortError || layoutError" role="alert" class="notice">{{ sortError || layoutError }}</p>
        <p v-if="error" role="alert" class="notice">{{ error }}</p>
        <p v-else-if="busy" role="status" class="notice">{{ t('loading') }}</p>
        <p v-else-if="!books.length" class="notice">{{ t('shelfEmpty') }}</p>

        <div v-if="books.length" class="books" :class="'wall-layout-' + layout">
          <div
            v-for="book in books"
            :key="book.id"
            class="bk-cell bk catalog-card-actions"
            :class="{ sel: editing && selectedIds.has(book.id), 'is-read': book.readProgress?.completed }"
          >
            <button
              v-if="editing"
              type="button"
              class="ck"
              :aria-label="t('bulkSelectItem', { title: bookTitle(book, titles) })"
              :aria-pressed="selectedIds.has(book.id)"
              @click.prevent.stop="toggleSelect(book.id)"
            >
              {{ selectedIds.has(book.id) ? '✓' : '' }}
            </button>
            <RouterLink
              class="bk-link"
              :class="{ 'wall-list-row': layout === 'list' }"
              :to="bookRoute(book.id)"
              :tabindex="editing ? -1 : undefined"
              @click="event => { if (editing) { event.preventDefault(); toggleSelect(book.id) } }"
            >
              <div class="book-cover-status">
                <CoverImage
                  class="bk-cov"
                  :src="readable(book) ? bookThumbnail(book.id) : undefined"
                  :alt="bookTitle(book, titles)"
                  :unread="!book.readProgress"
                  :new-since="bookArrival(book)"
                  :small-ribbon="layout === 'list'"
                  :library-label="isPinned && layout !== 'list' ? libraries.find(library => library.id === book.libraryId)?.name : undefined"
                />
                <CatalogBadges :read="book.readProgress?.completed" :favorite="favorites.has(book.id)"
                  :bad="book.media.status === 'ERROR' || book.media.status === 'UNSUPPORTED'" />
              </div>
              <template v-if="layout === 'list'">
                <span class="wall-row-title"><strong>{{ bookTitle(book, titles) }}</strong>
                  <small v-if="isPinned" class="meta">{{ libraries.find(library => library.id === book.libraryId)?.name }}</small>
                </span>
                <span class="wall-row-author">{{ [...new Set(book.metadata.authors.map(author => author.name))].join(' · ') }}</span>
                <span class="meta">{{ t('seriesVolumePageCount', { pages: book.media.pagesCount }) }}</span>
                <span class="meta">{{ book.readProgress?.completed ? t('read') : book.readProgress ? progressPercent(book) + '%' : t('unread') }}</span>
              </template>
              <template v-else>
                <span class="t">{{ bookTitle(book, titles) }}</span>
                <span class="s">
                  {{ book.seriesTitle }}<template v-if="book.created"> · {{ book.created.slice(5, 10) }}</template>
                </span>
                <span v-if="book.readProgress && !book.readProgress.completed" class="prog">
                  <i :style="{ width: progressPercent(book) + '%' }" />
                </span>
              </template>
            </RouterLink>
            <CatalogDirectRead v-if="!editing && canStream(currentUser)" :book="book" />
          </div>
        </div>

        <div v-if="!busy && !error && (hasMore || books.length > 0)" ref="sentinelRef" class="books-sentinel">
          <button
            v-if="hasMore"
            type="button"
            class="g1b-chip"
            :disabled="loadingMore"
            @click="loadMore()"
          >
            {{ loadingMore ? t('booksLoadingMore') : t('booksScrollMore', { loaded: books.length, total: totalElements }) }}
          </button>
          <span v-else class="g1b-chip">{{ t('booksLoadedAll', { total: totalElements }) }}</span>
        </div>

        <div v-if="editing && selectedIds.size > 0" class="selbar" data-testid="books-selbar">
          <span>{{ t('bulkSelectedBooksCount', { count: selectedIds.size }) }}</span>
          <span class="selbar-spacer" />
          <button type="button" class="g1b-btn" @click="readlistOpen = true">{{ t('addToList') }}</button>
          <button v-if="admin" type="button" class="g1b-btn primary" @click="bulkEditOpen = true">
            {{ t('bulkEditMetadata') }}
          </button>
          <button type="button" class="g1b-btn" :disabled="hiding" @click="hideSelected">{{ t('bulkHideAction') }}</button>
        </div>

      </div>
      <ShelfFilterPanel v-if="filterOpen && !blocked" books show-read-favorites :filters="filters" :result="filterOptions"
        :total="totalElements" :title="title" :admin="admin" :saving="false" notice="" :error="filterError"
        @close="closeFilters" @clear="clearFilters" @pick="togglePick" @mode="toggleMode"
        @read-favorites="writeFilters({ hideReadExceptFavorites: !filters.hideReadExceptFavorites })" />
    </div>

    <AddToReadlistModal
      :open="readlistOpen"
      :book-ids="selectedBookIds"
      @close="readlistOpen = false"
      @saved="onReadlistSaved"
    />
    <BulkEditMetadataDrawer
      :open="bulkEditOpen"
      entity="books"
      :books="selectedBooks"
      @close="bulkEditOpen = false"
      @saved="onBulkSaved"
    />
  </section>
</template>

<style scoped>
.shelf { container: shelf / inline-size; }
.shelf-heading { display: flex; flex-wrap: wrap; align-items: baseline; gap: 16px; padding: 14px 0 20px; border-bottom: 2px solid var(--ink); }
h1 { font: clamp(28px, 4cqw, 44px)/1.15 var(--serif); overflow-wrap: anywhere; }
.shelf-heading span { overflow-wrap: anywhere; }
.shelf-nav { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; margin-block: 14px; }
.shelf-nav a { padding: 4px 11px; background: var(--raised); border: 1px solid var(--line); overflow-wrap: anywhere; max-width: 100%; }
.shelf-nav a:hover, .shelf-nav .router-link-exact-active { border-color: var(--ink); color: var(--hanko); }
.g1b-seg { max-width: 100%; }
.shelf-layout.has-filter { display: grid; grid-template-columns: minmax(0, 1fr) minmax(235px, 300px); gap: var(--gap); }
@media (max-width: 760px) { .shelf-layout.has-filter { display: block; } }
.books-edit-btn { margin-left: auto; min-height: 32px; }
.sel-toolbar { margin-top: 10px; }
.book-cover-status { position: relative; }
.bk-link { display: block; min-width: 0; }
.notice { padding-block: 12px; color: var(--dim); }
[role=alert] { color: var(--error-text); }
</style>
