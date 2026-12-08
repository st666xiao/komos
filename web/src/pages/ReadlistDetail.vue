<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from 'vue'
import { RouterLink, useRoute, useRouter } from 'vue-router'
import { bookThumbnail, listBooks, type Book } from '../api/books'
import { ApiError, describeApiError } from '../api/client'
import { displayTitles, type DisplayTitles } from '../api/ext'
import { listLibraries, type Library } from '../api/libraries'
import {
  getReadlist, readlistBooks, readlistSlots, readlistZip, updateReadlist, type ReadList, type ReadlistFilters,
} from '../api/readlists'
import { canDownload, canStream } from '../api/users'
import CoverImage from '../components/catalog/CoverImage.vue'
import ReadlistPropertiesDialog from '../components/readlists/ReadlistPropertiesDialog.vue'
import { t } from '../i18n'
import { bookRoute, bookTitle, progressPercent, readPage, readable, resumeBook } from '../lib/catalog'
import { reorderList } from '../lib/collection-manage'
import { slotRows, type SlotRow } from '../lib/readlist-slots'
import { currentUser } from '../router'

const id = String(useRoute().params.id)
const router = useRouter()
const controller = new AbortController()
const { signal } = controller
onUnmounted(() => controller.abort())

const progressChoices = [
  { value: '', name: '全部' },
  { value: 'UNREAD', name: '没读过' },
  { value: 'IN_PROGRESS', name: '在读' },
  { value: 'READ', name: '读完' },
] as const

const list = ref<ReadList>()
const books = ref<Book[]>([])
const libraries = ref<Library[]>([])
const titles = ref<DisplayTitles>({ books: {}, series: {} })
const error = ref('')
const editError = ref('')
const notice = ref('')
const draft = ref<Book[]>()
const saving = ref(false)
const properties = ref(false)
const covers = ref(false)
const progress = ref<ReadlistFilters['read_status']>('')
const library = ref('')
const tag = ref('')
const filteredMembers = ref<Set<string>>()
const filterError = ref('')
const filterBusy = ref(false)
const draggedId = ref('')
const dropTarget = ref('')
const handles = new Map<string, HTMLButtonElement>()
const addQuery = ref('')
const suggestions = ref<Book[]>([])
const addError = ref('')
const searching = ref(false)
let searchTask: Promise<void> | undefined

const admin = computed(() => currentUser.value?.roles.includes('ADMIN'))
const restricted = computed(() => Boolean(list.value?.filtered || list.value?.bookIds.length !== books.value.length))
const filtering = computed(() => Boolean(progress.value || library.value || tag.value))
const canEditMembers = computed(() => Boolean(draft.value && !restricted.value && !saving.value))
const canReorder = computed(() => Boolean(canEditMembers.value && list.value?.ordered && !filtering.value))
const source = computed(() => draft.value ?? books.value)
const filterBooks = computed(() => [...books.value, ...(draft.value ?? [])])
const tags = computed(() => [...new Set(filterBooks.value.flatMap(book => book.metadata.tags))].sort((a, b) => a.localeCompare(b, 'zh')))
const catalogueLibraries = computed(() => libraries.value.filter(item => filterBooks.value.some(book => book.libraryId === item.id)))
const slots = ref<(string | null)[]>([])
const placed = computed(() => slotRows(slots.value))
// 按发行日排的列表没有固定位置，占位放在最后。
const inPlace = computed(() => Boolean(restricted.value && list.value?.ordered && slots.value.length))
const numbers = computed(() => new Map(placed.value.flatMap(row => row.kind === 'book' ? [[row.id, row.number] as const] : [])))
const withheldCount = computed(() => slots.value.filter(slot => slot === null).length)
function withheldBefore(number: number) {
  if (!inPlace.value || filtering.value || draft.value) return undefined
  return placed.value.find(row => row.kind === 'withheld' && row.number + row.count === number) as Extract<SlotRow, { kind: 'withheld' }> | undefined
}
const withheldLast = computed(() => {
  if (!restricted.value) return undefined
  if (!inPlace.value || filtering.value) return { count: withheldCount.value }
  const last = placed.value.at(-1)
  return last?.kind === 'withheld' ? last : undefined
})
const rows = computed(() => {
  const ordered = list.value?.ordered || !draft.value ? source.value : [...source.value].sort(byReleaseDate)
  return ordered.map((book, index) => ({ book, number: inPlace.value ? numbers.value.get(book.id) ?? index + 1 : index + 1 })).filter(({ book }) => {
    if (!filtering.value) return true
    if (!draft.value) return filteredMembers.value?.has(book.id) ?? false
    const status = book.readProgress?.completed ? 'READ' : book.readProgress ? 'IN_PROGRESS' : 'UNREAD'
    return (!progress.value || progress.value === status)
      && (!library.value || library.value === book.libraryId)
      && (!tag.value || book.metadata.tags.includes(tag.value))
  })
})
const read = computed(() => source.value.filter(book => book.readProgress?.completed).length)
const resume = computed(() => resumeBook(books.value))
const resumeIndex = computed(() => (inPlace.value && numbers.value.get(resume.value?.id ?? ''))
  || books.value.findIndex(book => book.id === resume.value?.id) + 1)
