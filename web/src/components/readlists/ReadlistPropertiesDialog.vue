<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { bookThumbnail, listBooks, type Book } from '../../api/books'
import {
  COVER_UPLOAD_LIMIT_BYTES,
  fetchBookAsCoverFile,
  listThumbnails,
  selectThumbnail,
  thumbnailImageUrl,
  uploadThumbnail,
  type CatalogThumbnail,
} from '../../api/catalogManagement'
import { ApiError, describeApiError } from '../../api/client'
import { createReadlist, deleteReadlist, updateReadlist, type ReadList } from '../../api/readlists'
import { t } from '../../i18n'
import CoverImage from '../catalog/CoverImage.vue'

const props = defineProps<{ readList?: ReadList }>()
const emit = defineEmits<{ close: []; saved: [readList: ReadList]; changed: [message: string]; deleted: [id: string] }>()

const dialog = ref<HTMLDialogElement>()
const deleteButton = ref<HTMLButtonElement>()
const keepButton = ref<HTMLButtonElement>()
const fileInput = ref<HTMLInputElement>()
const name = ref(props.readList?.name ?? '')
const summary = ref(props.readList?.summary ?? '')
const ordered = ref(props.readList?.ordered ?? true)
const confirming = ref(false)
const busy = ref(false)
const error = ref('')
let savedProperties: ReadList | undefined

const bookQuery = ref('')
const firstBook = ref<Book>()
const suggestions = ref<Book[]>([])
const searchBusy = ref(false)
const searchError = ref('')
let searchTimer: number | undefined
let searchRequest: AbortController | undefined

const coverRequest = new AbortController()
const thumbnails = ref<CatalogThumbnail[]>([])
const coverError = ref('')
const coverLoaded = ref(false)
const pickedThumbnailId = ref<string>()
const coverFile = ref<File>()
const coverPreview = ref('')
const currentThumbnailId = computed(() => thumbnails.value.find(item => item.selected)?.id)
const coverBookIds = computed(() => props.readList?.bookIds.slice(0, 3) ?? [])
const pickedBookId = ref<string>()
const coverBusy = computed(() => !!pickedBookId.value && !coverFile.value)
let coverPick = 0
const activeThumbnailId = computed(() => coverFile.value || pickedBookId.value ? undefined : pickedThumbnailId.value ?? currentThumbnailId.value)

function title(book: Book) {
  return book.metadata.title || book.name
}

function stopSearch() {
  window.clearTimeout(searchTimer)
  searchRequest?.abort()
  searchBusy.value = false
}

function chooseBook(book: Book) {
  stopSearch()
  firstBook.value = book
  bookQuery.value = ''
  suggestions.value = []
  searchError.value = ''
}

async function searchBooks(chooseOnEnter = false) {
  stopSearch()
  const query = bookQuery.value.trim()
  if (!query) return

  const controller = new AbortController()
  searchRequest = controller
  searchBusy.value = true
  searchError.value = ''
  try {
    const page = await listBooks(
      new URLSearchParams({ search: query, size: '8', deleted: 'false' }),
      controller.signal,
    )
    if (controller.signal.aborted) return
    suggestions.value = page.content
    if (!chooseOnEnter) return
    const normalized = query.toLocaleLowerCase('zh-Hans-CN')
    const exact = page.content.filter(book =>
      [title(book), book.name].some(value => value.toLocaleLowerCase('zh-Hans-CN') === normalized),
    )
    if (exact.length === 1) chooseBook(exact[0])
    else if (page.content.length === 1) chooseBook(page.content[0])
  } catch (cause) {
    if (!controller.signal.aborted) searchError.value = describeApiError(cause)
  } finally {
    if (!controller.signal.aborted) searchBusy.value = false
  }
}

function chooseBookByEnter(event: KeyboardEvent) {
  if (event.isComposing) return
  event.preventDefault()
  void searchBooks(true)
}

watch(bookQuery, value => {
  stopSearch()
  suggestions.value = []
  searchError.value = ''
  if (value.trim()) {
    searchBusy.value = true
    searchTimer = window.setTimeout(() => { void searchBooks() }, 180)
  }
}, { flush: 'sync' })

async function loadThumbnails(id: string) {
  coverError.value = ''
  try {
    thumbnails.value = await listThumbnails('readlists', id, coverRequest.signal)
    coverLoaded.value = true
  } catch (cause) {
    if (!coverRequest.signal.aborted) coverError.value = describeApiError(cause)
  }
}

function clearUpload() {
  if (coverPreview.value) URL.revokeObjectURL(coverPreview.value)
  coverFile.value = undefined
  coverPreview.value = ''
  pickedBookId.value = undefined
  coverPick += 1
}

