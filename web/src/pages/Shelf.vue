<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { listLibraries, type Library } from '../api/libraries'
import { listRrLibraries, type RrLibrary } from '../api/doujin'
import type { Series } from '../api/series'
import { collectionSeries, collectionThumbnail, getCollection, listCollections, type Collection } from '../api/collections'
import { displayTitles, type DisplayTitles } from '../api/ext'
import { readPreferences, updatePreferences, updateSeriesState } from '../api/personal'
import { favoriteIds } from '../api/triage'
import { listFilteredSeries, seriesFacets, type SeriesFacets } from '../api/series-facets'
import { facetKey, facetLabel, parseShelfFilters, readStatuses, shelfCondition, shelfDimensions, shelfFilterCount, toggleShelfPick, unavailableOnly, type ModeDimension, type ReadStatus, type ShelfFilters, type ShelfPick } from '../lib/shelf-filters'
import ShelfFilterPanel from '../components/shelf/ShelfFilterPanel.vue'
import ShelfWallTools from '../components/shelf/ShelfWallTools.vue'
import IndexLibrarySelect from '../components/shelf/IndexLibrarySelect.vue'
import { describeApiError } from '../api/client'
import { clearFlashNotice, clientSettingsState, effectiveSeriesGroups, landingPrefs, libraryPrefs, pinnedUserLibraries } from '../lib/client-settings'
import { useWallLayout, useWallOverview, wallLibraryScope } from '../lib/shelf-wall'
import { changeHiddenBatch, useHiddenUndo } from '../lib/hidden-batch'
import { groupSeriesByInitial } from '../lib/g5-settings'
import { landingRoute, orderLibraries } from '../lib/library-prefs'
import { roomPreferences } from '../lib/room-preferences'
import { currentUser } from '../router'
import { libraryRoute, seriesTitle } from '../lib/catalog'
import CoverImage from '../components/catalog/CoverImage.vue'
import HideUndoToast from '../components/triage/HideUndoToast.vue'
import SeriesCard from '../components/catalog/SeriesCard.vue'
import AddToCollectionModal from '../components/collections/AddToCollectionModal.vue'
import AddToReadlistModal from '../components/collections/AddToReadlistModal.vue'
import CollectionDetailEditor from '../components/collections/CollectionDetailEditor.vue'
import CreateCollectionModal from '../components/collections/CreateCollectionModal.vue'
import BulkEditMetadataDrawer from '../components/find-read/BulkEditMetadataDrawer.vue'
import EditBar from '../components/triage/EditBar.vue'
import EditMark from '../components/triage/EditMark.vue'
import TriageNav from '../components/triage/TriageNav.vue'
import DoujinWall from '../components/doujin/DoujinWall.vue'
import { t } from '../i18n'

const route = useRoute()
const router = useRouter()
const id = String(route.params.id ?? '')
const isLibrary = route.name === 'library'
const isCollection = route.name === 'collection'
const isIndex = route.name === 'collections'
const isPinned = isLibrary && id === 'pinned'
const libraryId = isLibrary && id !== 'all' && !isPinned ? id : ''
const libraryScope = computed(() => isLibrary ? wallLibraryScope(id) : undefined)
const indexLibrary = computed(() => typeof route.query.library === 'string' ? route.query.library : undefined)
const indexQuery = computed(() => ({ library: libraryId || (isIndex ? indexLibrary.value : undefined) }))
const { layout, layoutError, savingLayout, restoreLayout, saveLayout } = useWallLayout(id)
const tag = computed(() => typeof route.query.tag === 'string' ? route.query.tag : '')
const admin = computed(() => Boolean(currentUser.value?.roles.includes('ADMIN')))
const controller = new AbortController()
const { signal } = controller
const favorites = ref<Set<string>>(new Set())

function changePage(next: number) {
  page.value = next
  window.scrollTo({ top: 0, behavior: 'instant' })
}

const sortOptions = [
  { key: 'title', field: 'metadata.titleSort', label: '书名' },
  { key: 'created', field: 'createdDate', label: '最近加入' },
  { key: 'updated', field: 'lastModifiedDate', label: '最近更新' },
  { key: 'release', field: 'booksMetadata.releaseDate', label: '发行日' },
  { key: 'books', field: 'booksCount', label: '卷数' },
  { key: 'folder', field: 'name', label: '文件夹名' },
  { key: 'random', field: 'random', label: '随机' },
] as const
const directions = ['asc', 'desc'] as const
const sorts = new Map(sortOptions.flatMap(option => directions.map(direction =>
  [option.key + '-' + direction, option.field + ',' + direction] as const)))