const fan = computed(() => [...new Set([resume.value, ...books.value])].filter((book): book is Book => Boolean(book && readable(book))).slice(0, 3))

function byReleaseDate(left: Book, right: Book) {
  return (left.metadata.releaseDate ?? '').localeCompare(right.metadata.releaseDate ?? '')
    || left.id.localeCompare(right.id)
}

function progressText(book: Book) {
  if (book.readProgress?.completed) return t('read')
  if (book.readProgress && book.media.pagesCount) return t('pageProgress', { page: readPage(book), total: book.media.pagesCount })
  return t('unread')
}

async function load() {
  error.value = ''
  try {
    const [detail, members] = await Promise.all([getReadlist(id, signal), readlistBooks(id, signal)])
    const positions = detail.filtered ? await readlistSlots(id, signal).catch(() => []) : []
    if (signal.aborted) return
    const byId = new Map(members.content.map(book => [book.id, book]))
    books.value = detail.ordered ? detail.bookIds.flatMap(bookId => byId.get(bookId) ?? []) : members.content
    slots.value = positions
    list.value = detail
  } catch (cause) {
    if (!signal.aborted) error.value = describeApiError(cause)
  }
}

watch([progress, library, tag, list, draft], async (_, __, onCleanup) => {
  filteredMembers.value = undefined
  filterError.value = ''
  filterBusy.value = false
  if (!list.value || !filtering.value || draft.value) return
  const request = new AbortController()
  onCleanup(() => request.abort())
  filterBusy.value = true
  try {
    const data = await readlistBooks(id, request.signal, { read_status: progress.value, library_id: library.value, tag: tag.value })
    if (!request.signal.aborted) filteredMembers.value = new Set(data.content.map(book => book.id))
  } catch (cause) {
    if (!request.signal.aborted) filterError.value = describeApiError(cause)
  } finally {
    if (!request.signal.aborted) filterBusy.value = false
  }
})

function startEditing() {
  editError.value = ''
  notice.value = ''
  if (!list.value || restricted.value || !admin.value) return
  const byId = new Map(books.value.map(book => [book.id, book]))
  draft.value = list.value.bookIds.flatMap(bookId => byId.get(bookId) ?? [])
  covers.value = false
}

function stopEditing() {
  draft.value = undefined
  addQuery.value = ''
  clearDrag()
}

function setHandle(bookId: string, element: unknown) {
  if (element instanceof HTMLButtonElement) handles.set(bookId, element)
  else handles.delete(bookId)
}

function move(bookId: string, destination: number) {
  if (!canReorder.value || !draft.value) return
  const index = draft.value.findIndex(book => book.id === bookId)
  if (destination < 0 || destination >= draft.value.length || index === destination) return
  draft.value = reorderList(draft.value, index, destination)
}

async function moveByKey(bookId: string, shift: number) {
  const index = draft.value?.findIndex(book => book.id === bookId) ?? -1
  if (index < 0) return
  move(bookId, index + shift)
  await nextTick()
  handles.get(bookId)?.focus()
}

