<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { RouterLink, useRoute, useRouter } from 'vue-router'
import { describeApiError } from '../../api/client'
import {
  getDoujinFacets,
  listDoujinBooks,
  listDoujinBooksGrouped,
  parseDoujinQuery,
  type DoujinBookCard,
  type DoujinCircleGroup,
  type DoujinFacets,
  type RrLibrary,
} from '../../api/doujin'
import { readPreferences, updatePreferences } from '../../api/personal'
import { t } from '../../i18n'
import { circleRoute } from '../../lib/catalog'
import { useWallLayout, useWallOverview, type WallFeed } from '../../lib/shelf-wall'
import {
  applyPreferredTranslators,
  buildDoujinApiParams,
  buildDoujinQueryString,
  createEmptyDoujinFilters,
  DOUJIN_PREF_KEYS,
  doujinFilterCount,
  doujinFiltersFromParsed,
  formatEventKindLabel,
  formatFlagLabel,
  formatNamespaceLabel,
  parseDoujinUrlQuery,
  parsePreferredTranslatorsPref,
  removeTriValue,
  serializeDoujinUrlQuery,
  toggleDoujinTriState,
  type DoujinFilterState,
  type DoujinTriDimension,
} from '../../lib/doujin'
import DoujinCard from './DoujinCard.vue'
import DoujinFilterPanel from './DoujinFilterPanel.vue'
import ShelfWallTools from '../shelf/ShelfWallTools.vue'

const props = defineProps<{
  library: RrLibrary
}>()

const route = useRoute()
const router = useRouter()
const { layout, layoutError, savingLayout, restoreLayout, saveLayout } = useWallLayout(props.library.id)

const sortOptions = [
  { value: 'createdAt,desc', label: '最近加入' },
  { value: 'event,desc', label: '展会（新到旧）' },
  { value: 'releaseDate,desc', label: '发行日' },
  { value: 'pageCount,desc', label: '页数' },
  { value: 'rating,desc', label: '评分' },
  { value: 'title,asc', label: '标题' },
] as const

const parsedUrl = computed(() => parseDoujinUrlQuery(route.query))
const filters = ref<DoujinFilterState>(parsedUrl.value.filters)
const sort = ref<string>(parsedUrl.value.sort)
const sortKey = 'shelfDoujinSort.' + props.library.id
const savingSort = ref(false)
const sortError = ref('')
const hideReadExceptFavorites = computed(() => route.query.hideReadExceptFavorites === 'true')
const groupBy = ref<'book' | 'circle'>(parsedUrl.value.groupBy)
const tempIgnoreBlocked = ref<boolean>(parsedUrl.value.ignoreBlocked)
const queryText = ref<string>(parsedUrl.value.initialRawQuery || buildDoujinQueryString(filters.value))

const panelOpen = ref(typeof window !== 'undefined' && window.innerWidth >= 1024)
const page = ref(0)
const busy = ref(true)
const error = ref('')
const facetError = ref('')

const books = ref<DoujinBookCard[]>([])
const circleGroups = ref<DoujinCircleGroup[]>([])
const totalElements = ref(0)
const totalPages = ref(0)
const blockedCount = ref(0)
const blockedTagsActive = ref(false)
const blockedTagsCount = ref(0)
const facets = ref<DoujinFacets>()

const globalBlockedEnabled = ref(true)
const preferredTranslators = ref<string[]>([])
const prefsLoaded = ref(false)

const lifecycle = new AbortController()
let dataController: AbortController | undefined
let facetController: AbortController | undefined

onBeforeUnmount(() => {
  lifecycle.abort()
  dataController?.abort()
  facetController?.abort()
})

const effectiveIgnoreBlocked = computed(() => !globalBlockedEnabled.value || tempIgnoreBlocked.value)
const activeFilterCount = computed(() => doujinFilterCount(filters.value) + Number(hideReadExceptFavorites.value))
const displayBooks = computed(() => applyPreferredTranslators(books.value, preferredTranslators.value))
const libraryScope = computed(() => props.library.id)
const overviewCriteria = computed(() => JSON.stringify([filters.value, effectiveIgnoreBlocked.value, hideReadExceptFavorites.value]))
const { feed, counts } = useWallOverview(prefsLoaded, libraryScope, async (key, signal) => {
  const query = buildDoujinApiParams(filters.value, {
    libraryId: props.library.id, size: 1, ignoreBlocked: effectiveIgnoreBlocked.value,
  })
  appendWallFilters(query, key)
  return (await listDoujinBooks(query, signal)).totalElements
}, undefined, overviewCriteria)