const sort = ref('title-asc')
const filters = computed(() => parseShelfFilters(route.query.filters, admin.value))
const readOpen = ref(false)
const readButton = ref<HTMLButtonElement>()
const readLabels = { UNREAD: 'unread', IN_PROGRESS: 'reading', READ: 'read' } as const
const selectedRead = computed(() => readStatuses.filter(status => Array.isArray(filters.value.read)
  ? filters.value.read.includes(status) : filters.value.read === status))
const ai = computed(() => filters.value.ai)
const hideRead = roomPreferences.hideRead
const panelOpen = ref(false)
const filterButton = ref<HTMLButtonElement>()
const filterResult = ref<SeriesFacets>()
const facetError = ref('')
const defaultNotice = ref('')
const savingFilters = ref(false)
const activeCount = computed(() => shelfFilterCount(filters.value) + Number(Boolean(tag.value)))
const overviewCondition = computed(() => shelfCondition(filters.value, tag.value, false))
const overviewCriteria = computed(() => JSON.stringify(overviewCondition.value))
const condition = computed(() => {
  const base = isLibrary && hideRead.value && !feed.value
    ? shelfCondition(filters.value, tag.value, true) : overviewCondition.value
  return isCollection ? { allOf: [base, { collectionId: { operator: 'is', value: id } }] } : base
})
const filterRequestKey = computed(() => JSON.stringify(condition.value))
const filterPreferenceKey = 'shelfFilters.' + id

function writeFilters(next: ShelfFilters, linkedTag = route.query.tag) {
  defaultNotice.value = ''
  return router.replace({ path: route.path, query: {
    ...route.query, tag: linkedTag || undefined, filters: JSON.stringify(next),
  } })
}

function changeFilters(patch: Partial<ShelfFilters>) {
  void writeFilters({ ...filters.value, ...patch })
}

function toggleRead(status: ReadStatus) {
  const selected = selectedRead.value
  const next = selected.includes(status) ? selected.filter(value => value !== status) : [...selected, status]
  changeFilters({ read: next.length ? next : '' })
}

function clearFilters() {
  void writeFilters(parseShelfFilters(undefined, admin.value), '')
}

function closeFilters() {
  panelOpen.value = false
  filterButton.value?.focus({ preventScroll: true })
}

function togglePick(next: ShelfPick) {
  changeFilters({ picks: toggleShelfPick(filters.value.picks, next) })
}

function setMode(dimension: ModeDimension, all: boolean) {
  const modes = filters.value.all.filter(mode => mode !== dimension)
  if (all) modes.push(dimension)
  changeFilters({ all: modes })
}

async function saveDefaultFilters() {
  savingFilters.value = true
  defaultNotice.value = ''
  try {
    await updatePreferences({ [filterPreferenceKey]: { filters: filters.value, tag: tag.value } })
    defaultNotice.value = t('saved')
  } catch (cause) {
    defaultNotice.value = describeApiError(cause)
  } finally {
    savingFilters.value = false
  }
}

const page = ref(0)
const count = ref(0)
const pages = ref(0)
const series = ref<Series[]>([])
const collections = ref<Collection[]>([])
const libraries = ref<Library[]>([])
const rrLibraries = ref<RrLibrary[]>([])
const currentRrLibrary = computed(() => (libraryId ? rrLibraries.value.find(lib => lib.id === libraryId) : undefined))
const isDoujinLibrary = computed(() => isLibrary && currentRrLibrary.value?.resolvedKind === 'doujin')
const showDoujinWall = computed(() => isDoujinLibrary.value && route.query.view !== 'series')
const collection = ref<Collection>()
const collectionEditing = ref(false)

function collectionEditingChanged(editing: boolean) {
  collectionEditing.value = editing
  if (editing) closeFilters()
}
const titles = ref<DisplayTitles>({ books: {}, series: {} })
const busy = ref(true)
const saving = ref(false)
const error = ref('')
const preferenceError = ref('')
const initialized = ref(false)
const blocked = ref(false)
const preferenceKey = 'shelfSort.' + id
const editing = ref(false)
const mutating = ref(false)
const revision = ref(0)
const overviewEnabled = computed(() => isLibrary && initialized.value && !blocked.value && !showDoujinWall.value)
const { feed, counts } = useWallOverview(overviewEnabled, libraryScope, async (key, signal) => {
  const query = new URLSearchParams({ size: '1', wall_feed: key, deleted: String(unavailableOnly(filters.value)) })
  if (libraryScope.value !== undefined) query.set('library_id', libraryScope.value)
  const result = await listFilteredSeries(query, overviewCondition.value, signal)
  return result.totalElements
}, revision, overviewCriteria)
const mutationError = ref('')
const { pending: hiddenUndo, rememberHidden, restoreHidden } = useHiddenUndo(updateSeriesState)
const selectedIds = ref<Set<string>>(new Set())
const createOpen = ref(false)
const addToCollectionOpen = ref(false)
const addToReadlistOpen = ref(false)
const bulkEditOpen = ref(false)

