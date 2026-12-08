<script setup lang="ts">
import { roomPreferences } from '../lib/room-preferences'
import { computed, onUnmounted, ref } from 'vue'
import { RouterLink, useRoute } from 'vue-router'
import { bookThumbnail, fullPage, getBook, listSeriesBooks, type Book } from '../api/books'
import { describeApiError } from '../api/client'
import { displayTitles, type DisplayTitle, type DisplayTitles } from '../api/ext'
import { listLibraries } from '../api/libraries'
import { getBookDoujin, getRrLibrary, type DoujinBookDetailData } from '../api/doujin'
import { bookState, updateBookState, type SeriesState } from '../api/personal'
import { appendToReadlist, containingReadlists, getReadlist, listReadlists, type ReadList } from '../api/readlists'
import { canDownload, canStream } from '../api/users'
import CoverImage from '../components/catalog/CoverImage.vue'
import BookNeighbors from '../components/find-read/BookNeighbors.vue'
import BookPagePreview from '../components/find-read/BookPagePreview.vue'
import CatalogManagement from '../components/find-read/CatalogManagement.vue'
import ContainingReadlists from '../components/find-read/ContainingReadlists.vue'
import DisplayTitleEditor from '../components/find-read/DisplayTitleEditor.vue'
import ReadStatusActions from '../components/find-read/ReadStatusActions.vue'
import ReadingOptions from '../components/find-read/ReadingOptions.vue'
import { listThumbnails } from '../api/catalogManagement'
import ExternalDetails from '../components/find-read/ExternalDetails.vue'
import DoujinBookDetail from '../components/doujin/DoujinBookDetail.vue'
import { t } from '../i18n'
import { bookSourcePath } from '../lib/book-source'
import { authorRoute, bookFormat, bookTitle, libraryRoute, progressPercent, readable, readerRoute, readPage, searchField, seriesRoute } from '../lib/catalog'
import { currentUser } from '../router'

const route = useRoute()
const id = String(route.params.id)
const readingContext = route.query.context ?? history.state?.readlistContext
const sourcePath = computed(() => bookSourcePath(route.query.from))
const controller = new AbortController()
const { signal } = controller
onUnmounted(() => controller.abort())

const book = ref<Book>()
const doujinDetail = ref<DoujinBookDetailData>()
const isDoujinView = ref(false)
const coverRevision = ref('')
const hasCustomCover = ref(false)
const titles = ref<DisplayTitles>({ books: {}, series: {} })
const titlesLoaded = ref(false)
const library = ref('')
const seriesBooks = ref<Book[]>([])
const containing = ref<ReadList[]>([])
const availableLists = ref<ReadList[]>([])
const selectedList = ref('')
const listOpen = ref(false)
const personal = ref<SeriesState>()
const busy = ref(false)
const error = ref('')
const actionError = ref('')
const admin = computed(() => Boolean(currentUser.value?.roles.includes('ADMIN')))
const authors = computed(() => [...new Set(book.value?.metadata.authors.map(author => author.name))])
const current = computed(() => book.value ? readPage(book.value) : 1)
const progress = computed(() => book.value ? progressPercent(book.value) : 0)
const total = computed(() => book.value?.media.pagesCount ?? 0)
const ready = computed(() => book.value && readable(book.value))
const canRead = computed(() => ready.value && canStream(currentUser.value))
const imagePages = computed(() => ready.value && book.value && (book.value.media.mediaProfile !== 'EPUB' || book.value.media.epubDivinaCompatible) ? total.value : 0)
const index = computed(() => seriesBooks.value.findIndex(book => book.id === id))
const previous = computed(() => index.value > 0 ? seriesBooks.value[index.value - 1] : undefined)
const next = computed(() => index.value >= 0 ? seriesBooks.value[index.value + 1] : undefined)
const requestedPage = computed(() => {
  const requested = typeof route.query.page === 'string' ? Number(route.query.page) : NaN
  if (Number.isSafeInteger(requested) && requested >= 1 && requested <= total.value) return requested
})
const targetPage = computed(() => requestedPage.value ?? (book.value?.readProgress?.completed ? 1 : current.value))