function bookCoverSelected(id: string, index: number) {
  if (coverFile.value || pickedBookId.value) return pickedBookId.value === id
  return index === 0 && coverLoaded.value && !activeThumbnailId.value
}

async function pickBook(id: string, index: number) {
  if (pickedBookId.value === id) return
  clearUpload()
  pickedThumbnailId.value = undefined
  error.value = ''
  // Without an uploaded cover the list already follows its first book.
  if (index === 0 && !currentThumbnailId.value) return
  pickedBookId.value = id
  const pick = coverPick
  try {
    const file = await fetchBookAsCoverFile(id)
    if (pick !== coverPick) return
    coverFile.value = file
    coverPreview.value = URL.createObjectURL(file)
  } catch {
    if (pick !== coverPick) return
    pickedBookId.value = undefined
    error.value = '读取这本书的封面失败，请重试。'
  }
}

function chooseUpload(event: Event) {
  const input = event.target as HTMLInputElement
  const file = input.files?.[0]
  input.value = ''
  if (!file) return
  error.value = ''
  if (file.size > COVER_UPLOAD_LIMIT_BYTES) {
    error.value = t('coverTooLarge')
    return
  }
  if (!file.size || (file.type && !file.type.startsWith('image/'))) {
    error.value = '请选择有效的封面图片。'
    return
  }
  clearUpload()
  coverFile.value = file
  coverPreview.value = URL.createObjectURL(file)
  pickedThumbnailId.value = undefined
}

function pickThumbnail(id: string) {
  clearUpload()
  pickedThumbnailId.value = id
  error.value = ''
}

function dismiss() {
  if (busy.value) return
  if (confirming.value) {
    confirming.value = false
    error.value = ''
    void nextTick(() => deleteButton.value?.focus())
    return
  }
  dialog.value?.close()
  if (savedProperties) emit('saved', savedProperties)
  else emit('close')
}

function askToDelete() {
  error.value = ''
  confirming.value = true
  void nextTick(() => keepButton.value?.focus())
}

async function save() {
  const list = savedProperties ?? props.readList
  const book = firstBook.value
  if (busy.value || !name.value.trim() || (!list && !book)) return
  busy.value = true
  error.value = ''
  const values = { name: name.value.trim(), summary: summary.value, ordered: ordered.value }
  let savingCover = false
  try {
    if (!list && book) {
      const created = await createReadlist({ ...values, bookIds: [book.id] })
      dialog.value?.close()
      emit('saved', created)
      return
    }
    if (!list) return
    if (values.name !== list.name || values.summary !== list.summary || values.ordered !== list.ordered) {
      const version = await updateReadlist(list.id, values, list.version)
      savedProperties = { ...list, ...values, version }
    }
    savingCover = true
    if (coverFile.value) {
      await uploadThumbnail('readlists', list.id, coverFile.value)
    } else if (pickedThumbnailId.value && pickedThumbnailId.value !== currentThumbnailId.value) {
      await selectThumbnail('readlists', list.id, pickedThumbnailId.value)
    }
    dialog.value?.close()
    emit('saved', savedProperties ?? list)
  } catch (cause) {
    let message = describeApiError(cause)
    if (!savingCover && list && cause instanceof ApiError && cause.status === 409) {
      dialog.value?.close()
      emit('changed', message)
      return
    }
    if (savingCover && cause instanceof ApiError) {
      if (cause.status === 413) message = t('coverTooLarge')
      if (cause.status === 415) message = '服务器无法读取这张图片，请换一张。'
    }
    error.value = savedProperties && savingCover ? '属性已保存，封面更新失败。' + message : message
  } finally {
    busy.value = false
  }
}

async function removeList() {
  if (busy.value || !props.readList) return
  busy.value = true
  error.value = ''
  try {
    const id = props.readList.id
    await deleteReadlist(id)
    dialog.value?.close()
    emit('deleted', id)
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    busy.value = false
  }
}

onMounted(() => {
  dialog.value?.showModal()
  if (props.readList) void loadThumbnails(props.readList.id)
})
onBeforeUnmount(() => {
  dialog.value?.close()
  stopSearch()
  coverRequest.abort()
  clearUpload()
})
</script>