const selectedList = computed(() => [...selectedIds.value])
const selectedSeries = computed(() => series.value.filter(item => selectedIds.value.has(item.id)))
const orderedLibraries = computed(() => orderLibraries(libraries.value, libraryPrefs.value))
const flashNotice = clientSettingsState.flashNotice
const groupedSeries = computed(() =>
  groupSeriesByInitial(
    series.value,
    isLibrary && !feed.value && sort.value.startsWith('title-') ? effectiveSeriesGroups.value : 'none',
    item => seriesTitle(item, titles.value),
  ),
)

function clearSelection() {
  selectedIds.value = new Set()
}

function finishEditing() {
  editing.value = false
  clearSelection()
}

function toggleSelect(seriesId: string) {
  const next = new Set(selectedIds.value)
  if (next.has(seriesId)) next.delete(seriesId)
  else next.add(seriesId)
  selectedIds.value = next
}

function selectPage() {
  const next = new Set(selectedIds.value)
  for (const item of series.value) next.add(item.id)
  selectedIds.value = next
}

async function hideOne(item: { id: string; title: string }) {
  if (mutating.value) return
  mutating.value = true
  mutationError.value = ''
  series.value = series.value.filter(row => row.id !== item.id)
  if (selectedIds.value.has(item.id)) {
    const next = new Set(selectedIds.value)
    next.delete(item.id)
    selectedIds.value = next
  }
  try {
    await updateSeriesState(item.id, { hidden: true })
    if (!signal.aborted) rememberHidden([item.id], item.title)
  } catch (cause) {
    if (!signal.aborted) mutationError.value = describeApiError(cause)
  } finally {
    if (!signal.aborted) {
      mutating.value = false
      revision.value++
    }
  }
}

async function undoHidden() {
  if (mutating.value || !hiddenUndo.value) return
  mutating.value = true
  mutationError.value = ''
  try {
    const result = await restoreHidden(signal)
    if (!signal.aborted && result) {
      if (result.succeeded.length) revision.value++
      if (result.failed.length) mutationError.value = describeApiError(result.firstError)
    }
  } finally {
    if (!signal.aborted) mutating.value = false
  }
}

async function hideSelected() {
  if (mutating.value || !selectedIds.value.size) return
  mutating.value = true
  mutationError.value = ''
  try {
    const { succeeded, failed, firstError } = await changeHiddenBatch(updateSeriesState, [...selectedIds.value], true)
    if (!signal.aborted) {
      if (succeeded.length) {
        const doneSet = new Set(succeeded)
        series.value = series.value.filter(item => !doneSet.has(item.id))
        const remaining = new Set(selectedIds.value)
        for (const sid of succeeded) remaining.delete(sid)
        selectedIds.value = remaining
        rememberHidden(succeeded)
      }
      if (failed.length) mutationError.value = describeApiError(firstError)
    }
  } finally {
    if (!signal.aborted) {
      mutating.value = false
      revision.value++
    }
  }
}

async function refreshCollection() {
  if (!isCollection) return
  try {
    collection.value = await getCollection(id, signal)
  } catch (cause) {
    if (!signal.aborted) error.value = describeApiError(cause)
  }
  revision.value++
}

function onCollectionCreated() {
  createOpen.value = false
  revision.value++
}

function onBulkGroupSaved() {
  addToCollectionOpen.value = false
  addToReadlistOpen.value = false
  clearSelection()
}

function onBulkMetadataSaved() {
  bulkEditOpen.value = false
  clearSelection()
  revision.value++
}

const ownPath = route.path
const controlsDisabled = computed(() => !initialized.value || route.path !== ownPath)

const title = computed(() => {
  if (isIndex) return t('collections')
  if (isCollection) return collection.value?.name ?? t('collections')
  if (isPinned) return t('wallPinnedTitle')
  return libraryId ? libraries.value.find(library => library.id === libraryId)?.name ?? t('libraries') : t('allLibraries')
})