function updateTitle(title: DisplayTitle | null) {
  if (title) titles.value.books[id] = title
  else delete titles.value.books[id]
}

async function load() {
  error.value = ''
  try {
    const [detail, thumbs] = await Promise.all([
      getBook(id, signal),
      listThumbnails('books', id, signal).catch(() => []),
    ])
    if (signal.aborted) return
    const [rrLibRes, djRes] = await Promise.allSettled([
      getRrLibrary(detail.libraryId, signal),
      getBookDoujin(id, signal),
    ])
    if (signal.aborted) return
    if (rrLibRes.status === 'fulfilled') {
      library.value = rrLibRes.value.name
    }
    if (djRes.status === 'fulfilled') {
      doujinDetail.value = djRes.value
      isDoujinView.value =
        (rrLibRes.status === 'fulfilled' && rrLibRes.value.resolvedKind === 'doujin')
        || djRes.value.isTankoubon
    }
    const selected = thumbs.find(item => item.selected)
    hasCustomCover.value = Boolean(selected && selected.type !== 'GENERATED')
    book.value = detail
    void containingReadlists(id, signal).then(data => { containing.value = data }).catch(() => {})
  } catch (cause) {
    if (!signal.aborted) error.value = describeApiError(cause)
  }
}

async function togglePersonal(key: 'hidden' | 'favorite') {
  if (!personal.value || busy.value) return
  busy.value = true
  actionError.value = ''
  try {
    personal.value = await updateBookState(id, { [key]: !personal.value[key] })
  } catch (cause) {
    if (!signal.aborted) actionError.value = describeApiError(cause)
  } finally {
    busy.value = false
  }
}

async function openLists() {
  listOpen.value = !listOpen.value
  if (!listOpen.value) return
  actionError.value = ''
  try {
    const { content } = await listReadlists(new URLSearchParams({ unpaged: 'true' }), signal)
    availableLists.value = content.filter(list => !list.filtered && !list.bookIds.includes(id))
    selectedList.value = availableLists.value[0]?.id ?? ''
  } catch (cause) {
    if (!signal.aborted) actionError.value = describeApiError(cause)
  }
}

async function addToList() {
  if (!selectedList.value || busy.value) return
  busy.value = true
  actionError.value = ''
  try {
    // Re-read membership so an older selection cannot replace newer members.
    const list = await getReadlist(selectedList.value, signal)
    if (list.filtered) {
      actionError.value = t('restrictedListEdit')
      return
    }
    if (!list.bookIds.includes(id)) await appendToReadlist(list, id)
    containing.value = await containingReadlists(id, signal)
    listOpen.value = false
  } catch (cause) {
    if (!signal.aborted) actionError.value = describeApiError(cause)
  } finally {
    busy.value = false
  }
}

void load().then(() => {
  const detail = book.value
  if (!detail || signal.aborted) return
  void displayTitles(signal).then(data => { titles.value = data }).catch(() => {}).finally(() => { titlesLoaded.value = true })
  void listLibraries(signal).then(rows => { library.value = rows.find(row => row.id === detail.libraryId)?.name ?? '' }).catch(() => {})
  void listSeriesBooks(detail.seriesId, new URLSearchParams({ unpaged: 'true', deleted: 'false', sort: 'metadata.numberSort,asc' }), signal)
    .then(data => { seriesBooks.value = data.content }).catch(() => {})
  void bookState(id, signal).then(data => { personal.value = data }).catch(() => {})
})
</script>

