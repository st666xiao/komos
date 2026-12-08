<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { bookThumbnail, listBooks, type Book } from '../../api/books'
import { ApiError, describeApiError } from '../../api/client'
import { createReadlist, matchComicrack, type ComicrackMatch, type ReadList } from '../../api/readlists'
import CoverImage from '../catalog/CoverImage.vue'

const emit = defineEmits<{ close: []; created: [list: ReadList] }>()

type Step = 1 | 2 | 3
type MatchStatus = 'matched' | 'multiple' | 'missing'
interface Choice { id: string; label: string }
interface MatchRow {
  position: number
  source: string
  status: MatchStatus
  choices: Choice[]
  selected: Choice | null
  skipped: boolean
  query: string
}
interface ManualSearch { position: number; results: Book[]; pending: boolean; error: string }

const steps = ['选文件', '核对匹配', '命名并创建']
const statusLabels: Record<MatchStatus, string> = { matched: '对上了', multiple: '选一个', missing: '没找到' }
const fileLimit = 1024 * 1024
const step = ref<Step>(1)
const heading = ref<HTMLHeadingElement>()
const nameInput = ref<HTMLInputElement>()
const file = ref<File>()
const draggingFile = ref(false)
const matching = ref(false)
const saving = ref(false)
const error = ref('')
const rows = ref<MatchRow[]>([])
const showAll = ref(false)
const name = ref('')
const summary = ref('')
const duplicateName = ref('')
const manualSearch = ref<ManualSearch>()
let matchController: AbortController | undefined
let searchController: AbortController | undefined
let active = true

const counts = computed(() => {
  const total = { matched: 0, multiple: 0, missing: 0 }
  for (const row of rows.value) total[row.status]++
  return total
})
const needsReview = computed(() => counts.value.multiple + counts.value.missing)
const visibleRows = computed(() => showAll.value ? rows.value : rows.value.filter(row => row.status !== 'matched'))
const selectedIds = computed(() => rows.value.flatMap(row => row.selected ? [row.selected.id] : []))
const bookIds = computed(() => [...new Set(selectedIds.value)])
const skippedCount = computed(() => rows.value.length - selectedIds.value.length)
const repeatedCount = computed(() => selectedIds.value.length - bookIds.value.length)

onMounted(() => heading.value?.focus())
onBeforeUnmount(() => {
  active = false
  matchController?.abort()
  searchController?.abort()
})

function clearSearch(position?: number) {
  if (position !== undefined && manualSearch.value?.position !== position) return
  searchController?.abort()
  manualSearch.value = undefined
}

async function showStep(next: Step) {
  clearSearch()
  error.value = ''
  step.value = next
  await nextTick()
  if (next === 3) nameInput.value?.focus()
  else heading.value?.focus()
}

function selectFile(files?: FileList | null) {
  if (matching.value || !files?.length) return
  file.value = undefined
  rows.value = []
  error.value = ''
  if (files.length !== 1) {
    error.value = '请一次选择一个 .cbl 文件。'
    return
  }
  const selected = files[0]
  if (!selected || !/\.cbl$/i.test(selected.name)) {
    error.value = '请选择 ComicRack 导出的 .cbl 文件。'
    return
  }
  if (selected.size > fileLimit) {
    error.value = '.cbl 文件不能超过 1 MiB。'
    return
  }
  file.value = selected
  void matchFile()
}

function onFileChange(event: Event) {
  const input = event.target as HTMLInputElement
  selectFile(input.files)
  input.value = ''
}

function onFileDrop(event: DragEvent) {
  draggingFile.value = false
  selectFile(event.dataTransfer?.files)
}