function dragStart(event: DragEvent, bookId: string) {
  if (!canReorder.value || !event.dataTransfer) return
  draggedId.value = bookId
  event.dataTransfer.effectAllowed = 'move'
  event.dataTransfer.setData('text/plain', bookId)
}

function dragOver(event: DragEvent, bookId: string) {
  if (!canReorder.value || !draggedId.value) return
  event.preventDefault()
  dropTarget.value = bookId
}

function clearDrag() {
  draggedId.value = ''
  dropTarget.value = ''
}

function drop(event: DragEvent, bookId: string) {
  if (!canReorder.value || !draggedId.value || !draft.value) return
  event.preventDefault()
  move(draggedId.value, draft.value.findIndex(book => book.id === bookId))
  clearDrag()
}

function touchDragStart(event: PointerEvent, bookId: string) {
  if (event.pointerType !== 'touch' || !event.isPrimary || !canReorder.value) return
  const handle = event.currentTarget as HTMLElement
  handle.setPointerCapture(event.pointerId)
  draggedId.value = bookId
}

function touchDragMove(event: PointerEvent) {
  if (event.pointerType !== 'touch' || !event.isPrimary || !canReorder.value || !draggedId.value) return
  const item = document.elementFromPoint(event.clientX, event.clientY)?.closest<HTMLElement>('[data-book-id]')
  dropTarget.value = item?.dataset.bookId ?? ''
}

function touchDragEnd(event: PointerEvent) {
  if (event.pointerType !== 'touch' || !event.isPrimary || !draft.value) return
  if (draggedId.value && dropTarget.value) move(draggedId.value, draft.value.findIndex(book => book.id === dropTarget.value))
  clearDrag()
}

function remove(bookId: string) {
  if (canEditMembers.value && draft.value && draft.value.length > 1) {
    draft.value = draft.value.filter(book => book.id !== bookId)
  }
}

const availableBooks = computed(() => suggestions.value.filter(book => !draft.value?.some(item => item.id === book.id)))

watch(addQuery, (query, _, onCleanup) => {
  searchTask = undefined
  suggestions.value = []
  addError.value = ''
  searching.value = false
  if (!query.trim()) return
  const request = new AbortController()
  onCleanup(() => request.abort())
  searching.value = true
  searchTask = listBooks(new URLSearchParams({ search: query.trim(), deleted: 'false', size: '20' }), request.signal)
    .then(data => { if (!request.signal.aborted) suggestions.value = data.content })
    .catch(cause => { if (!request.signal.aborted) addError.value = describeApiError(cause) })
    .finally(() => { if (!request.signal.aborted) searching.value = false })
}, { flush: 'sync' })

function addBook(book: Book) {
  if (!canEditMembers.value || !draft.value || draft.value.some(item => item.id === book.id)) return
  draft.value = [...draft.value, book]
  addQuery.value = ''
}

async function addFromQuery() {
  const query = addQuery.value.trim()
  if (!query || !canEditMembers.value) return
  await searchTask
  if (signal.aborted || addQuery.value.trim() !== query) return
  const exact = availableBooks.value.filter(book =>
    bookTitle(book, titles.value).localeCompare(query, undefined, { sensitivity: 'accent' }) === 0
    || book.metadata.title.localeCompare(query, undefined, { sensitivity: 'accent' }) === 0,
  )
  const candidates = exact.length ? exact : availableBooks.value
  if (candidates.length === 1) addBook(candidates[0])
}

async function save() {
  if (!canEditMembers.value || !draft.value || !list.value || !admin.value) return
  saving.value = true
  editError.value = ''
  try {
    const latest = await getReadlist(id, signal)
    if (latest.filtered || latest.ordered !== list.value.ordered || latest.bookIds.length !== list.value.bookIds.length
      || latest.bookIds.some((bookId, index) => bookId !== list.value?.bookIds[index])) {
      stopEditing()
      editError.value = t(latest.filtered ? 'restrictedListEdit' : 'listOrderChanged')
      await load()
      return
    }
    await updateReadlist(id, { bookIds: draft.value.map(book => book.id) }, latest.version)
    await load()
    stopEditing()
    if (!error.value) notice.value = t('saved')
  } catch (cause) {
    if (signal.aborted) return
    editError.value = describeApiError(cause)
    if (cause instanceof ApiError && cause.status === 409) {
      stopEditing()
      await load()
    }
  } finally {
    saving.value = false
  }
}