<template>
  <dialog
    ref="dialog"
    class="readlist-properties"
    aria-labelledby="readlist-properties-title"
    @cancel.prevent="dismiss"
  >
    <h2 id="readlist-properties-title">
      {{ confirming ? '删除阅读列表' : readList ? '改阅读列表属性' : '新建阅读列表' }}
    </h2>
    <form v-if="confirming" @submit.prevent="removeList">
      <p class="confirm-note">确定删除「{{ readList?.name }}」？只删除这份列表，里面的书会保留在原书库。</p>
      <p v-if="error" class="message error" role="alert">{{ error }}</p>
      <div class="actions">
        <button ref="keepButton" type="button" class="action" :disabled="busy" @click="dismiss">{{ t('cancel') }}</button>
        <button type="submit" class="action primary" :disabled="busy">{{ t('collectionConfirmDelete') }}</button>
      </div>
    </form>
    <form v-else @submit.prevent="save">
      <label class="field">
        <span>名字</span>
        <input v-model="name" required autocomplete="off" autofocus :disabled="busy">
      </label>
      <label class="field">
        <span>{{ t('summary') }}</span>
        <textarea v-model="summary" rows="3" :disabled="busy"></textarea>
      </label>
      <fieldset class="field" :disabled="busy">
        <legend>排序</legend>
        <div class="ordering">
          <label :class="{ selected: ordered }">
            <input v-model="ordered" type="radio" name="readlist-order" :value="true">
            <span>按我排的顺序<small>可以拖动调整，阅读器里「下一本」按这个顺序走</small></span>
          </label>
          <label :class="{ selected: !ordered }">
            <input v-model="ordered" type="radio" name="readlist-order" :value="false">
            <span>按发行日<small>自动排，不能拖</small></span>
          </label>
        </div>
      </fieldset>
      <div v-if="!readList" class="field">
        <label for="readlist-first-book">加书</label>
        <input
          id="readlist-first-book"
          v-model="bookQuery"
          :disabled="busy"
          autocomplete="off"
          placeholder="输入第一本书的书名"
          @keydown.enter="chooseBookByEnter"
        >
        <p v-if="firstBook" class="book-chosen" role="status">第 1 本 · {{ title(firstBook) }}</p>
        <p v-else class="message">创建时至少加入一本书。</p>
        <p v-if="searchError" class="message error" role="alert">{{ searchError }}</p>
        <p v-else-if="searchBusy" class="message" role="status">{{ t('loading') }}</p>
        <ul v-else-if="suggestions.length" class="book-suggestions" aria-label="匹配书籍">
          <li v-for="book in suggestions" :key="book.id">
            <button type="button" :disabled="busy" @click="chooseBook(book)">
              {{ title(book) }} <small v-if="book.seriesTitle">{{ book.seriesTitle }}</small>
            </button>
          </li>
        </ul>
        <p v-else-if="bookQuery.trim()" class="message" role="status">{{ t('extNoMatch') }}</p>
      </div>
      <fieldset class="field" :disabled="busy">
        <legend>{{ t('covers') }}</legend>
        <p v-if="!readList" class="message">加书之后自动用第一本</p>
        <template v-else>
          <div class="cover-options">
            <button
              v-for="(id, index) in coverBookIds"
              :key="id"
              type="button"
              class="cover-option"
              :class="{ selected: bookCoverSelected(id, index) }"
              :disabled="!coverLoaded"
              :aria-pressed="bookCoverSelected(id, index)"
              @click="pickBook(id, index)"
            >
              <CoverImage class="cover-image" :src="pickedBookId === id && coverPreview || bookThumbnail(id)" eager />
              <small>第 {{ index + 1 }} 本</small>
            </button>
            <button
              v-for="(thumbnail, index) in thumbnails"
              :key="thumbnail.id"
              type="button"
              class="cover-option"
              :class="{ selected: activeThumbnailId === thumbnail.id }"
              :aria-pressed="activeThumbnailId === thumbnail.id"
              :aria-label="'已上传封面 ' + (index + 1)"
              @click="pickThumbnail(thumbnail.id)"
            >
              <CoverImage class="cover-image" :src="thumbnailImageUrl('readlists', readList.id, thumbnail.id)" eager />
              <small>已上传 {{ index + 1 }}</small>
            </button>
            <button type="button" class="cover-option" :class="{ selected: coverFile && !pickedBookId }" @click="fileInput?.click()">
              <CoverImage v-if="coverPreview && !pickedBookId" class="cover-image" :src="coverPreview" eager />
              <span v-else class="cover-image upload" aria-hidden="true">＋</span>
              <small>上传</small>
            </button>
            <input ref="fileInput" type="file" accept="image/*" hidden @change="chooseUpload">
          </div>
          <p v-if="coverError" class="message error" role="alert">
            {{ coverError }}
            <button type="button" class="retry" @click="loadThumbnails(readList.id)">{{ t('readerRetry') }}</button>
          </p>
        </template>
      </fieldset>
      <p v-if="error" class="message error" role="alert">{{ error }}</p>
      <div class="actions">
        <button v-if="readList" ref="deleteButton" type="button" class="action danger" :disabled="busy" @click="askToDelete">
          删除这个列表
        </button>
        <button type="button" class="action" :disabled="busy" @click="dismiss">{{ t('cancel') }}</button>
        <button type="submit" class="action primary" :disabled="busy || coverBusy || !name.trim() || (!readList && !firstBook)">
          {{ readList ? t('save') : '创建阅读列表' }}
        </button>
      </div>
    </form>
  </dialog>