function appendWallFilters(query: URLSearchParams, key: WallFeed | undefined) {
  if (key) query.set('wall_feed', key)
  if (hideReadExceptFavorites.value) query.set('hide_read_except_favorites', 'true')
}

function setHideRead(value: boolean) {
  if (hideReadExceptFavorites.value === value) return
  void router.replace({ path: route.path, query: { ...route.query, hideReadExceptFavorites: value ? 'true' : undefined } })
}

interface ActiveChip {
  key: string
  ns: string
  label: string
  excluded: boolean
  remove: () => void
}

const activeChips = computed<ActiveChip[]>(() => {
  const chips: ActiveChip[] = []
  const f = filters.value

  const addTri = (dim: DoujinTriDimension, nsLabel: string, inc: string[], exc: string[], fmt?: (v: string) => string) => {
    for (const v of inc) {
      chips.push({
        key: `${dim}:${v}`,
        ns: nsLabel,
        label: fmt ? fmt(v) : v,
        excluded: false,
        remove: () => applyFilters(removeTriValue(filters.value, dim, v, false)),
      })
    }
    for (const v of exc) {
      chips.push({
        key: `-${dim}:${v}`,
        ns: nsLabel,
        label: fmt ? fmt(v) : v,
        excluded: true,
        remove: () => applyFilters(removeTriValue(filters.value, dim, v, true)),
      })
    }
  }

  addTri('parody', '原作', f.parody, f.excludeParody)
  addTri('character', '角色', f.character, f.excludeCharacter)
  addTri('group', '社团', f.group, f.excludeGroup)
  addTri('artist', '作者', f.artist, f.excludeArtist)
  addTri('event', '展会', f.event, f.excludeEvent)
  addTri('language', '语言', f.language, f.excludeLanguage)
  addTri('translator', '汉化', f.translator, f.excludeTranslator)
  addTri('flag', '标记', f.flag, f.excludeFlag, formatFlagLabel)

  for (const tag of f.tag) {
    const [ns, val = ''] = tag.split(':', 2)
    chips.push({
      key: `tag:${tag}`,
      ns: formatNamespaceLabel(ns),
      label: val,
      excluded: false,
      remove: () => applyFilters(removeTriValue(filters.value, 'tag', tag, false)),
    })
  }
  for (const tag of f.excludeTag) {
    const [ns, val = ''] = tag.split(':', 2)
    chips.push({
      key: `-tag:${tag}`,
      ns: formatNamespaceLabel(ns),
      label: val,
      excluded: true,
      remove: () => applyFilters(removeTriValue(filters.value, 'tag', tag, true)),
    })
  }
  for (const kind of f.eventKind) {
    chips.push({
      key: `ek:${kind}`,
      ns: '展会',
      label: formatEventKindLabel(kind),
      excluded: false,
      remove: () => applyFilters({ ...filters.value, eventKind: filters.value.eventKind.filter(k => k !== kind) }),
    })
  }
  if (f.eventFrom || f.eventTo) {
    chips.push({
      key: 'evrange',
      ns: '展会',
      label: `${f.eventFrom || '…'} — ${f.eventTo || '…'}`,
      excluded: false,
      remove: () => applyFilters({ ...filters.value, eventFrom: '', eventTo: '' }),
    })
  }
  if (f.minPages !== null || f.maxPages !== null) {
    chips.push({
      key: 'pages',
      ns: '页数',
      label: `${f.minPages ?? 0} — ${f.maxPages ?? '∞'}`,
      excluded: false,
      remove: () => applyFilters({ ...filters.value, minPages: null, maxPages: null }),
    })
  }
  for (const word of f.text) {
    chips.push({
      key: `txt:${word}`,
      ns: '关键词',
      label: word,
      excluded: false,
      remove: () => applyFilters({ ...filters.value, text: filters.value.text.filter(w => w !== word) }),
    })
  }
  for (const word of f.excludeText) {
    chips.push({
      key: `-txt:${word}`,
      ns: '关键词',
      label: word,
      excluded: true,
      remove: () => applyFilters({ ...filters.value, excludeText: filters.value.excludeText.filter(w => w !== word) }),
    })
  }
  return chips
})