<template>
  <article class="find-read">
    <p v-if="error" role="alert">{{ error }}</p>
    <p v-else-if="!book" role="status">{{ t('loading') }}</p>
    <DoujinBookDetail
      v-else-if="book && isDoujinView && doujinDetail"
      :book="book"
      :doujin="doujinDetail"
      :library-name="library"
      :has-custom-cover="hasCustomCover"
      :cover-revision="coverRevision"
      :admin="admin"
      :reading-context="readingContext"
      :localized-title="roomPreferences.localizedTitles.value ? titles.books[id] : undefined"
      @cover-changed="coverRevision = $event"
      @changed="load"
    >
      <template v-if="titlesLoaded && roomPreferences.localizedTitles.value && (titles.books[id] || admin)" #title-editor>
        <DisplayTitleEditor entity="books" :id="id" :title="titles.books[id]"
          :original="doujinDetail.originalFilename || book.metadata.title || book.name" :admin="admin" @updated="updateTitle" />
      </template>
      <template #source-link>
        <template v-if="sourcePath">
          <RouterLink :to="sourcePath">{{ t('bookReturnSource') }}</RouterLink><i>/</i>
        </template>
      </template>
      <template #personal-actions>
        <button type="button" class="fr-button" :aria-pressed="Boolean(personal?.favorite)" :disabled="!personal || busy"
          @click="togglePersonal('favorite')"><span aria-hidden="true">♥</span> {{ t('favorite') }}</button>
        <ReadStatusActions entity="books" :id="id" :refresh="load"
          :can-mark-read="Boolean(ready && !book.readProgress?.completed)" :can-mark-unread="Boolean(book.readProgress)" />
        <p v-if="actionError" class="fr-message" role="alert">{{ actionError }}</p>
      </template>
      <template #preview>
        <BookPagePreview v-if="canRead && imagePages" :book="book" :pages="imagePages" :reading-context="readingContext" />
      </template>
      <template #reading-context>
        <ContainingReadlists class="fr-section" :containing="containing" />
        <BookNeighbors :previous="previous" :next="next" :titles="titles" />
      </template>
    </DoujinBookDetail>
    <template v-else-if="book">
      <nav class="fr-crumb">
        <template v-if="sourcePath">
          <RouterLink :to="sourcePath">{{ t('bookReturnSource') }}</RouterLink><span>/</span>
        </template>
        <RouterLink :to="libraryRoute()">{{ t('libraries') }}</RouterLink>
        <template v-if="library"><span>/</span><RouterLink :to="libraryRoute(book.libraryId)">{{ library }}</RouterLink></template>
        <span>/</span><RouterLink :to="seriesRoute(book.seriesId)">{{ (roomPreferences.localizedTitles.value && titles.series[book.seriesId]?.zh) || book.seriesTitle }}</RouterLink>
        <span>/</span><span>{{ bookTitle(book, titles) }}</span>
      </nav>

      <section class="fr-head book-head">
        <div>
          <CoverImage eager :src="hasCustomCover ? bookThumbnail(id) + (coverRevision ? '?v=' + encodeURIComponent(coverRevision) : '') : canRead && imagePages ? fullPage(id, 1) : ready ? bookThumbnail(id) + (coverRevision ? '?v=' + encodeURIComponent(coverRevision) : '') : undefined" />
          <div class="fr-tags book-format">
            <span v-if="book.metadata.number" class="meta">{{ t('editFieldNumber') }} {{ book.metadata.number }}</span>
            <span v-if="bookFormat(book)" class="meta">{{ bookFormat(book) }}</span>
            <span v-if="total" class="meta">{{ t('pagesCount', { count: total }) }}</span>
            <span class="meta">{{ book.size }}</span>
          </div>
        </div>
        <div class="fr-title">
          <div class="book-series">
            <RouterLink class="fr-text-link" :to="seriesRoute(book.seriesId)">{{ (roomPreferences.localizedTitles.value && titles.series[book.seriesId]?.zh) || book.seriesTitle }}</RouterLink>
            <template v-for="author in authors" :key="author"> · <RouterLink class="fr-text-link" :to="authorRoute(author, book.libraryId)">{{ author }}</RouterLink></template>
          </div>
          <h1>{{ bookTitle(book, titles) }}</h1>
          <DisplayTitleEditor v-if="titlesLoaded && roomPreferences.localizedTitles.value" entity="books" :id="id"
            :title="titles.books[id]" :original="book.metadata.title || book.name" :admin="admin" @updated="updateTitle" />
          <div class="progress-card">
            <strong v-if="book.readProgress && !book.readProgress.completed && total">{{ t('reachedPage', { page: current }) }} <small>/ {{ total }}</small></strong>
            <strong v-else>{{ t(book.readProgress?.completed ? 'read' : 'unread') }}</strong>
            <div v-if="canRead" class="read-actions">
              <RouterLink class="fr-button primary" :to="readerRoute(id, requestedPage, readingContext)">
                {{ t(book.readProgress && !book.readProgress.completed ? 'keepReading' : 'startReading') }}
              </RouterLink>
              <ReadingOptions :id="id" :page="targetPage" :context="readingContext" />
            </div>
            <span class="fr-progress"><i :style="{ width: progress + '%' }" /></span>
            <div class="progress-foot meta">
              <span>{{ progress }}%</span>
              <span v-if="book.readProgress">{{ [book.readProgress.readDate?.slice(0, 10), book.readProgress.deviceName].filter(Boolean).join(' · ') }}</span>
              <RouterLink v-if="canRead && targetPage > 1" class="fr-text-link" :to="readerRoute(id, 1, readingContext)">{{ t('startFromFirst') }}</RouterLink>
            </div>
          </div>
          <dl v-if="book.metadata.releaseDate || book.metadata.isbn || book.metadata.tags.length" class="fr-facts">
            <template v-if="book.metadata.releaseDate"><dt>{{ t('releaseDate') }}</dt><dd>{{ book.metadata.releaseDate }}</dd></template>
            <template v-if="book.metadata.isbn"><dt>ISBN</dt><dd>{{ book.metadata.isbn }}</dd></template>
            <template v-if="book.metadata.tags.length">
              <dt>{{ t('tags') }}</dt><dd class="fr-tags"><RouterLink v-for="tag in book.metadata.tags" :key="tag" :to="searchField('标签', tag)" class="fr-chip">{{ tag }}</RouterLink></dd>
            </template>
          </dl>
          <div class="fr-actions book-actions">
            <a v-if="canDownload(currentUser) && !book.deleted" class="fr-button" :href="'/api/v1/books/' + encodeURIComponent(id) + '/file'">{{ t('download') }}</a>
            <button v-if="admin" type="button" class="fr-button" :aria-expanded="listOpen" @click="openLists">{{ t('addToList') }}</button>
            <button type="button" class="fr-button" :aria-pressed="Boolean(personal?.hidden)" :disabled="!personal || busy" @click="togglePersonal('hidden')">{{ t('hidden') }}</button>
            <button type="button" class="fr-button" :aria-pressed="Boolean(personal?.favorite)" :disabled="!personal || busy"
              @click="togglePersonal('favorite')"><span aria-hidden="true">♥</span> {{ t('favorite') }}</button>
            <ReadStatusActions entity="books" :id="id" :refresh="load"
              :can-mark-read="Boolean(ready && !book.readProgress?.completed)" :can-mark-unread="Boolean(book.readProgress)" />
            <CatalogManagement v-if="admin" entity="books" :id="id" :book="book"
              :library-name="library" :display-title="bookTitle(book, titles)"
              @cover-changed="coverRevision = $event" @changed="load" />
          </div>
          <form v-if="listOpen" class="fr-editor" @submit.prevent="addToList">
            <label>{{ t('readingLists') }} <select v-model="selectedList">
              <option v-for="list in availableLists" :key="list.id" :value="list.id">{{ list.name }}</option>
            </select></label>
            <button type="submit" class="fr-button" :disabled="!selectedList || busy">{{ t('includeBookInList') }}</button>
          </form>
          <p v-if="actionError" class="fr-message" role="alert">{{ actionError }}</p>
          <p v-if="!ready" class="fr-message">
            {{ t('unavailableBook') }}<template v-if="book.media.comment?.trim()"> {{ book.media.comment }}</template>
          </p>
        </div>
      </section>

      <BookPagePreview v-if="canRead && imagePages" :book="book" :pages="imagePages" :reading-context="readingContext" />

      <ExternalDetails :book-id="id" :book-title="book.metadata.title || book.name" :book-pages="book.media.pagesCount"
        :series-id="book.seriesId" :admin="admin" />

      <div class="fr-section book-info">
        <div v-if="book.metadata.summary || containing.length">
          <template v-if="book.metadata.summary">
            <header class="fr-section-head"><h2>{{ t('summary') }}</h2></header>
            <p class="book-summary">{{ book.metadata.summary }}</p>
          </template>
          <ContainingReadlists :containing="containing" :class="{ 'fr-section': book.metadata.summary }" />
        </div>
        <section>
          <header class="fr-section-head"><h2>{{ t('fileInfo') }}</h2></header>
          <dl class="fr-facts">
            <template v-if="admin && book.url"><dt>{{ t('filePath') }}</dt><dd class="meta">{{ book.url }}</dd></template>
            <template v-if="bookFormat(book)"><dt>{{ t('fileFormat') }}</dt><dd>{{ bookFormat(book) }}</dd></template>
            <dt>{{ t('fileSize') }}</dt><dd>{{ book.size }}</dd>
            <template v-if="book.fileLastModified"><dt>{{ t('fileModified') }}</dt><dd>{{ book.fileLastModified.slice(0, 10) }}</dd></template>
          </dl>
        </section>
      </div>

      <BookNeighbors :previous="previous" :next="next" :titles="titles" />
    </template>
  </article>
