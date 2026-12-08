<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { RouterLink, useRoute, useRouter } from 'vue-router'
import { bookThumbnail, listSeriesBooks, type Book } from '../api/books'
import { listLibraries } from '../api/libraries'
import { createRoomSearch, parseSearch, searchFormats, type SearchBlock, type SearchFilters } from '../api/search'
import { getSeries, seriesThumbnail, type Series } from '../api/series'
import { canStream } from '../api/users'
import { readlistThumbnail } from '../api/readlists'
import CoverImage from '../components/catalog/CoverImage.vue'
import { bookArrival, seriesArrival } from '../lib/wall-arrivals'
import SearchSuggestions from '../components/find-read/SearchSuggestions.vue'
import { t } from '../i18n'
import { authorRoute, bookFormat, bookRouteFrom, bookTitle, readPage, readable, resumeBook, searchField, seriesRoute, seriesTitle } from '../lib/catalog'
import { currentUser } from '../router'

const route = useRoute()
const router = useRouter()
const string = (value: unknown) => typeof value === 'string' ? value : ''
const query = ref('')
const suggest = ref(false)
const suggestions = ref<InstanceType<typeof SearchSuggestions>>()
const libraries = ref<Awaited<ReturnType<typeof listLibraries>>>([])
const result = ref<Awaited<ReturnType<ReturnType<typeof createRoomSearch>>>>()
const loading = ref(false)
const showFilters = ref(false)
const group = ref('series')
const libraryCounts = ref<Record<string, number>>({})
const matched = ref<Series[]>([])
const bestBook = ref<Book>()
const lifecycle = new AbortController()
void listLibraries(lifecycle.signal).then(rows => { libraries.value = rows }).catch(() => {})
let controller: AbortController | undefined
let roomSearch: ReturnType<typeof createRoomSearch> | undefined
onUnmounted(() => { lifecycle.abort(); controller?.abort() })

const readStatuses = [
  { id: '', label: 'filterAny' }, { id: 'UNREAD', label: 'unread' },
  { id: 'IN_PROGRESS', label: 'reading' }, { id: 'READ', label: 'read' },
] as const
const text = computed(() => string(route.query.q).trim())
const page = computed(() => /^\d{1,5}$/.test(string(route.query.p)) ? Math.max(1, Number(route.query.p)) : 1)
const filters = computed<SearchFilters>(() => ({
  libraries: [...new Set((Array.isArray(route.query.library) ? route.query.library : [route.query.library])
    .filter((id): id is string => typeof id === 'string' && /^[-a-zA-Z0-9_]+$/.test(id)))],
  status: readStatuses.some(status => status.id === route.query.status) ? string(route.query.status) : '',
  format: searchFormats.some(format => format === route.query.format) ? string(route.query.format) : '',
  includeHidden: route.query.hidden === '1',
  finished: route.query.finished === '1',
}))
const hasFilters = computed(() => Boolean(filters.value.libraries.length || filters.value.status || filters.value.format || filters.value.includeHidden || filters.value.finished))
const checkedLibraries = computed(() => Object.hasOwn(route.query, 'library')
  ? filters.value.libraries : libraries.value.map(library => library.id))