onMounted(async () => {
  if (!isIndex) {
    void displayTitles(signal).then(value => { titles.value = value }).catch(() => {})
  }
  if (isLibrary) {
    void favoriteIds('series', isPinned ? 'all' : id, signal).then(ids => {
      if (!signal.aborted) favorites.value = ids
    }).catch(() => {})
    const [libraryResult, prefsResult, rrResult] = await Promise.allSettled([
      listLibraries(signal),
      readPreferences(signal),
      listRrLibraries(signal),
    ])
    if (signal.aborted) return
    if (rrResult.status === 'fulfilled') rrLibraries.value = rrResult.value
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
      const saved = prefsResult.value[preferenceKey]
      if (typeof saved === 'string' && sorts.has(saved)) sort.value = saved
      const defaults = prefsResult.value[filterPreferenceKey] as { filters?: unknown; tag?: string } | undefined
      if (!Object.hasOwn(route.query, 'filters') && !tag.value && defaults?.filters && route.path === ownPath) {
        await writeFilters(parseShelfFilters(defaults.filters, admin.value), typeof defaults.tag === 'string' ? defaults.tag : undefined)
      }
    } else {
      preferenceError.value = describeApiError(prefsResult.reason)
    }
  }
  if (isCollection) {
    void listLibraries(signal).then(rows => {
      if (!signal.aborted) libraries.value = rows
    }).catch(() => {})
    try {
      collection.value = await getCollection(id, signal)
    } catch (cause) {
      if (!signal.aborted) error.value = describeApiError(cause)
      blocked.value = true
    }
  }
  if (signal.aborted) return
  initialized.value = true
  if (blocked.value) busy.value = false
})
onBeforeUnmount(() => { controller.abort(); clearFlashNotice() })

watch([filterRequestKey, sort, feed, libraryScope, indexLibrary], () => { page.value = 0 }, { flush: 'sync' })

watch([initialized, panelOpen, filterRequestKey, revision, feed, libraryScope], async (_, __, onCleanup) => {
  if (!initialized.value || !panelOpen.value || blocked.value) return
  const request = new AbortController()
  onCleanup(() => request.abort())
  facetError.value = ''
  const query = new URLSearchParams({ deleted: String(unavailableOnly(filters.value)) })
  if (libraryScope.value !== undefined) query.set('library_id', libraryScope.value)
  if (isLibrary && feed.value) query.set('wall_feed', feed.value)
  try {
    const result = await seriesFacets(query, condition.value, request.signal)
    if (!request.signal.aborted) filterResult.value = result
  } catch (cause) {
    if (!request.signal.aborted) facetError.value = describeApiError(cause)
  }
})

watch([initialized, page, sort, filterRequestKey, showDoujinWall, libraryScope, feed, indexLibrary, revision], async (next, previous, onCleanup) => {
  if (!initialized.value || blocked.value || showDoujinWall.value) return
  const request = new AbortController()
  onCleanup(() => request.abort())
  const cancelled = request.signal
  const refresh = next.slice(0, -1).every((value, index) => value === previous[index])
  if (!refresh) {
    busy.value = true
    collections.value = []
    series.value = []
  }
  error.value = ''
  try {
    if (isIndex) {
      const result = await listCollections(page.value, cancelled, indexLibrary.value)
      if (cancelled.aborted) return
      collections.value = result.content
      count.value = result.totalElements
      pages.value = result.totalPages
      return
    }
    const query = new URLSearchParams({
      page: String(page.value), size: '24', sort: sorts.get(sort.value) ?? 'metadata.titleSort,asc',
    })
    if (libraryScope.value !== undefined) query.set('library_id', libraryScope.value)
    if (isLibrary && feed.value) query.set('wall_feed', feed.value)
    query.set('deleted', String(unavailableOnly(filters.value)))
    if (isCollection) query.set('sort', collection.value?.ordered ? 'collection.number,asc' : 'metadata.titleSort,asc')
    const result = isCollection && !activeCount.value
      ? await collectionSeries(id, page.value, cancelled)
      : await listFilteredSeries(query, condition.value, cancelled)
    if (cancelled.aborted) return
    if (page.value > 0 && page.value >= result.totalPages) {
      page.value = Math.max(0, result.totalPages - 1)
      return
    }
    series.value = result.content
    count.value = result.totalElements
    pages.value = result.totalPages
  } catch (cause) {
    if (!cancelled.aborted) error.value = describeApiError(cause)
  } finally {
    if (!cancelled.aborted) busy.value = false
  }
})