function toRows(result: ComicrackMatch): MatchRow[] {
  return result.requests.map(({ request, matches }, index) => {
    const choices = matches.flatMap(({ series, books }) => books.map(book => {
      const details = [book.title]
      if (series.title !== book.title) details.push(series.title)
      if (book.number) details.push('#' + book.number)
      if (series.releaseDate) details.push(series.releaseDate.slice(0, 4))
      return { id: book.bookId, label: details.join(' · ') }
    }))
    const candidates = [...new Map(choices.map(choice => [choice.id, choice])).values()]
    const selected = candidates.length === 1 ? candidates[0] : null
    return {
      position: index + 1,
      source: [request.series[0], request.number && '#' + request.number].filter(Boolean).join(' '),
      status: selected ? 'matched' : candidates.length ? 'multiple' : 'missing',
      choices: candidates,
      selected,
      skipped: false,
      query: '',
    }
  })
}

function matchError(cause: unknown) {
  if (cause instanceof ApiError) {
    if (cause.status === 413) return '.cbl 文件不能超过 1 MiB。'
    switch (cause.serverMessage) {
      case 'ERR_1015': return '无法读取这个 .cbl 文件，请检查文件格式。'
      case 'ERR_1029': return '这个 .cbl 文件里没有书。'
      case 'ERR_1030': return '这个 .cbl 文件缺少列表名称。'
      case 'ERR_1031': return '这个 .cbl 文件里有条目缺少系列或册号。'
    }
  }
  return describeApiError(cause)
}

async function matchFile() {
  if (!file.value || matching.value) return
  if (rows.value.length) {
    await showStep(2)
    return
  }
  matchController = new AbortController()
  const { signal } = matchController
  matching.value = true
  error.value = ''
  try {
    const result = await matchComicrack(file.value, signal)
    if (signal.aborted) return
    rows.value = toRows(result)
    name.value = result.readListMatch.name
    duplicateName.value = result.readListMatch.errorCode === 'ERR_1009' ? name.value : ''
    summary.value = ''
    showAll.value = false
    await showStep(2)
  } catch (cause) {
    if (!signal.aborted) error.value = matchError(cause)
  } finally {
    if (!signal.aborted) matching.value = false
  }
}

function chooseCandidate(row: MatchRow, event: Event) {
  const id = (event.target as HTMLSelectElement).value
  row.selected = row.choices.find(choice => choice.id === id) ?? null
  row.skipped = !row.selected
}

async function searchForBook(row: MatchRow) {
  const term = row.query.trim()
  if (!term) return
  clearSearch()
  searchController = new AbortController()
  const { signal } = searchController
  const search = { position: row.position, results: [] as Book[], pending: false, error: '' }
  manualSearch.value = { ...search, pending: true }
  try {
    const query = new URLSearchParams({ search: term, size: '12', deleted: 'false' })
    const { content } = await listBooks(query, signal)
    if (!signal.aborted) manualSearch.value = { ...search, results: content }
  } catch (cause) {
    if (!signal.aborted) manualSearch.value = { ...search, error: describeApiError(cause) }
  }
}

function bookLabel(book: Book) {
  return [book.metadata.title || book.name, book.seriesTitle, book.metadata.number && '#' + book.metadata.number]
    .filter(Boolean).join(' · ')
}

function chooseBook(row: MatchRow, book: Book) {
  row.selected = { id: book.id, label: bookLabel(book) }
  row.skipped = false
  clearSearch(row.position)
}

function skipBook(row: MatchRow) {
  row.selected = null
  row.skipped = true
  clearSearch(row.position)
}

function rowLabel(row: MatchRow) {
  if (row.skipped) return '已跳过'
  if (row.selected && row.status !== 'matched') return '已选'
  return statusLabels[row.status]
}

async function createList() {
  const title = name.value.trim()
  if (!title || !bookIds.value.length || saving.value) return
  saving.value = true
  error.value = ''
  try {
    const list = await createReadlist({ name: title, summary: summary.value.trim(), ordered: true, bookIds: bookIds.value })
    if (active) emit('created', list)
  } catch (cause) {
    if (!active) return
    error.value = cause instanceof ApiError && cause.serverMessage === 'Read list name already exists'
      ? '已有同名阅读列表，请换一个名字。'
      : describeApiError(cause)
    saving.value = false
  }
}
</script>