const canSearch = computed(() => Boolean(text.value || hasFilters.value))
const titles = computed(() => ({
  books: Object.fromEntries((result.value?.bookHits ?? []).flatMap(hit => hit.displayTitle ? [[hit.id, { zh: hit.displayTitle }]] : [])),
  series: Object.fromEntries((result.value?.bookHits ?? []).flatMap(hit => hit.seriesDisplayTitle ? [[hit.seriesId, { zh: hit.seriesDisplayTitle }]] : [])),
}))
const books = computed(() => result.value?.books ?? [])
const series = computed(() => matched.value)
const statusCounts = computed(() => result.value?.facets.readStatus ?? {})
const statusTotal = computed(() => Object.values(statusCounts.value).reduce((sum, count) => sum + count, 0))
const lists = computed(() => result.value?.lists ?? [])
const collections = computed(() => result.value?.collections ?? [])
const hasSearchErrors = computed(() => result.value && Object.values(result.value.errors).some(Boolean))
const authorCounts = computed(() => countTerms([
  ...books.value.map(book => book.metadata.authors.map(author => author.name)),
  ...series.value.map(series => series.booksMetadata.authors.map(author => author.name)),
]))
const tagCounts = computed(() => countTerms([
  ...books.value.map(book => book.metadata.tags),
  ...series.value.map(series => [...series.metadata.tags, ...series.booksMetadata.tags]),
]))
const best = computed(() => {
  const q = text.value.toLocaleLowerCase()
  const exactBook = books.value.find(book => bookTitle(book, titles.value).toLocaleLowerCase() === q)
  const exactSeries = series.value.find(series => seriesTitle(series, titles.value).toLocaleLowerCase() === q)
  if (exactSeries) return { series: exactSeries }
  if (exactBook) return { book: exactBook }
  if (series.value[0]) return { series: series.value[0] }
  if (books.value[0]) return { book: books.value[0] }
  return undefined
})
const seriesCount = computed(() => Math.max(series.value.length, result.value?.seriesTotal ?? 0))
const bookCount = computed(() => result.value?.bookTotal ?? 0)
const groups = computed(() => [
  { id: 'series', label: 'searchSeriesGroup', count: seriesCount.value },
  { id: 'books', label: 'searchBooksGroup', count: bookCount.value },
  { id: 'lists', label: 'readingLists', count: result.value?.listTotal ?? 0 },
  { id: 'collections', label: 'collections', count: result.value?.collectionTotal ?? 0 },
  { id: 'authors', label: 'searchAuthorGroup', count: authorCounts.value.length },
  { id: 'tags', label: 'searchTagsGroup', count: tagCounts.value.length },
] as const)
const termSections = computed(() => [
  { id: 'authors', label: 'searchAuthorGroup', terms: authorCounts.value },
  { id: 'tags', label: 'searchTagsGroup', terms: tagCounts.value },
] as const)
const selectedMedia = computed(() => parseSearch(text.value).format || filters.value.format)
const examples = ['作者:合成作者', '标签:旅行', '-已读', '格式:epub', '"完整书名"']

function countTerms(documents: string[][]) {
  const counts = new Map<string, number>()
  for (const terms of documents) for (const term of new Set(terms)) if (term) counts.set(term, (counts.get(term) ?? 0) + 1)
  return [...counts].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0], 'zh'))
}

function bookStatus(book: Book) {
  return book.readProgress?.completed ? 'READ' : book.readProgress ? 'IN_PROGRESS' : 'UNREAD'
}

function filterQuery(key: string, value: string) {
  const next = { ...route.query, p: undefined, [key]: value || undefined }
  void router.push({ name: 'search', query: next })
}

function changeLibrary(id: string, checked: boolean) {
  const selected = new Set(checkedLibraries.value)
  if (checked) selected.add(id)
  else selected.delete(id)
  const next = libraries.value.map(library => library.id).filter(id => selected.has(id))
  void router.push({ name: 'search', query: { ...route.query, p: undefined, library: next.length ? next : null } })
}

function jumpTo(id: string) {
  group.value = id
  document.getElementById('search-' + id)?.scrollIntoView({ block: 'start' })
}

function highlight(content: string) {
  if (!text.value) return [{ text: content, match: false }]
  const escaped = text.value.replace(/[.*+?^$(){}|[\]\\]/g, '\\$&')
  return content.split(new RegExp('(' + escaped + ')', 'giu')).map((part, index) => ({ text: part, match: index % 2 === 1 }))
}

function submit(value = query.value) {
  suggest.value = false
  query.value = value.trim()
  filterQuery('q', query.value)
}

function clear() {
  void router.push({ name: 'search', query: text.value ? { q: text.value } : {} })
}

function clearQuery() {
  query.value = ''
  submit()
}

function routePage(p: number) {
  return { name: 'search', query: { ...route.query, p: p === 1 ? undefined : p } }
}

function setExample(example: string) {
  query.value = example
  submit()
}