function syncUrl(clearReadFavorites = false) {
  const nextQuery = {
    ...route.query,
    df: undefined,
    dq: undefined,
    dsort: undefined,
    dgroup: undefined,
    dignore: undefined,
    ...serializeDoujinUrlQuery(filters.value, sort.value, groupBy.value, tempIgnoreBlocked.value),
    hideReadExceptFavorites: clearReadFavorites ? undefined : route.query.hideReadExceptFavorites,
  }
  void router.replace({ path: route.path, query: nextQuery })
}

function applyFilters(next: DoujinFilterState, keepQueryText = false, clearReadFavorites = false) {
  filters.value = next
  page.value = 0
  if (!keepQueryText) {
    queryText.value = buildDoujinQueryString(next)
  }
  syncUrl(clearReadFavorites)
}

function clearAllFilters() {
  applyFilters(createEmptyDoujinFilters(), false, true)
}

async function submitQueryString() {
  const raw = queryText.value.trim()
  if (!raw) {
    clearAllFilters()
    return
  }
  try {
    const parsed = await parseDoujinQuery(raw, lifecycle.signal)
    if (lifecycle.signal.aborted) return
    const next = doujinFiltersFromParsed(parsed.filters)
    // Preserve eventKind since parse-query handles event range/exact
    next.eventKind = [...filters.value.eventKind]
    filters.value = next
    page.value = 0
    queryText.value = parsed.canonicalQuery || raw
    syncUrl()
  } catch (cause) {
    if (!lifecycle.signal.aborted) error.value = describeApiError(cause)
  }
}

function onToggleTri(dim: DoujinTriDimension, value: string) {
  applyFilters(toggleDoujinTriState(filters.value, dim, value))
}

function onToggleEventKind(kind: string) {
  const cur = filters.value.eventKind
  const next = cur.includes(kind) ? cur.filter(item => item !== kind) : [...cur, kind]
  applyFilters({ ...filters.value, eventKind: next })
}

function onEventRange(key: 'eventFrom' | 'eventTo', value: string) {
  applyFilters({ ...filters.value, [key]: value })
}

function onPageRange(key: 'minPages' | 'maxPages', value: number | null) {
  applyFilters({ ...filters.value, [key]: value })
}

function setReadStatus(status: '' | 'UNREAD' | 'READ') {
  applyFilters({ ...filters.value, readStatus: status })
}

async function changeSort(nextSort: string) {
  if (savingSort.value || sort.value === nextSort) return
  const previous = sort.value
  sort.value = nextSort
  page.value = 0
  savingSort.value = true
  sortError.value = ''
  syncUrl()
  try {
    await updatePreferences({ [sortKey]: nextSort })
  } catch (cause) {
    if (lifecycle.signal.aborted) return
    sort.value = previous
    sortError.value = describeApiError(cause)
    syncUrl()
  } finally {
    savingSort.value = false
  }
}

function changeGroupBy(nextGroup: 'book' | 'circle') {
  groupBy.value = nextGroup
  page.value = 0
  syncUrl()
}

function toggleTempIgnoreBlocked() {
  tempIgnoreBlocked.value = !tempIgnoreBlocked.value
  page.value = 0
  syncUrl()
}

async function loadData() {
  if (!prefsLoaded.value) return
  dataController?.abort()
  dataController = new AbortController()
  const { signal } = dataController
  busy.value = true
  error.value = ''

  const params = buildDoujinApiParams(filters.value, {
    libraryId: props.library.id,
    sort: sort.value,
    page: page.value,
    size: 24,
    ignoreBlocked: effectiveIgnoreBlocked.value,
  })
  appendWallFilters(params, feed.value)

  try {
    if (groupBy.value === 'circle') {
      const res = await listDoujinBooksGrouped(params, signal)
      if (signal.aborted) return
      circleGroups.value = res.groups
      books.value = []
      totalElements.value = res.totalElements
      totalPages.value = res.totalPages
      blockedCount.value = res.blockedCount
      blockedTagsActive.value = res.blockedTagsActive
      blockedTagsCount.value = res.blockedTagsCount
    } else {
      const res = await listDoujinBooks(params, signal)
      if (signal.aborted) return
      books.value = res.content
      circleGroups.value = []
      totalElements.value = res.totalElements
      totalPages.value = res.totalPages
      blockedCount.value = res.blockedCount
      blockedTagsActive.value = res.blockedTagsActive
      blockedTagsCount.value = res.blockedTagsCount
    }
  } catch (cause) {
    if (!signal.aborted) error.value = describeApiError(cause)
  } finally {
    if (!signal.aborted) busy.value = false
  }
}