</template>

<style scoped>
.readlist-properties {
  --top-gap: min(70px, 8dvh);
  width: min(640px, calc(100% - 32px));
  max-height: calc(100dvh - var(--top-gap) - 16px);
  margin: var(--top-gap) auto auto;
  padding: 22px 24px;
  overflow: auto;
  color: var(--text);
  background: var(--paper);
  border: 2px solid var(--ink);
  box-shadow: var(--shadow);
}
.readlist-properties::backdrop { background: rgb(0 0 0 / 55%); }
h2 { color: var(--ink); font: 22px var(--serif); letter-spacing: .08em; }
.field {
  display: grid;
  min-inline-size: 0;
  gap: 6px;
  margin: 14px 0 0;
  padding: 0;
  border: 0;
}
.field > :is(span, label, legend) { color: var(--faint); font: 11px var(--mono); letter-spacing: .08em; }
.field > legend { margin-bottom: 6px; padding: 0; }
.field > :is(input:not([type=file]), textarea) {
  width: 100%;
  min-height: 38px;
  padding: 8px 10px;
  border: 1px solid var(--line);
  background: var(--raised);
  color: var(--text);
  font: inherit;
}
textarea { min-height: 90px; resize: vertical; }
.ordering { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 8px; }
.ordering label {
  display: flex;
  gap: 8px;
  align-items: flex-start;
  border: 1px solid var(--line);
  padding: 10px 12px;
  font-size: 13px;
  cursor: pointer;
}
.ordering label.selected { border-color: var(--ink); background: var(--raised); }
.ordering input { flex: none; margin: 4px 0 0; accent-color: var(--hanko); }
.ordering small, .book-suggestions small { display: block; color: var(--dim); font-size: 11px; }
.cover-options { display: flex; flex-wrap: wrap; gap: 10px; }
.cover-option { width: 64px; min-width: 0; padding: 0; text-align: center; }
.cover-option small { display: block; margin-top: 3px; color: var(--dim); font: 10px var(--mono); }
.cover-image { width: 100%; aspect-ratio: 2 / 3; border: 1px solid var(--line); }
.cover-option.selected .cover-image { outline: 3px solid var(--hanko); outline-offset: -3px; }
.cover-image.upload {
  display: grid;
  place-items: center;
  background: var(--raised);
  border-style: dashed;
  color: var(--dim);
  font-size: 22px;
}
.book-chosen, .book-suggestions button { overflow-wrap: anywhere; }
.book-suggestions {
  max-height: 144px;
  overflow: auto;
  padding: 0;
  border: 1px solid var(--line);
  list-style: none;
}
.book-suggestions li + li { border-top: 1px solid var(--line); }
.book-suggestions button { width: 100%; padding: 6px 10px; text-align: left; }
.book-suggestions button:hover { background: var(--raised); }
.message { color: var(--dim); font-size: 12px; }
.error { margin-top: 6px; color: var(--hanko); }
.retry { padding: 0 4px; text-decoration: underline; }
.confirm-note { margin-top: 14px; overflow-wrap: anywhere; }
.actions { display: flex; justify-content: flex-end; gap: 10px; flex-wrap: wrap; margin-top: 20px; }
.action { min-height: 40px; padding: 0 16px; border: var(--btn-w) solid var(--line); border-radius: var(--btn-radius); }
.action:enabled:hover { border-color: var(--ink); }
.action.primary { color: var(--on-hanko); background: var(--hanko); border-color: var(--hanko); }
.action.danger { margin-right: auto; color: var(--hanko); border-color: var(--hanko); }
@media (max-width: 480px) {
  .readlist-properties { --top-gap: 16px; padding: 16px; }
  .ordering { grid-template-columns: 1fr; }
  .action { padding-inline: 10px; }
}

[data-density="tight"] .action { min-height: 36px; }
[data-density="loose"] .action { min-height: 44px; }
@media (pointer: coarse) {
  [data-density="tight"] .action,
  [data-density="loose"] .action { min-height: 44px; }
}
</style>