let countsKey = ''
watch(() => route.fullPath, async () => {
  controller?.abort()
  if (route.name !== 'search') return
  controller = new AbortController()
  const { signal } = controller
  const change = JSON.stringify([text.value, filters.value.status, filters.value.format, filters.value.finished, filters.value.includeHidden])
  if (change !== countsKey) libraryCounts.value = {}
  countsKey = change
  query.value = text.value
  suggest.value = false
  result.value = undefined
  matched.value = []
  bestBook.value = undefined
  loading.value = false
  roomSearch = undefined
  if (!canSearch.value) return
  group.value = 'series'
  roomSearch = createRoomSearch(text.value, filters.value, page.value - 1, signal)
  await loadResults()
}, { immediate: true })

async function loadResults(retry?: SearchBlock) {
  if (!roomSearch || !controller || loading.value) return
  const { signal } = controller
  loading.value = true
  try {
    const data = await roomSearch(retry)
    if (signal.aborted) return
    // An old link can point past the last page.
    if (data.pages && page.value > data.pages && !Object.values(data.errors).some(Boolean)) {
      await router.replace(routePage(data.pages))
      return
    }
    const direct = new Set(data.series.map(item => item.id))
    const related = [...new Set(data.books.map(book => book.seriesId))].filter(id => !direct.has(id))
    const parents = new Map(matched.value.map(item => [item.id, item]))
    const missing = related.filter(id => !parents.has(id))
    for (let offset = 0; offset < missing.length && !signal.aborted; offset += 6) {
      await Promise.all(missing.slice(offset, offset + 6).map(async id => {
        try {
          parents.set(id, await getSeries(id, signal))
        } catch {
          // A series may have gone away while loading results.
        }
      }))
    }
    if (signal.aborted) return
    const oldBest = best.value?.series?.id
    result.value = data
    if (!data.errors.books) libraryCounts.value = data.libraryCounts
    matched.value = [...data.series, ...related.flatMap(id => parents.get(id) ?? [])]
    if (!retry && !series.value.length) group.value = books.value.length ? 'books' : lists.value.length ? 'lists' : 'collections'
    const bestSeries = best.value?.series?.id
    if (bestSeries === oldBest) return
    bestBook.value = undefined
    if (!bestSeries || !canStream(currentUser.value)) return
    void listSeriesBooks(bestSeries, new URLSearchParams({
      read_status: 'IN_PROGRESS', sort: 'readProgress.readDate,desc', size: '6', deleted: 'false',
    }), signal).then(({ content }) => {
      if (!signal.aborted && best.value?.series?.id === bestSeries) bestBook.value = resumeBook(content)
    }).catch(() => {})
  } finally {
    if (!signal.aborted) loading.value = false
  }
}
</script>