async function loadFacets() {
  if (!prefsLoaded.value) return
  facetController?.abort()
  facetController = new AbortController()
  const { signal } = facetController
  facetError.value = ''
  const params = buildDoujinApiParams(filters.value, {
    libraryId: props.library.id,
    ignoreBlocked: effectiveIgnoreBlocked.value,
  })
  appendWallFilters(params, feed.value)
  try {
    const res = await getDoujinFacets(params, signal)
    if (!signal.aborted) facets.value = res
  } catch (cause) {
    if (!signal.aborted) facetError.value = describeApiError(cause)
  }
}

onMounted(async () => {
  try {
    const prefs = await readPreferences(lifecycle.signal)
    if (lifecycle.signal.aborted) return
    restoreLayout(prefs)
    const saved = sortOptions.find(option => option.value === prefs[sortKey])
    if (!route.query.dsort && saved) sort.value = saved.value
    globalBlockedEnabled.value = prefs[DOUJIN_PREF_KEYS.blockedTagsEnabled] !== false
    preferredTranslators.value = parsePreferredTranslatorsPref(prefs[DOUJIN_PREF_KEYS.preferredTranslators])
  } catch {
    // Fallback to defaults if preferences fail to load
  }
  prefsLoaded.value = true

  if (parsedUrl.value.initialRawQuery && !route.query.df) {
    queryText.value = parsedUrl.value.initialRawQuery
    await submitQueryString()
  }
})

watch([feed, hideReadExceptFavorites], () => { page.value = 0 }, { flush: 'sync' })

watch(
  [prefsLoaded, () => props.library.id, filters, sort, groupBy, page, effectiveIgnoreBlocked, feed, hideReadExceptFavorites],
  () => {
    void loadData()
  },
  { deep: true },
)

watch(
  [prefsLoaded, () => props.library.id, filters, effectiveIgnoreBlocked, panelOpen, feed, hideReadExceptFavorites],
  () => {
    if (panelOpen.value) void loadFacets()
  },
  { deep: true },
)
</script>