</template>

<style scoped>
.book-head { grid-template-columns: minmax(150px, 270px) minmax(0, 1fr); }
.book-format { margin-top: 10px; }
.book-format span { padding: 3px 6px; border: 1px solid var(--line); background: var(--raised); }
.book-series { color: var(--dim); font-size: 12px; }
.progress-card { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 7px 12px; align-items: center; max-width: 560px; padding: 14px; margin-top: 13px; border: 2px solid var(--ink); background: var(--raised); }
.read-actions { display: flex; justify-content: flex-end; flex-wrap: wrap; gap: 4px; }
.progress-card strong { font: 25px var(--serif); }
.progress-card small { color: var(--dim); font: 12px var(--mono); }
.progress-card .fr-progress { grid-column: 1/-1; height: 5px; }
.progress-foot { grid-column: 1/-1; display: flex; flex-wrap: wrap; gap: 5px 10px; }
.book-actions { margin-top: 12px; }
.book-info { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 16px; }
.book-summary { white-space: pre-line; }
@container room (max-width: 720px) {
  .book-head { grid-template-columns: minmax(0, 1fr); }
  .book-head > div:first-child { width: 58%; max-width: 240px; justify-self: center; }
  .progress-card { padding: 7px; gap: 6px; }
  .progress-card strong { font-size: 16px; }
  .progress-card :deep(.fr-button) { min-height: 30px; padding: 3px 6px; }
  .book-info { grid-template-columns: 1fr; }
}
@container room (max-width: 720px) {
  [data-density="tight"] .progress-card :deep(.fr-button) { min-height: 36px; }
  [data-density="loose"] .progress-card :deep(.fr-button) { min-height: 44px; }
}
@media (pointer: coarse) {
  [data-density="tight"] .progress-card :deep(.fr-button),
  [data-density="loose"] .progress-card :deep(.fr-button) { min-height: 44px; }
}
</style>