async function reloadChanged(message: string) {
  properties.value = false
  editError.value = message
  await load()
}

async function saveProperties() {
  properties.value = false
  await load()
}

void load()
void listLibraries(signal).then(data => { libraries.value = data }).catch(() => {})
void displayTitles(signal).then(data => { titles.value = data }).catch(() => {})
</script>

<template>
  <article class="find-read">
    <p v-if="error" role="alert">{{ error }}</p>
    <p v-else-if="!list" role="status">{{ t('loading') }}</p>
    <template v-if="list">
      <nav class="fr-crumb"><RouterLink :to="{ name: 'readlists' }">{{ t('readingLists') }}</RouterLink><span>/</span><span>{{ list.name }}</span></nav>
      <section class="list-head">
        <div>
          <span class="kicker">{{ t('readingLists') }} · {{ t('bookCount', { count: books.length }) }} · {{ list.ordered ? '有顺序' : '按发行日' }}</span>
          <h1>{{ list.name }}</h1>
          <p v-if="list.summary" class="list-summary">{{ list.summary }}</p>
          <div class="fr-actions">
            <RouterLink v-if="resume && canStream(currentUser)" class="fr-button primary" :to="bookRoute(resume.id, resume.readProgress?.completed ? 1 : readPage(resume), 'readlist:' + id)">
              <span>{{ resume.readProgress && !resume.readProgress.completed ? t('listResume', { number: resumeIndex }) : t('listStart', { number: resumeIndex }) }}</span>
              <small>{{ bookTitle(resume, titles) }}<template v-if="resume.readProgress && !resume.readProgress.completed"> · P {{ readPage(resume) }}</template></small>
            </RouterLink>
            <a v-if="canDownload(currentUser) && books.length" class="fr-button" :href="readlistZip(id)">下载整个列表 ZIP</a>
            <template v-if="admin && !draft">
              <button type="button" class="fr-button" :disabled="restricted" @click="startEditing">编辑</button>
              <button type="button" class="fr-button" @click="properties = true">改属性</button>
            </template>
          </div>
          <p v-if="admin && restricted" class="meta">{{ t('restrictedListEdit') }}</p>
        </div>
        <div v-if="fan.length" class="fan" aria-hidden="true">
          <CoverImage v-for="book in fan" :key="book.id" :src="bookThumbnail(book.id)" eager />
        </div>
      </section>

      <ReadlistPropertiesDialog v-if="admin && properties" :read-list="list"
        @close="properties = false" @saved="saveProperties" @changed="reloadChanged" @deleted="router.push({ name: 'readlists' })" />

      <section class="fr-section">
        <div v-if="draft" class="editbar">
          <b>编辑中</b>
          <span class="meta">{{ list.ordered ? '拖 ⋮⋮ 调顺序 · ' : '' }}× 移出列表，书不受影响</span>
          <div class="fr-actions">
            <button type="button" class="fr-button" :disabled="saving" @click="stopEditing(); editError = ''">撤销</button>
            <button type="button" class="fr-button primary" :disabled="!canEditMembers" @click="save">完成</button>
          </div>
        </div>
        <header class="fr-section-head list-filters">
          <h2 v-if="!draft">{{ t('contents') }}</h2>
          <div class="fr-switch" role="group" aria-label="阅读进度">
            <button v-for="choice in progressChoices" :key="choice.value" type="button"
              :aria-pressed="progress === choice.value" @click="progress = choice.value">{{ choice.name }}</button>
          </div>
          <label class="filter-field">书库
            <select v-model="library" aria-label="书库">
              <option value="">全部</option>
              <option v-for="item in catalogueLibraries" :key="item.id" :value="item.id">{{ item.name }}</option>
            </select>
          </label>
          <label class="filter-field">标签
            <select v-model="tag" aria-label="标签">
              <option value="">全部</option>
              <option v-for="item in tags" :key="item" :value="item">{{ item }}</option>
            </select>
          </label>
          <span class="meta">{{ t('listProgress', { read, total: source.length }) }}</span>
          <span v-if="draft && filtering" class="meta">筛选时不能拖动</span>
          <div v-if="!draft" class="fr-switch">
            <button type="button" :aria-pressed="!covers" @click="covers = false">{{ t('contents') }}</button>
            <button type="button" :aria-pressed="covers" @click="covers = true">{{ t('covers') }}</button>
          </div>
        </header>
        <p v-if="editError || filterError" role="alert" class="fr-message">{{ editError || filterError }}</p>
        <p v-if="notice" role="status" class="fr-message">{{ notice }}</p>
        <p v-if="filterBusy" role="status" class="fr-message">{{ t('loading') }}</p>
        <p v-else-if="!rows.length && !restricted && !filterError" class="fr-message">{{ filtering ? '没有符合筛选的书' : t('shelfEmpty') }}</p>
        <ol class="contents" :class="{ 'fr-grid': covers }" :aria-label="t('contents')" role="list">
          <template v-for="{ book, number } in rows" :key="book.id">
          <li v-if="withheldBefore(number)" :value="withheldBefore(number)?.number" class="toc-item withheld">{{ t('withheldBooks', { count: withheldBefore(number)!.count }) }}</li>
          <li :value="number" class="toc-item" :data-book-id="book.id"
            :class="{ done: book.readProgress?.completed, now: book.id === resume?.id && book.readProgress && !book.readProgress.completed,
              'toc-editing': draft, 'drop-target': dropTarget === book.id && draggedId !== book.id }"
            @dragover="dragOver($event, book.id)" @drop="drop($event, book.id)">
            <button v-if="canReorder" :ref="el => setHandle(book.id, el)" type="button" class="handle" draggable="true"
              :aria-label="'调整第 ' + number + ' 本顺序'"
              aria-keyshortcuts="ArrowUp ArrowDown"
              @dragstart="dragStart($event, book.id)" @dragend="clearDrag"
              @pointerdown="touchDragStart($event, book.id)" @pointermove="touchDragMove" @pointerup="touchDragEnd"
              @pointercancel="clearDrag"
              @keydown.up.prevent="moveByKey(book.id, -1)" @keydown.down.prevent="moveByKey(book.id, 1)">⋮⋮</button>
            <RouterLink :to="bookRoute(book.id, undefined, 'readlist:' + id)" class="toc-link">
              <span class="index">{{ number }}</span>
              <CoverImage :src="readable(book) ? bookThumbnail(book.id) : undefined" :unread="!book.readProgress" />
              <span class="toc-title">
                <b>{{ bookTitle(book, titles) }}</b>
                <span v-if="book.metadata.authors.length" class="meta">{{ [...new Set(book.metadata.authors.map(author => author.name))].join(' · ') }}</span>
              </span>
              <span class="fr-progress"><i :style="{ width: progressPercent(book) + '%' }" /></span>
              <span class="meta toc-progress">{{ progressText(book) }}</span>
            </RouterLink>
            <button v-if="draft" type="button" class="fr-chip remove-book"
              :aria-label="t('removeEntry', { number })" :disabled="!canEditMembers || draft.length === 1"
              @click="remove(book.id)">×</button>
          </li>
          </template>
          <li v-if="withheldLast" class="toc-item withheld">{{ withheldLast.count ? t('withheldBooks', { count: withheldLast.count }) : t('catalogRestricted') }}</li>
        </ol>
        <form v-if="draft" class="add-book" @submit.prevent="addFromQuery">
          <label for="readlist-add-book">加书</label>
          <input id="readlist-add-book" v-model="addQuery" type="search" autocomplete="off"
            :disabled="!canEditMembers" placeholder="输入书名，回车加到末尾">
          <ul v-if="availableBooks.length" aria-label="找到的书">
            <li v-for="book in availableBooks" :key="book.id">
              <button type="button" :disabled="!canEditMembers" @click="addBook(book)">
                {{ bookTitle(book, titles) }} <span class="meta">{{ book.seriesTitle }}</span>
              </button>
            </li>
          </ul>
          <p v-else-if="addError" role="alert">{{ addError }}</p>
          <p v-else-if="searching" role="status">{{ t('loading') }}</p>
          <p v-else-if="addQuery.trim()" role="status">没有找到可添加的书</p>
        </form>
      </section>
    </template>
  </article>