<template>
  <article class="find-read">
    <form class="search-box" role="search" @submit.prevent="submit()"
      @focusout="event => { if (!(event.currentTarget as HTMLElement).contains(event.relatedTarget as Node | null)) suggest = false }">
      <input id="catalog-search-input" v-model="query" type="search" maxlength="256" autocomplete="off"
        :aria-label="t('searchCatalog')" :placeholder="t('searchPlaceholder')" @keydown.esc.prevent="clearQuery"
        @input="suggest = true" @focus="suggest = true"
        @keydown.down="suggestions?.moveFocus($event, 1)" @keydown.up="suggestions?.moveFocus($event, -1)">
      <button type="submit" class="fr-button primary">{{ t('search') }}</button>
      <SearchSuggestions ref="suggestions" class="page-suggestions" :query="query" :active="suggest"
        @select="submit" @open="suggest = false" />
    </form>
    <fieldset v-if="libraries.length" class="library-picker" :aria-label="t('libraries')">
      <label v-for="library in libraries" :key="library.id" class="fr-chip" :class="{ selected: checkedLibraries.includes(library.id) }">
        <input type="checkbox" :checked="checkedLibraries.includes(library.id)" @change="changeLibrary(library.id, ($event.target as HTMLInputElement).checked)">
        {{ library.name }} <b v-if="result || Object.keys(libraryCounts).length">{{ libraryCounts[library.id] ?? 0 }}</b>
      </label>
    </fieldset>
    <div class="syntax">
      <span class="meta">{{ t('searchSyntax') }}</span>
      <button v-for="example in examples" :key="example" type="button" class="fr-chip" @click="setExample(example)"><code>{{ example }}</code></button>
    </div>
    <div class="search-body">
      <aside class="facets" :aria-label="t('searchFilters')">
        <div class="mobile-filters">
          <button type="button" class="fr-chip" :aria-expanded="showFilters" @click="showFilters = !showFilters">{{ t('searchFilters') }} ▾</button>
          <button type="button" class="fr-chip" :aria-pressed="filters.status === 'UNREAD'" @click="filterQuery('status', filters.status === 'UNREAD' ? '' : 'UNREAD')">{{ t('unread') }}</button>
          <button v-for="format in (['CBZ', 'EPUB'] as const)" :key="format" type="button" class="fr-chip" :aria-pressed="selectedMedia === format"
            @click="filterQuery('format', filters.format === format ? '' : format)">{{ format }}</button>
          <button type="button" class="fr-chip" :aria-pressed="filters.finished" @click="filterQuery('finished', filters.finished ? '' : '1')">{{ t('seriesFinished') }}</button>
        </div>
        <div class="facet-panel" :class="{ expanded: showFilters }">
          <p v-if="result" class="meta facet-count">{{ t('searchFacetCounts') }}</p>
          <fieldset>
            <legend>{{ t('readStatus') }}</legend>
            <label v-for="status in readStatuses" :key="status.id">
              <input type="radio" name="search-status" :checked="filters.status === status.id" @change="filterQuery('status', status.id)">
              {{ t(status.label) }}<small v-if="result">{{ status.id ? statusCounts[status.id] ?? 0 : statusTotal }}</small>
            </label>
          </fieldset>
          <fieldset>
            <legend>{{ t('fileFormat') }}</legend>
            <label v-for="format in searchFormats" :key="format">
              <input type="checkbox" :checked="selectedMedia === format" @change="filterQuery('format', filters.format === format ? '' : format)">
              {{ format }}<small v-if="result">{{ result.facets.formats[format] ?? 0 }}</small>
            </label>
          </fieldset>
          <label><input type="checkbox" :checked="filters.finished" @change="filterQuery('finished', filters.finished ? '' : '1')">{{ t('seriesFinished') }}</label>
          <label><input type="checkbox" :checked="filters.includeHidden"
            @change="filterQuery('hidden', filters.includeHidden ? '' : '1')">{{ t('searchIncludeHidden') }}</label>
          <button v-if="hasFilters" type="button" class="fr-text-link" @click="clear">{{ t('clearSearchFilters') }}</button>
        </div>
      </aside>

      <div class="results">
        <p v-if="loading && !result" class="fr-panel" role="status">{{ t('loading') }}</p>
        <p v-else-if="!canSearch" class="fr-panel empty">{{ t('searchStart') }}</p>
        <div v-else-if="!hasSearchErrors && !best && !lists.length && !collections.length" class="fr-panel empty">
          <b>{{ t('searchEmpty') }}</b><p v-if="text" class="meta">{{ text }}</p>
          <button v-if="hasFilters" type="button" class="fr-text-link" @click="clear">{{ t('clearSearchFilters') }}</button>
        </div>
        <template v-else>
          <nav class="groups" :aria-label="t('searchGroups')">
            <button v-for="item in groups" :key="item.id" type="button" :aria-pressed="group === item.id"
              :aria-controls="'search-' + item.id" :disabled="!item.count" @click="jumpTo(item.id)">
              {{ t(item.label) }} <b>{{ item.count }}</b>
            </button>
          </nav>
          <section v-if="best?.series" class="best" :aria-label="t('searchBest')">
            <RouterLink :to="seriesRoute(best.series.id)"><CoverImage :src="best.series.booksCount ? seriesThumbnail(best.series.id) : undefined" :new-since="seriesArrival(best.series)" eager /></RouterLink>
            <div>
              <span class="kicker">{{ t('searchBest') }} · {{ t('seriesHeading') }}</span>
              <h2><RouterLink :to="seriesRoute(best.series.id)">{{ seriesTitle(best.series, titles) }}</RouterLink></h2>
              <p class="meta">{{ t('bookCount', { count: best.series.booksCount }) }}<template v-if="best.series.booksMetadata.authors.length"> · {{ best.series.booksMetadata.authors.map(author => author.name).slice(0, 3).join(' · ') }}</template></p>
              <div class="fr-actions">
                <RouterLink v-if="bestBook" class="fr-button primary" :to="bookRouteFrom(bestBook.id, route.fullPath, readPage(bestBook))">{{ t('keepReading') }}</RouterLink>
                <RouterLink class="fr-button" :class="{ primary: !bestBook }" :to="seriesRoute(best.series.id)">{{ t('openSeries') }}</RouterLink>
              </div>
            </div>
          </section>
          <section v-else-if="best?.book" class="best" :aria-label="t('searchBest')">
            <RouterLink :to="bookRouteFrom(best.book.id, route.fullPath)"><CoverImage :src="readable(best.book) ? bookThumbnail(best.book.id) : undefined" :unread="!best.book.readProgress" :new-since="bookArrival(best.book)" eager /></RouterLink>
            <div>
              <span class="kicker">{{ t('searchBest') }} · {{ t('bookHeading') }}</span>
              <h2><RouterLink :to="bookRouteFrom(best.book.id, route.fullPath)">{{ bookTitle(best.book, titles) }}</RouterLink></h2>
              <p class="meta">{{ best.book.seriesTitle }}</p>
              <div class="fr-actions">
                <RouterLink class="fr-button primary" :to="bookRouteFrom(best.book.id, route.fullPath, best.book.readProgress && !best.book.readProgress.completed ? readPage(best.book) : undefined)">{{ t('openBook') }}</RouterLink>
              </div>
            </div>
          </section>
          <section v-if="series.length || result?.errors.series" id="search-series" class="result-section" :aria-label="t('searchSeriesGroup')">
            <h2>{{ t('searchSeriesGroup') }} <small>{{ seriesCount }}</small></h2>
            <div v-if="result?.errors.series" class="fr-message fr-actions">
              <p role="alert">{{ result.errors.series }}</p>
              <button type="button" class="fr-button" :disabled="loading" @click="loadResults('series')">{{ t('searchRetry') }}</button>
            </div>
            <div v-if="series.length" class="hits fr-grid">
              <RouterLink v-for="item in series" :key="item.id" :to="seriesRoute(item.id)">
                <CoverImage :src="item.booksCount ? seriesThumbnail(item.id) : undefined" :new-since="seriesArrival(item)" />
                <b>{{ seriesTitle(item, titles) }}</b><span class="meta">{{ t('bookCount', { count: item.booksCount }) }}</span>
              </RouterLink>
            </div>
          </section>
          <section v-if="result?.errors.groups" class="result-section" :aria-label="t('searchListsAndCollections')">
            <h2>{{ t('searchListsAndCollections') }}</h2>
            <div class="fr-message fr-actions">
              <p role="alert">{{ result.errors.groups }}</p>
              <button type="button" class="fr-button" :disabled="loading" @click="loadResults('groups')">{{ t('searchRetry') }}</button>
            </div>
          </section>
          <section v-if="lists.length" id="search-lists" class="result-section" :aria-label="t('readingLists')">
            <h2>{{ t('readingLists') }} <small>{{ result?.listTotal }}</small></h2>
            <div class="terms">
              <RouterLink v-for="list in lists" :key="list.id" class="fr-panel term" :to="{ name: 'readlist', params: { id: list.id } }">
                <CoverImage class="list-cover" :src="readlistThumbnail(list.id)" />
                <div>
                  <b><template v-for="(part, index) in highlight(list.name)" :key="index"><mark v-if="part.match">{{ part.text }}</mark><template v-else>{{ part.text }}</template></template></b>
                  <span class="meta">{{ t('bookCount', { count: list.bookIds.length }) }}</span>
                  <p v-if="list.summary"><template v-for="(part, index) in highlight(list.summary)" :key="index"><mark v-if="part.match">{{ part.text }}</mark><template v-else>{{ part.text }}</template></template></p>
                </div>
              </RouterLink>
            </div>
          </section>
          <section v-if="collections.length" id="search-collections" class="result-section" :aria-label="t('collections')">
            <h2>{{ t('collections') }} <small>{{ result?.collectionTotal }}</small></h2>
            <div class="collection-hits">
              <RouterLink v-for="item in collections" :key="item.id" class="fr-panel collection-hit" :to="{ name: 'collection', params: { id: item.id } }">
                <b><template v-for="(part, index) in highlight(item.name)" :key="index"><mark v-if="part.match">{{ part.text }}</mark><template v-else>{{ part.text }}</template></template></b>
                <span class="meta">{{ t('seriesCount', { count: item.seriesIds.length }) }}</span>
                <p v-if="item.summary"><template v-for="(part, index) in highlight(item.summary)" :key="index"><mark v-if="part.match">{{ part.text }}</mark><template v-else>{{ part.text }}</template></template></p>
              </RouterLink>
            </div>
          </section>
          <section v-if="books.length || result?.errors.books" id="search-books" class="result-section" :aria-label="t('searchBooksGroup')">
            <h2>{{ t('searchBooksGroup') }} <small>{{ bookCount }}</small></h2>
            <div v-if="result?.errors.books" class="fr-message fr-actions">
              <p role="alert">{{ result.errors.books }}</p>
              <button type="button" class="fr-button" :disabled="loading" @click="loadResults('books')">{{ t('searchRetry') }}</button>
            </div>
            <div v-if="books.length" class="hits fr-grid">
              <RouterLink v-for="book in books" :key="book.id" :to="bookRouteFrom(book.id, route.fullPath)">
                <CoverImage :src="readable(book) ? bookThumbnail(book.id) : undefined" :unread="!book.readProgress" :new-since="bookArrival(book)" />
                <b>{{ bookTitle(book, titles) }}</b><span class="meta">{{ bookFormat(book) }} · {{ t(readStatuses.find(status => status.id === bookStatus(book))?.label ?? 'unread') }}</span>
              </RouterLink>
            </div>
          </section>
          <template v-for="section in termSections" :key="section.id">
            <section v-if="section.terms.length" :id="'search-' + section.id" class="result-section" :aria-label="t(section.label)">
              <h2>{{ t(section.label) }} <small>{{ section.terms.length }}</small></h2>
              <div class="terms">
                <RouterLink v-for="[term, count] in section.terms" :key="term" class="fr-panel term"
                  :to="section.id === 'authors' ? authorRoute(term, filters.libraries.length === 1 ? filters.libraries[0] : undefined) : searchField('标签', term)">
                  <span aria-hidden="true" class="term-icon">{{ section.id === 'authors' ? Array.from(term)[0] : '#' }}</span>
                  <span><b>{{ term }}</b><span class="meta">{{ count }}</span></span>
                </RouterLink>
              </div>
            </section>
          </template>
        </template>
        <nav v-if="result && (page > 1 || page < result.pages)" class="fr-section fr-actions" :aria-label="t('paging')">
          <RouterLink v-if="page > 1" class="fr-button" :to="routePage(page - 1)">{{ t('previousPage') }}</RouterLink>
          <span class="fr-button">{{ t('pageOf', { page, pages: Math.max(page, result.pages) }) }}</span>
          <RouterLink v-if="page < result.pages" class="fr-button" :to="routePage(page + 1)">{{ t('nextPage') }}</RouterLink>
        </nav>
      </div>
    </div>
  </article>