<template>
  <article class="find-read readlist-import">
    <div class="import-crumb">
      <button type="button" :disabled="saving" @click="emit('close')">列表</button>
      <span aria-hidden="true">/</span>
      <span>导入</span>
    </div>
    <header class="import-head">
      <p class="kicker">导入 · COMICRACK .CBL</p>
      <h1 ref="heading" tabindex="-1">导入阅读列表</h1>
      <p class="lede">把 ComicRack 导出的 .cbl 文件里的书，对到书库里的书，建成一个阅读列表。</p>
    </header>
    <ol class="steps" aria-label="导入步骤">
      <li v-for="(label, index) in steps" :key="label" :aria-current="step === index + 1 ? 'step' : undefined">
        <span>{{ index + 1 }}</span>{{ label }}
      </li>
    </ol>

    <template v-if="step === 1">
      <div class="file-drop" :class="{ dragging: draggingFile }"
        @dragover.prevent="draggingFile = !matching" @dragleave.self="draggingFile = false" @drop.prevent="onFileDrop">
        <p>把 ComicRack 的 .cbl 文件拖到这里</p>
        <label class="fr-button file-picker">
          选择 .cbl 文件
          <input type="file" accept=".cbl" aria-label="选择 .cbl 文件" :disabled="matching" @change="onFileChange">
        </label>
        <p v-if="file" class="meta">{{ file.name }}</p>
        <p v-if="matching" role="status">正在匹配书库里的书…</p>
      </div>
      <p v-if="error" class="fr-message" role="alert">{{ error }}</p>
      <div class="import-footer">
        <button type="button" class="fr-button" @click="emit('close')">取消</button>
        <button v-if="file && !matching" type="button" class="fr-button primary" @click="matchFile">核对匹配</button>
      </div>
    </template>

    <template v-else-if="step === 2">
      <div class="match-counts" aria-label="匹配结果">
        <div><b>{{ counts.matched }}</b><span>对上了</span></div>
        <div class="multiple"><b>{{ counts.multiple }}</b><span>有几本像，选一个</span></div>
        <div class="missing"><b>{{ counts.missing }}</b><span>没找到</span></div>
      </div>
      <div class="match-filters">
        <div class="fr-switch">
          <button type="button" :aria-pressed="showAll" @click="showAll = true">全部 {{ rows.length }}</button>
          <button type="button" :aria-pressed="!showAll" @click="showAll = false">要处理 {{ needsReview }}</button>
        </div>
        <p class="meta">来源：{{ file?.name }} · {{ rows.length }} 条</p>
      </div>
      <p v-if="!visibleRows.length" class="empty-results">所有条目都已匹配。</p>
      <ol v-else class="match-rows" aria-label="书目匹配结果">
        <li v-for="row in visibleRows" :key="row.position" :value="row.position" class="match-row">
          <span class="position" aria-hidden="true">{{ row.position }}</span>
          <b class="source">{{ row.source }}</b>
          <span class="match-tag" :class="row.status">{{ rowLabel(row) }}</span>
          <div class="destination">
            <div v-if="row.status === 'matched' && row.selected" class="selected-book">
              <CoverImage :src="bookThumbnail(row.selected.id)" />
              <span>{{ row.selected.label }}</span>
            </div>
            <select v-else-if="row.status === 'multiple'" :aria-label="`为 ${row.source} 选一本书`"
              :value="row.selected?.id ?? (row.skipped ? '-' : '')" @change="chooseCandidate(row, $event)">
              <option value="" disabled>选一个候选</option>
              <option v-for="choice in row.choices" :key="choice.id" :value="choice.id">{{ choice.label }}</option>
              <option value="-">都不是，跳过</option>
            </select>
            <form v-else class="manual-search" @submit.prevent="searchForBook(row)">
              <p v-if="row.selected" class="selected-book">
                <CoverImage :src="bookThumbnail(row.selected.id)" />
                <span>{{ row.selected.label }}</span>
              </p>
              <div class="search-controls">
                <input v-model="row.query" type="search" placeholder="手动搜一本，或跳过"
                  :aria-label="`为 ${row.source} 搜书`" @input="clearSearch(row.position)">
                <button type="submit" class="fr-button" :disabled="!row.query.trim()">搜索</button>
                <button type="button" class="fr-button" :aria-label="`跳过 ${row.source}`" @click="skipBook(row)">跳过</button>
              </div>
              <template v-if="manualSearch?.position === row.position">
                <p v-if="manualSearch.pending" role="status">正在搜书…</p>
                <p v-else-if="manualSearch.error" role="alert" class="fr-message">{{ manualSearch.error }}</p>
                <ul v-else-if="manualSearch.results.length" class="search-results" aria-label="搜书结果">
                  <li v-for="book in manualSearch.results" :key="book.id">
                    <button type="button" @click="chooseBook(row, book)">{{ bookLabel(book) }}</button>
                  </li>
                </ul>
                <p v-else role="status">没有搜到书，试试其他书名。</p>
              </template>
            </form>
          </div>
        </li>
      </ol>
      <div class="import-footer">
        <p class="meta">
          <template v-if="skippedCount">未选的 {{ skippedCount }} 条会跳过 · </template>
          <template v-if="repeatedCount">重复的 {{ repeatedCount }} 条只保留第一次 · </template>
          {{ bookIds.length ? '顺序按 .cbl 文件' : '请至少选中一本书' }}
        </p>
        <button type="button" class="fr-button" @click="showStep(1)">上一步</button>
        <button type="button" class="fr-button primary" :disabled="!bookIds.length" @click="showStep(3)">下一步：命名</button>
      </div>
    </template>

    <form v-else class="name-form" @submit.prevent="createList">
      <label for="comicrack-name">名字</label>
      <input id="comicrack-name" ref="nameInput" v-model="name" required :disabled="saving">
      <p v-if="name.trim() === duplicateName && duplicateName && !error" class="meta">已有同名阅读列表，可以在这里改名。</p>
      <label for="comicrack-summary">简介</label>
      <textarea id="comicrack-summary" v-model="summary" rows="4" :disabled="saving" />
      <p v-if="error" class="fr-message" role="alert">{{ error }}</p>
      <div class="import-footer">
        <p class="meta">共 {{ bookIds.length }} 本，顺序按 .cbl 文件</p>
        <button type="button" class="fr-button" :disabled="saving" @click="showStep(2)">上一步</button>
        <button type="submit" class="fr-button primary" :disabled="saving || !name.trim()">
          {{ saving ? '正在创建…' : '创建阅读列表' }}
        </button>
      </div>
    </form>
  </article>