async function saveSort(next: string) {
  if (!sorts.has(next)) return
  const previous = sort.value
  sort.value = next
  saving.value = true
  preferenceError.value = ''
  try {
    await updatePreferences({ [preferenceKey]: next })
  } catch (cause) {
    sort.value = previous
    preferenceError.value = describeApiError(cause)
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <section class="shelf">
    <header v-if="!(isCollection && collection && !blocked)" class="shelf-heading">
      <h1>{{ title }}</h1>
      <span v-if="!busy && !error" class="meta">
        <template v-if="isPinned && pinnedUserLibraries.length">{{ pinnedUserLibraries.map(library => library.name).join(' · ') }} · </template>
        {{ t(isIndex ? 'collectionCount' : 'seriesCount', { count }) }}
      </span>
      <IndexLibrarySelect v-if="isIndex" class="shelf-heading-action" />
      <button
        v-if="isIndex && admin"
        type="button"
        class="g1b-btn primary"
        @click="createOpen = true"
      >
        {{ t('createCollection') }}
      </button>
    </header>

    <nav class="shelf-nav" :aria-label="t('browseCatalog')">
      <RouterLink :to="libraryRoute()">{{ t('allLibraries') }}</RouterLink>
      <RouterLink v-if="isLibrary && pinnedUserLibraries.length" :to="libraryRoute('pinned')">{{ t('wallPinned') }}</RouterLink>
      <RouterLink v-for="library in orderedLibraries" :key="library.id" :to="landingRoute(library.id, landingPrefs[library.id])">
        {{ library.name }}
      </RouterLink>
      <RouterLink :to="{ name: 'collections', query: indexQuery }" :class="{ 'router-link-exact-active': isCollection }">
        {{ t('collections') }}
      </RouterLink>
      <RouterLink v-if="isLibrary || isIndex" :to="{ name: 'readlists', query: indexQuery }">{{ t('indexReadlists') }}</RouterLink>
      <RouterLink v-if="isLibrary" :to="{ name: 'rank' }">{{ t('rank') }}</RouterLink>
      <RouterLink v-if="isLibrary && !libraries.length && !busy && admin"
        :to="{ name: 'admin' }">{{ t('manageLibraries') }}</RouterLink>
    </nav>

    <TriageNav v-if="isLibrary" :library="id" :doujin="isDoujinLibrary" />

    <DoujinWall v-if="showDoujinWall && currentRrLibrary" :library="currentRrLibrary" />

    <template v-else>
    <div v-if="isLibrary && !blocked" class="controls">
      <label>{{ t('sort') }}
        <select :aria-label="t('sort')" :value="sort" :disabled="saving || controlsDisabled || Boolean(feed)" @change="saveSort(($event.target as HTMLSelectElement).value)">
          <optgroup v-for="option in sortOptions" :key="option.key" :label="option.label">
            <option v-for="direction in directions" :key="direction" :value="option.key + '-' + direction">
              {{ option.label }} {{ direction === 'asc' ? '正序' : '倒序' }}
            </option>
          </optgroup>
        </select>
      </label>
      <button type="button" class="fr-button sort-direction" :disabled="saving || controlsDisabled || Boolean(feed)"
        :aria-label="sort.endsWith('-asc') ? '切换为倒序' : '切换为正序'"
        @click="saveSort(sort.replace(/-(asc|desc)$/, sort.endsWith('-asc') ? '-desc' : '-asc'))">
        {{ sort.endsWith('-asc') ? '↑' : '↓' }}
      </button>
      <div class="read-options"
        @focusout="event => { if (!(event.currentTarget as HTMLElement).contains(event.relatedTarget as Node | null)) readOpen = false }"
        @keydown.esc.stop.prevent="readOpen = false; readButton?.focus()">
        <button ref="readButton" type="button" class="fr-button" :disabled="controlsDisabled" :aria-expanded="readOpen"
          aria-controls="wall-read-options" @click="readOpen = !readOpen">{{ t('readStatus') }}</button>
        <div v-show="readOpen" id="wall-read-options" class="read-options-panel">
          <button v-for="status in readStatuses" :key="status" type="button" class="fr-chip"
            :aria-pressed="selectedRead.includes(status)" @click="toggleRead(status)">{{ t(readLabels[status]) }}</button>
          <button type="button" class="fr-button"
            @click="changeFilters({ read: readStatuses.filter(status => !selectedRead.includes(status)) })">
            {{ t('wallInvertRead') }}
          </button>
        </div>
      </div>
      <label>{{ t('aiFilter') }}
        <select :value="ai" :disabled="controlsDisabled" :aria-label="t('aiFilter')"
          @change="changeFilters({ ai: ($event.target as HTMLSelectElement).value })">
          <option value="all">{{ t('filterAny') }}</option>
          <option value="only">{{ t('aiOnly') }}</option>
          <option value="exclude">{{ t('aiExclude') }}</option>
        </select>
      </label>
      <button ref="filterButton" type="button" class="fr-button filter-trigger" :aria-expanded="panelOpen"
        :disabled="controlsDisabled" @click="panelOpen = !panelOpen">筛选 <b v-if="activeCount">{{ activeCount }}</b></button>
    </div>
    <ShelfWallTools v-if="isLibrary && !blocked" :layout="layout" :counts="counts" :feed="feed"
      :disabled="savingLayout || controlsDisabled" @layout="saveLayout" />
    <div v-if="isLibrary && activeCount" class="active-filters" aria-label="生效条件">
      <button v-for="pick in filters.picks" :key="pick.dimension + facetKey(pick.value)" type="button" class="fr-chip"
        :class="{ excluded: pick.exclude }" :aria-label="'移除 ' + facetLabel(pick.dimension, pick.value)"
        @click="changeFilters({ picks: filters.picks.filter(item => item !== pick) })">
        {{ pick.exclude ? '不含' : shelfDimensions[pick.dimension] }} · {{ facetLabel(pick.dimension, pick.value) }} ×
      </button>
      <button v-if="tag" type="button" class="fr-chip" :aria-label="'移除 ' + tag" @click="writeFilters(filters, '')">标签 · {{ tag }} ×</button>
      <button v-if="filters.from || filters.to" type="button" class="fr-chip" aria-label="移除发行年份"
        @click="changeFilters({ from: '', to: '' })">发行年份 · {{ filters.from || '…' }}–{{ filters.to || '…' }} ×</button>
      <button v-if="filters.read" type="button" class="fr-chip" aria-label="移除阅读状态" @click="changeFilters({ read: '' })">
        {{ selectedRead.length ? selectedRead.map(status => t(readLabels[status])).join(' · ') : t('readStatus') }} ×
      </button>
      <button v-if="ai !== 'all'" type="button" class="fr-chip" aria-label="移除 AI 筛选" @click="changeFilters({ ai: 'all' })">
        {{ t(ai === 'only' ? 'aiOnly' : 'aiExclude') }} ×
      </button>
      <button type="button" class="fr-text-link" @click="clearFilters">全部清空</button>
    </div>

    <template v-if="isLibrary && editing">
      <EditBar :message="t('triageWallEdit')" @done="finishEditing" />
      <div class="sel-toolbar">
        <span class="g1b-chip on">{{ t('bulkSelectedSeriesCount', { count: selectedIds.size }) }}</span>
        <button type="button" class="g1b-chip" :disabled="!series.length" @click="selectPage">{{ t('bulkSelectPage') }}</button>
        <button type="button" class="g1b-chip" :disabled="!selectedIds.size" @click="clearSelection">{{ t('bulkClearSelect') }}</button>
      </div>
    </template>
    <div v-else-if="isLibrary && series.length" class="wall-edit-entry">
      <span>{{ t('triageWallHint') }}</span>
      <button type="button" @click="editing = true">{{ t('triageEdit') }}</button>
    </div>

    <p v-if="flashNotice" class="g5-toast" data-testid="g5-flash" role="status">
      <span>{{ flashNotice }}</span>
      <button type="button" :aria-label="t('adminClose')" @click="clearFlashNotice()">×</button>
    </p>
    <p v-if="mutationError" role="alert" class="notice">{{ mutationError }}</p>
    <HideUndoToast v-if="hiddenUndo" :count="hiddenUndo.ids.length" :title="hiddenUndo.title" :busy="mutating" :raised="isLibrary && editing && selectedIds.size > 0" @undo="undoHidden" />
    <p v-if="preferenceError" role="alert" class="notice">{{ preferenceError }}</p>
    <p v-if="layoutError" role="alert" class="notice">{{ layoutError }}</p>
    <p v-if="error" role="alert" class="notice">{{ error }}</p>
    <p v-else-if="busy" role="status" class="notice">{{ t('loading') }}</p>
    <p v-else-if="!series.length && !collections.length" class="notice">{{ t('shelfEmpty') }}</p>

    <div v-if="isCollection && collection && !blocked" class="shelf-layout" :class="{ 'has-filter': panelOpen }">
      <CollectionDetailEditor :collection="collection" :series-list="series" :total="count" :titles="titles" :admin="admin"
        @updated="refreshCollection" @editing-change="collectionEditingChanged">
        <template #filters>
          <button ref="filterButton" type="button" class="fr-button filter-trigger" :aria-expanded="panelOpen"
            @click="panelOpen = !panelOpen">{{ t('shelfFilters') }} <b v-if="activeCount">{{ activeCount }}</b></button>
        </template>
      </CollectionDetailEditor>
      <ShelfFilterPanel v-if="panelOpen && !collectionEditing" :filters="filters" :result="filterResult"
        :collection-libraries="libraries" :title="title" :total="count" :admin="admin"
        :saving="false" notice="" :error="facetError" @close="closeFilters" @clear="clearFilters"
        @pick="togglePick" @mode="setMode" @year="(key, value) => changeFilters({ [key]: value })"
        @read="read => changeFilters({ read })" />
    </div>

    <div v-else class="shelf-layout" :class="{ 'has-filter': isLibrary && panelOpen }">
      <div>
        <template v-for="group in groupedSeries" :key="group.label || 'all'">
          <h2 v-if="group.label" class="shelf-group-head">{{ group.label }}</h2>
          <div :class="[{ wall: group.items.length }, isLibrary && 'wall-layout-' + layout]">
            <div
              v-for="item in group.items"
              :key="item.id"
              class="wall-cell"
              :class="{ sel: editing && selectedIds.has(item.id) }"
            >
              <button
                v-if="editing"
                type="button"
                class="ck"
                :aria-label="t('bulkSelectItem', { title: seriesTitle(item, titles) })"
                :aria-pressed="selectedIds.has(item.id)"
                @click.prevent.stop="toggleSelect(item.id)"
              >
                {{ selectedIds.has(item.id) ? '✓' : '' }}
              </button>
              <SeriesCard :series="item" :title="seriesTitle(item, titles)"
                :list="layout === 'list'" :library-label="isPinned ? libraries.find(library => library.id === item.libraryId)?.name : undefined"
                :favorite="favorites.has(item.id)" :editable="isLibrary" :editing="editing" @edit="editing = true" />
              <EditMark
                v-if="editing"
                class="wall-rm-mark"
                :label="t('triageHideItem', { title: seriesTitle(item, titles) })"
                :disabled="mutating"
                @click="hideOne({ id: item.id, title: seriesTitle(item, titles) })"
              />
            </div>
          </div>
        </template>
      </div>
      <ShelfFilterPanel v-if="isLibrary && panelOpen" show-save :filters="filters" :result="filterResult" :title="title"
        :total="count" :admin="admin" :saving="savingFilters" :notice="defaultNotice" :error="facetError"
        @close="closeFilters" @clear="clearFilters" @save="saveDefaultFilters"
        @pick="togglePick" @mode="setMode" @year="(key, value) => changeFilters({ [key]: value })" />
    </div>

    <div v-if="collections.length" class="wall">
      <RouterLink v-for="item in collections" :key="item.id" class="collection-card"
        :to="{ name: 'collection', params: { id: item.id } }">
        <CoverImage class="collection-cover" :src="collectionThumbnail(item.id)" />
        <strong>{{ item.name }}</strong>
        <span class="meta">{{ t('seriesCount', { count: item.seriesIds.length }) }}</span>
      </RouterLink>
    </div>

    <div v-if="isLibrary && editing && selectedIds.size" class="selbar" data-testid="shelf-selbar">
      <b>{{ t('bulkSelectedSeriesCount', { count: selectedIds.size }) }}</b>
      <span class="selbar-spacer" />
      <button type="button" class="g1b-btn" @click="addToReadlistOpen = true">{{ t('addToList') }}</button>
      <button v-if="admin" type="button" class="g1b-btn primary" @click="addToCollectionOpen = true">{{ t('addToCollection') }}</button>
      <button v-if="admin" type="button" class="g1b-btn" @click="bulkEditOpen = true">{{ t('bulkEditMetadata') }}</button>
      <button type="button" class="g1b-btn" :disabled="mutating" @click="hideSelected">{{ t('bulkHideAction') }}</button>
    </div>

    <nav v-if="!error && pages > 1" class="paging" :aria-label="t('paging')">
      <button type="button" :disabled="page === 0 || busy" @click="changePage(page - 1)">{{ t('previousPage') }}</button>
      <span class="meta">{{ t('pageOf', { page: page + 1, pages }) }}</span>
      <button type="button" :disabled="page + 1 >= pages || busy" @click="changePage(page + 1)">{{ t('nextPage') }}</button>
    </nav>
    </template>

    <CreateCollectionModal
      :open="createOpen"
      :existing-collections="collections"
      @close="createOpen = false"
      @created="onCollectionCreated"
    />
    <AddToCollectionModal
      :open="addToCollectionOpen"
      :series-ids="selectedList"
      @close="addToCollectionOpen = false"
      @saved="onBulkGroupSaved"
    />
    <AddToReadlistModal
      :open="addToReadlistOpen"
      :book-ids="[]"
      :series-ids="selectedList"
      @close="addToReadlistOpen = false"
      @saved="onBulkGroupSaved"
    />
    <BulkEditMetadataDrawer
      :open="bulkEditOpen"
      entity="series"
      :series-list="selectedSeries"
      @close="bulkEditOpen = false"
      @saved="onBulkMetadataSaved"
    />
  </section>
</template>

<style scoped>
.active-filters { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; margin: 0 0 12px; }
.active-filters .excluded { color: var(--hanko); border-style: dashed; }
.shelf-layout { align-items: start; }
.shelf-layout.has-filter { display: grid; grid-template-columns: minmax(0, 1fr) minmax(235px, 300px); gap: var(--gap); }
.filter-trigger { margin-inline-start: auto; border-color: var(--ink); }
.filter-trigger b { padding: 0 5px; border-radius: 10px; color: var(--on-hanko); background: var(--hanko); }
.sort-direction { min-width: 36px; padding-inline: 5px; }
@media (max-width: 760px) { .shelf-layout.has-filter { display: block; } }
.shelf { container: shelf / inline-size; }
.shelf-heading { display: flex; align-items: baseline; gap: 16px; padding: 14px 0 20px; border-bottom: 2px solid var(--ink); flex-wrap: wrap; }
h1 { font: clamp(28px, 4cqw, 44px)/1.15 var(--serif); overflow-wrap: anywhere; }
.shelf-heading span { max-width: 100%; overflow-wrap: anywhere; }
.shelf-heading-action { margin-left: auto; }
.shelf-nav, .controls { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; margin-block: 14px; }
.shelf-nav a { padding: 4px 11px; background: var(--raised); border: 1px solid var(--line); overflow-wrap: anywhere; max-width: 100%; }
.shelf-nav a:hover, .shelf-nav .router-link-exact-active { border-color: var(--ink); color: var(--hanko); }
.controls { padding-block: 4px 14px; border-bottom: 1px solid var(--line); gap: 9px 16px; }
.controls label { display: flex; align-items: center; gap: 6px; color: var(--dim); font-size: 12px; }
.read-options { position: relative; }
.read-options-panel {
  position: absolute; inset: calc(100% + 4px) auto auto 0; z-index: 3; display: grid; gap: 5px;
  min-width: max-content; padding: 6px; background: var(--raised); border: 1px solid var(--line);
  box-shadow: var(--shadow-sm);
}
select, .paging button { background: var(--raised); color: var(--text); border: 1px solid var(--line); padding: 5px 8px; font: inherit; }
.paging button { border-radius: var(--btn-radius); }
.wall { display: grid; grid-template-columns: repeat(6, minmax(0, 1fr)); gap: calc(24px + var(--gap) - 16px) calc(18px + var(--gap) - 16px); padding: 10px 3px 20px; }
.wall-cell { position: relative; min-width: 0; }
.wall-rm-mark { inset: 0 0 auto auto; place-items: start end; }
.wall-rm-mark :deep(span) { transform: translate(5px, -5px); }
.wall-edit-entry { display: flex; align-items: center; justify-content: space-between; gap: 10px; color: var(--dim); font-size: 12px; }
.wall-edit-entry button { min-height: 44px; padding-inline: 11px; font-weight: 600; white-space: nowrap; border-radius: var(--btn-radius); }
.wall-edit-entry button { border: 1px solid var(--line); background: var(--raised); }
.collection-card { display: grid; gap: 4px; overflow-wrap: anywhere; }
.collection-cover { border: 2px solid var(--ink); box-shadow: 3px 3px var(--raised-2), 5px 5px var(--ink); }
.collection-card strong { font: 600 16px var(--serif); margin-top: 5px; }
.shelf-group-head { margin: 18px 0 4px; padding-bottom: 4px; border-bottom: 1px solid var(--line); font: 18px var(--serif); color: var(--hanko); }
.g5-toast { display: flex; align-items: center; justify-content: space-between; gap: 12px; margin: 10px 0; padding: 9px 14px; border: 2px solid var(--ink); border-inline-start: 4px solid var(--ok); background: var(--raised); }
.g5-toast button { padding: 2px 8px; font-size: 16px; color: var(--dim); }
.notice { padding-block: 12px; color: var(--dim); }
[role=alert] { color: var(--error-text); }
.paging { display: flex; align-items: center; justify-content: center; gap: 16px; margin: 8px 0 20px; }
@container shelf (max-width: 900px) { .wall { grid-template-columns: repeat(5, minmax(0, 1fr)); } }
@container shelf (max-width: 650px) { .wall { grid-template-columns: repeat(3, minmax(0, 1fr)); gap: calc(18px + var(--gap) - 16px) calc(12px + var(--gap) - 16px); } }
@container shelf (max-width: 400px) {
  .wall { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .controls { gap: 6px 10px; }
}
</style>