</template>

<style scoped>
.library-picker { min-width: 0; max-width: 100%; display: flex; gap: 6px; margin: 12px 0 0; border: 0; padding: 0 0 4px; overflow-x: auto; }
.library-picker label { white-space: nowrap; flex: none; }
.library-picker .selected { border-color: var(--hanko); }
.library-picker input { accent-color: var(--hanko); }
.result-section { margin: 18px 0 23px; scroll-margin-top: 78px; }
.result-section h2 { border-bottom: 1px solid var(--ink); padding-bottom: 4px; margin-bottom: 8px; }
.result-section h2 small { color: var(--dim); font: 400 13px var(--mono); }
.result-section mark { color: var(--hanko); background: transparent; font-weight: 700; }
.result-section p { margin-top: 4px; }
.list-cover { width: 44px; flex: none; }
.collection-hits { display: flex; flex-wrap: wrap; gap: 6px; }
.collection-hit { display: inline-block; padding: 7px 10px; }
.collection-hit .meta { margin-inline-start: 6px; }
.collection-hit:hover { color: var(--hanko); }
.search-box { position: relative; display: flex; align-items: stretch; border: 2px solid var(--ink); background: var(--raised); box-shadow: var(--shadow); }
.search-box input { width: 100%; min-width: 0; height: 56px; padding: 8px 15px; border: 0; background: none; font: 22px var(--serif); }
.search-box > button { margin: 8px; flex: none; }
.page-suggestions { display: none; }
.syntax { display: flex; align-items: center; flex-wrap: wrap; gap: 5px 8px; padding-block: 12px; }
.syntax button { background: var(--raised-2); }
.search-body { display: grid; grid-template-columns: minmax(145px, 18%) minmax(0, 1fr); gap: 23px; margin-top: 12px; }
.facets { min-width: 0; }
.facet-count { margin-bottom: 8px; }
.facets fieldset { min-width: 0; border: 0; margin: 0 0 15px; padding: 0; }
.facets legend { font: 12px var(--mono); color: var(--dim); padding: 0; margin-bottom: 7px; }
.facets label { display: flex; align-items: baseline; gap: 6px; min-height: 28px; cursor: pointer; }
.facets label small { margin-inline-start: auto; font: 11px var(--mono); color: var(--dim); }
.facets input { accent-color: var(--hanko); }
.mobile-filters { display: none; }
.best { display: grid; grid-template-columns: minmax(76px, 142px) minmax(0, 1fr); align-items: center; gap: 22px; padding: 15px; border: 2px solid var(--ink); background: var(--raised); box-shadow: var(--shadow); }
.best h2 { margin: 4px 0 6px; }
.best .fr-actions { margin-top: 12px; }
.best .picture { border: 1px solid var(--line); }
.groups { display: flex; flex-wrap: wrap; gap: 3px 12px; border-bottom: 1px solid var(--line); margin-block: 14px; }
.groups button { border-bottom: 2px solid transparent; color: var(--dim); white-space: nowrap; padding: 6px 7px; }
.groups button[aria-pressed=true] { color: var(--hanko); border-color: var(--hanko); }
.groups b { margin-inline-start: 2px; font: 11px var(--mono); }
.hits .meta, .term .meta { display: block; }
.hits a:hover, .term:hover { color: var(--hanko); }
.terms { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, 182px), 1fr)); gap: 8px; }
.term { display: flex; gap: 8px; align-items: center; }
.term-icon { flex: 0 0 30px; text-align: center; background: var(--raised-2); color: var(--hanko); font: 20px var(--serif); }
.empty { border-style: dashed; padding: 22px; color: var(--dim); }
.empty b { color: var(--ink); }
@container room (max-width: 720px) {
  .search-box input { height: 47px; font-size: 17px; padding-inline: 9px; }
  .search-box > button { min-height: 30px; margin: 5px; }
  .page-suggestions { display: block; }
  .search-body { grid-template-columns: minmax(0, 1fr); gap: 8px; margin-top: 0; }
  .mobile-filters { display: flex; gap: 5px; overflow: auto; white-space: nowrap; padding: 3px; }
  .facet-panel { display: none; }
  .facet-panel.expanded { display: block; margin-top: 7px; padding: 10px; border: 1px solid var(--line); background: var(--raised); }
  .best { grid-template-columns: minmax(63px, 29%) minmax(0, 1fr); gap: 11px; padding: 9px; }
  .best h2 { font-size: 19px; }
  .groups { flex-wrap: nowrap; overflow-x: auto; gap: 3px; }
}
@container room (max-width: 720px) {
  [data-density="tight"] .search-box > button { min-height: 36px; }
  [data-density="loose"] .search-box > button { min-height: 44px; }
}
@media (pointer: coarse) {
  [data-density="tight"] .search-box > button,
  [data-density="loose"] .search-box > button { min-height: 44px; }
}
</style>