<template>
  <section class="dj-page" data-testid="doujin-wall">
    <form class="dj-qline" @submit.prevent="submitQueryString">
      <input
        v-model="queryText"
        data-testid="doujin-query-input"
        placeholder="parody:原神 language:中文 -other:ai生成"
        aria-label="本子条件串"
      >
      <button type="submit" class="dj-btn ghost">搜</button>
    </form>

    <div class="dj-bar">
      <span class="dj-seg" role="group" aria-label="阅读状态">
        <button type="button" :aria-pressed="filters.readStatus === ''" @click="setReadStatus('')">全部</button>
        <button type="button" :aria-pressed="filters.readStatus === 'UNREAD'" @click="setReadStatus('UNREAD')">没读过</button>
        <button type="button" :aria-pressed="filters.readStatus === 'READ'" @click="setReadStatus('READ')">读过</button>
      </span>
      <span class="sp">
        <label class="meta">
          排序
          <select
            class="dj-sel"
            aria-label="排序"
            :value="sort"
            :disabled="!prefsLoaded || savingSort || Boolean(feed)"
            @change="changeSort(($event.target as HTMLSelectElement).value)"
          >
            <option v-for="opt in sortOptions" :key="opt.value" :value="opt.value">{{ opt.label }}</option>
          </select>
        </label>
        <span class="dj-seg" role="group" aria-label="归组方式">
          <button type="button" :aria-pressed="groupBy === 'book'" @click="changeGroupBy('book')">按本</button>
          <button type="button" :aria-pressed="groupBy === 'circle'" @click="changeGroupBy('circle')">按社团归组</button>
        </span>
        <button type="button" class="dj-fbtn" :aria-expanded="panelOpen" @click="panelOpen = !panelOpen">
          筛选 <b v-if="activeFilterCount">{{ activeFilterCount }}</b>
        </button>
      </span>
    </div>
    <ShelfWallTools :layout="layout" :counts="counts" :feed="feed" :disabled="!prefsLoaded || savingLayout" @layout="saveLayout" />
    <p v-if="sortError || layoutError" class="meta" role="alert">{{ sortError || layoutError }}</p>

    <div v-if="activeChips.length || blockedTagsCount > 0" class="dj-active">
      <button
        v-for="chip in activeChips"
        :key="chip.key"
        type="button"
        class="dj-chip"
        :class="{ ex: chip.excluded }"
        @click="chip.remove()"
      >
        <span class="ns">{{ chip.excluded ? '不含 ' + chip.ns : chip.ns }}</span>{{ chip.label }} <i>×</i>
      </button>
      <button v-if="activeChips.length" type="button" class="dj-btn sm ghost" @click="clearAllFilters">全部清空</button>

      <span v-if="blockedTagsCount > 0" class="blocked-note">
        <template v-if="effectiveIgnoreBlocked">
          我的屏蔽标签 {{ blockedTagsCount }} 个已临时关闭
          <button v-if="globalBlockedEnabled" type="button" class="dj-btn sm ghost" @click="toggleTempIgnoreBlocked">恢复屏蔽</button>
        </template>
        <template v-else>
          我的屏蔽标签 {{ blockedTagsCount }} 个已生效<template v-if="blockedCount > 0">（隐藏 {{ blockedCount }} 本）</template>
          <button type="button" class="dj-btn sm ghost" @click="toggleTempIgnoreBlocked">临时关闭</button>
        </template>
      </span>
    </div>

    <p v-if="error" class="meta" role="alert" style="margin-top: 12px">{{ error }}</p>
    <p v-else-if="busy" class="meta" role="status" style="margin-top: 12px">加载中…</p>

    <div class="dj-layout" :class="{ 'has-panel': panelOpen }">
      <div>
        <template v-if="!busy && groupBy === 'circle'">
          <p v-if="!circleGroups.length" class="meta">没有符合条件的本子。</p>
          <div v-else class="dj-circle-groups">
            <section
              v-for="group in circleGroups"
              :key="group.circle"
              class="dj-circle-group"
              data-testid="doujin-circle-group"
            >
              <header class="dj-circle-group-head">
                <h3>
                  <RouterLink :to="circleRoute(group.circle, library.id)">{{ group.circle }}</RouterLink>
                </h3>
                <span class="meta">{{ group.bookCount }} 本</span>
              </header>
              <div class="dj-grid" :class="'wall-layout-' + layout">
                <DoujinCard
                  v-for="entry in applyPreferredTranslators(group.books, preferredTranslators)"
                  :key="entry.book.id"
                  :book="entry.book"
                  :preferred-match="entry.preferredMatch"
                  :other-version-count="entry.otherVersionCount"
                  :list="layout === 'list'"
                />
              </div>
            </section>
          </div>
        </template>

        <template v-else-if="!busy">
          <p v-if="!displayBooks.length" class="meta">没有符合条件的本子。</p>
          <div v-else class="dj-grid" :class="'wall-layout-' + layout">
            <DoujinCard
              v-for="entry in displayBooks"
              :key="entry.book.id"
              :book="entry.book"
              :preferred-match="entry.preferredMatch"
              :other-version-count="entry.otherVersionCount"
              :list="layout === 'list'"
            />
          </div>
        </template>

        <nav v-if="!error && totalPages > 1" class="dj-paging" aria-label="分页">
          <button type="button" class="dj-btn sm ghost" :disabled="page === 0 || busy" @click="page = page - 1">上一页</button>
          <span class="meta">第 {{ page + 1 }} / {{ totalPages }} 页 · 共 {{ totalElements }} 本</span>
          <button type="button" class="dj-btn sm ghost" :disabled="page + 1 >= totalPages || busy" @click="page = page + 1">下一页</button>
        </nav>
      </div>

      <DoujinFilterPanel
        v-if="panelOpen"
        :filters="filters"
        :facets="facets"
        :total="totalElements"
        :error="facetError"
        @close="panelOpen = false"
        @toggle="onToggleTri"
        @toggle-event-kind="onToggleEventKind"
        @event-range="onEventRange"
        @page-range="onPageRange"
        @clear="clearAllFilters"
      >
        <template #book-options>
          <button type="button" class="dj-chip" :aria-pressed="hideReadExceptFavorites"
            :class="{ on: hideReadExceptFavorites }" @click="setHideRead(!hideReadExceptFavorites)">
            {{ t('wallHideReadExceptFavorites') }}
          </button>
        </template>
      </DoujinFilterPanel>
    </div>
  </section>
</template>