</template>

<style scoped>
.import-crumb { display: flex; align-items: center; gap: 8px; font: 11px/1.6 var(--mono); color: var(--dim); }
.import-crumb button { padding: 0; font: inherit; }
.import-crumb button:hover { color: var(--hanko); }
.import-head { padding-top: 22px; }
.import-head h1 { font: 34px var(--serif); letter-spacing: .06em; }
.import-head h1:focus { outline: none; }
.lede { margin-top: 8px; max-width: 60ch; color: var(--dim); }
.steps { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); margin-top: 20px; border: 1px solid var(--line); padding: 0; list-style: none; }
.steps li { min-width: 0; padding: 10px 14px; color: var(--dim); font-size: 13px; }
.steps li + li { border-inline-start: 1px solid var(--line); }
.steps span { margin-inline-end: 8px; font: 11px var(--mono); }
.steps [aria-current] { color: var(--text); background: var(--raised); box-shadow: inset 0 -3px var(--hanko); }
.file-drop { display: grid; justify-items: center; gap: 10px; margin-top: 18px; border: 2px dashed var(--line); padding: 26px 14px; text-align: center; color: var(--dim); }
.file-drop.dragging { border-color: var(--hanko); background: var(--raised); }
.file-picker { position: relative; min-height: 44px; }
.file-picker:focus-within { outline: 2px solid var(--focus); outline-offset: 3px; }
.file-picker input { position: absolute; inset: 0; width: 100%; height: 100%; opacity: 0; cursor: pointer; }
.match-counts { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 12px; margin-top: 18px; }
.match-counts div { border: 2px solid var(--ink); padding: 10px 14px; }
.match-counts b { display: block; font: 26px var(--serif); }
.match-counts span { font: 11px/1.45 var(--mono); color: var(--dim); }
.match-counts .multiple { border-color: var(--gold); }
.match-counts .missing { border-color: var(--hanko); }
.match-counts .multiple b { color: var(--gold); }
.match-counts .missing b { color: var(--hanko); }
.match-filters { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 8px; margin-top: 16px; }
.match-filters .fr-switch { margin: 0; }
.match-filters button { padding: 6px 12px; font: 11px/1.6 var(--mono); }
.match-rows { padding: 0; list-style: none; }
.match-row { display: grid; grid-template-columns: 34px minmax(0, 1fr) minmax(0, 1.3fr) 90px; grid-template-areas: "position source destination tag"; align-items: start; gap: 14px; padding: 10px 4px; border-bottom: 1px solid var(--line); font-size: 13px; }
.position { grid-area: position; text-align: end; font: 12px/32px var(--mono); color: var(--dim); }
.source { grid-area: source; padding-top: 5px; }
.destination { grid-area: destination; min-width: 0; }
.selected-book { display: flex; align-items: center; gap: 10px; min-width: 0; }
.selected-book .picture { flex: 0 0 30px; border: 1px solid var(--line); }
.match-tag { grid-area: tag; justify-self: end; margin-top: 5px; padding: 1px 6px; border: 1px solid currentColor; text-align: center; color: var(--ok); font: 10px/1.5 var(--mono); }
.match-tag.multiple { color: var(--gold); }
.match-tag.missing { color: var(--hanko); }
.destination :is(input, select), .name-form :is(input, textarea) { width: 100%; min-width: 0; min-height: 34px; border: 1px solid var(--line); background: var(--raised); color: var(--text); padding: 6px 8px; font: inherit; }
.manual-search, .search-results { display: grid; gap: 6px; }
.search-controls { display: grid; grid-template-columns: minmax(0, 1fr) auto auto; gap: 5px; }
.search-controls button { min-width: 44px; min-height: 34px; padding: 4px 7px; }
.search-results { padding: 0; list-style: none; }
.search-results button { width: 100%; min-height: 36px; padding: 6px 8px; border: 1px solid var(--line); background: var(--raised); text-align: start; overflow-wrap: anywhere; }
.search-results button:hover { border-color: var(--hanko); }
.empty-results { margin: 16px 0; color: var(--dim); }
.import-footer { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 10px; margin-top: 20px; }
.import-footer .meta { margin-inline-end: auto; }
.import-footer button { min-height: 40px; padding-inline: 14px; }
.name-form { display: grid; gap: 6px; max-width: 640px; margin-top: 18px; }
.name-form label { color: var(--dim); font: 12px/1.6 var(--mono); }
.name-form label:not(:first-child) { margin-top: 8px; }
.name-form :is(input, textarea) { min-height: 38px; padding: 8px 10px; }
.name-form textarea { min-height: 90px; resize: vertical; }

@media (max-width: 640px) {
  .import-head h1 { font-size: 28px; }
  .steps li { padding: 8px; font-size: 12px; }
  .steps span { margin-inline-end: 4px; }
  .match-counts { gap: 8px; }
  .match-counts div { padding: 8px; }
  .match-counts b { font-size: 20px; }
  .match-row { grid-template-columns: minmax(0, 1fr) auto; grid-template-areas: "source tag" "destination destination"; gap: 6px 10px; }
  .position { display: none; }
}
</style>