</template>

<style scoped>
.list-head { display: grid; grid-template-columns: minmax(0, 1fr) minmax(155px, 30%); gap: 24px; align-items: center; }
.list-head h1 { margin: 4px 0 8px; }
.list-head .primary { flex-wrap: wrap; }
.list-head .primary small { font: 11px var(--mono); }
.list-summary { white-space: pre-line; color: var(--dim); margin-bottom: 12px; }
.list-head .fr-actions { margin-top: 12px; }
.fan { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); align-items: center; padding: 8px 8px 8px 10px; }
.fan :deep(.picture) { border: 2px solid var(--ink); box-shadow: var(--shadow); transform: rotate(-10deg) translateX(8px); }
.fan :deep(.picture:nth-child(2)) { transform: none; z-index: 1; }
.fan :deep(.picture:nth-child(3)) { transform: rotate(10deg) translateX(-8px); }
.contents { list-style: none; padding: 0; }
.toc-item { border-bottom: 1px solid var(--line); }
.toc-item.now { box-shadow: inset 4px 0 var(--hanko); background: var(--raised); }
.toc-item.done .toc-progress { color: var(--ok); }
.toc-link { display: grid; grid-template-columns: 42px 47px minmax(0, 1fr) minmax(44px, 14%) minmax(46px, 9%); padding: calc(9px + (var(--row-y) - 16px) / 2) 9px; gap: 12px; align-items: center; }
.toc-link:hover { background: var(--raised); }
.index { font: 24px var(--serif); text-align: center; color: var(--dim); }
.now .index { color: var(--hanko); }
.done .index { color: var(--ink); }
.toc-title { min-width: 0; }
.toc-title span { display: block; }
.toc-progress { text-align: end; }
.list-head h1, .list-summary, .toc-title { overflow-wrap: anywhere; }
.editbar, .add-book { display: flex; align-items: center; flex-wrap: wrap; gap: 8px 12px; padding: 10px 12px; border: 1px solid var(--line); background: var(--raised); }
.editbar { border: 2px solid var(--ink); }
.editbar b { color: var(--hanko); }
.editbar .fr-actions { margin-inline-start: auto; }
.list-filters { align-items: center; }
.filter-field { display: flex; align-items: center; gap: 5px; color: var(--dim); font-size: 12px; }
.filter-field select, .add-book input { min-width: 0; padding: 6px 8px; color: var(--ink); border: 1px solid var(--line); background: var(--paper); }
.filter-field select { max-width: min(25vw, 15rem); }
.toc-editing { display: flex; align-items: center; padding-inline: 4px; }
.toc-editing .toc-link { min-width: 0; flex: 1; }
.toc-editing .handle, .remove-book { flex: none; color: var(--dim); }
.handle { min-width: 25px; min-height: 34px; padding: 2px; cursor: grab; font-size: 17px; touch-action: none; }
.handle:active { cursor: grabbing; }
.drop-target { box-shadow: inset 0 -2px var(--hanko); }
.remove-book { font-size: 18px; min-width: 30px; padding: 0; }
.add-book { margin-top: 10px; }
.add-book input { flex: 1; }
.add-book ul, .add-book p { width: 100%; margin: 0; }
.add-book ul { list-style: none; padding: 0; max-height: 220px; overflow: auto; }
.add-book li button { text-align: start; width: 100%; padding: 5px 8px; overflow-wrap: anywhere; }
.add-book li button:hover { background: var(--paper); }
.withheld { color: var(--dim); border: 1px dashed var(--line); padding: 14px 20px; margin-top: 6px; }
.fr-grid .toc-link { display: flex; flex-direction: column; align-items: stretch; }
.fr-grid .index { text-align: start; }
.fr-grid .toc-progress { text-align: start; }
@container room (max-width: 720px) {
  .list-head { grid-template-columns: minmax(0, 1fr); gap: 8px; }
  .fan { width: 48%; max-width: 240px; padding-block: 4px; }
  .toc-link { grid-template-columns: 25px 37px minmax(0, 1fr) auto; gap: 8px; padding-inline: 6px; }
  .toc-link .fr-progress { display: none; }
  .index { font-size: 18px; }
}
</style>
