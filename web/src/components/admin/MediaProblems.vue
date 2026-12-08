<script setup lang="ts">
import { computed, inject, ref, shallowRef, watch } from 'vue'
import { BookFileScopeError, deleteBookFile, mediaProblems, type MediaProblem, type ProblemFilter } from '../../api/adminCheckup'
import { catalogAction } from '../../api/catalogManagement'
import { describeApiError } from '../../api/client'
import type { CatalogPage } from '../../api/pagination'
import { formatDate } from '../me/details'
import { adminContext, writesUnavailable } from './context'

const { libraries, settings, revision } = inject(adminContext)!
const filters = [
  { key: 'all', label: '全部' },
  { key: 'error', label: '分析失败' },
  { key: 'unsupported', label: '不支持' },
  { key: 'outdated', label: '过时' },
] as const
const statusLabels = { ERROR: '分析失败', UNSUPPORTED: '不支持', OUTDATED: '过时' }
const statusStyles = { ERROR: 'bad', UNSUPPORTED: 'warn', OUTDATED: '' }
const filter = ref<ProblemFilter>('all')
const library = ref('')
const page = ref(0)
const result = shallowRef<CatalogPage<MediaProblem>>()
const counts = shallowRef<Record<ProblemFilter, number>>()
const selected = ref<Record<string, MediaProblem>>({})
const selection = computed(() => Object.values(selected.value))
const writeHint = computed(() => writesUnavailable(settings.value?.allowFileWrites, selection.value.every(
  row => (libraries.value?.find(item => item.id === row.libraryId)?.allowFileWrites ?? row.libraryAllowFileWrites),
)))
const loading = ref(true)
const busy = ref(false)
const loadError = ref('')
const actionError = ref('')
const message = ref('')
const update = ref(0)
let firstPage: Promise<CatalogPage<MediaProblem>>

function changeFilter(next: ProblemFilter) {
  if (filter.value === next) return
  filter.value = next
  page.value = 0
  selected.value = {}
}

watch(library, () => {
  page.value = 0
  selected.value = {}
  counts.value = undefined
})

watch([library, revision, update], async ([libraryId], _, cleanup) => {
  const controller = new AbortController()
  cleanup(() => controller.abort())
  firstPage = mediaProblems('all', libraryId, 0, controller.signal)
  try {
    const [allRows, errors, unsupported] = await Promise.all([
      firstPage,
      mediaProblems('error', libraryId, 0, controller.signal, 1),
      mediaProblems('unsupported', libraryId, 0, controller.signal, 1),
    ])
    if (controller.signal.aborted) return
    counts.value = {
      all: allRows.totalElements,
      error: errors.totalElements,
      unsupported: unsupported.totalElements,
      outdated: Math.max(0, allRows.totalElements - errors.totalElements - unsupported.totalElements),
    }
  } catch {
    if (!controller.signal.aborted) counts.value = undefined
  }
}, { immediate: true })

watch([filter, library, page, revision, update], async ([status, libraryId, number], _, cleanup) => {
  const controller = new AbortController()
  cleanup(() => controller.abort())
  loading.value = true
  loadError.value = ''
  try {
    const rows = await (status === 'all' && number === 0
      ? firstPage
      : mediaProblems(status, libraryId, number, controller.signal))
    if (controller.signal.aborted) return
    if (number >= rows.totalPages && number > 0) {
      page.value = Math.max(0, rows.totalPages - 1)
      return
    }
    result.value = rows
    for (const row of rows.content) {
      if (selected.value[row.bookId]) selected.value[row.bookId] = row
    }
  } catch (cause) {
    if (!controller.signal.aborted) {
      result.value = undefined
      loadError.value = describeApiError(cause)
    }
  } finally {
    if (!controller.signal.aborted) loading.value = false
  }
}, { immediate: true })

function select(row: MediaProblem, checked: boolean) {
  if (checked) selected.value[row.bookId] = row
  else delete selected.value[row.bookId]
}

function startAction() {
  busy.value = true
  message.value = ''
  actionError.value = ''
}

async function apply(rows: MediaProblem[], action: 'analyze' | 'delete') {
  let completed = 0
  const failures: string[] = []
  for (const row of rows) {
    try {
      if (action === 'delete') await deleteBookFile(row.bookId)
      else {
        if (row.staleOnDisk) throw new BookFileScopeError('文件已改动，请先扫描书库。')
        await catalogAction('books', row.bookId, 'analyze')
      }
      completed++
      delete selected.value[row.bookId]
    } catch (cause) {
      failures.push(row.title + ' · ' + (cause instanceof BookFileScopeError ? cause.message : describeApiError(cause)))
    }
  }
  if (completed) message.value = action === 'delete' ? `已删除 ${completed} 本` : `已提交重新分析 ${completed} 本`
  if (failures.length) actionError.value = failures.join('\n')
  revision.value++
}

async function analyze(rows: MediaProblem[]) {
  startAction()
  try { await apply(rows, 'analyze') }
  finally { busy.value = false }
}

async function analyzeAll() {
  if (!window.confirm('重新分析当前书库范围内的全部文件问题？')) return
  startAction()
  try {
    const libraryId = library.value
    const rows = new Map<string, MediaProblem>()
    for (let number = 0; ; number++) {
      const data = await mediaProblems('all', libraryId, number, undefined, 100)
      for (const row of data.content) rows.set(row.bookId, row)
      if (number + 1 >= data.totalPages) break
    }
    await apply([...rows.values()], 'analyze')
  } catch (cause) {
    actionError.value = describeApiError(cause)
  } finally { busy.value = false }
}

async function removeSelected() {
  const rows = selection.value
  if (!rows.length || writeHint.value || busy.value) return
  if (!window.confirm('永久删除以下文件及其旁挂封面？\n\n' + rows.map(row => row.path).join('\n'))) return
  startAction()
  try { await apply(rows, 'delete') }
  finally { busy.value = false }
}

async function copyPaths() {
  try {
    const paths = selection.value.map(row => row.path).join('\n')
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(paths)
    } else {
      const button = document.activeElement as HTMLElement | null
      const field = document.createElement('textarea')
      field.value = paths
      field.style.cssText = 'position:fixed;left:-9999px'
      field.readOnly = true
      document.body.append(field)
      try {
        field.select()
        if (!document.execCommand('copy')) throw new Error('Copy unavailable')
      } finally {
        field.remove()
        button?.focus()
      }
    }
    actionError.value = ''
    message.value = '已复制所选文件的路径'
  } catch { actionError.value = '浏览器未能复制路径。' }
}
</script>

<template>
  <header class="admin-heading">
    <div><h1>文件问题</h1><p>扫描或分析时出错的书。分析失败可以重试，文件已改动时请先扫描书库。</p></div>
    <button class="admin-btn" :disabled="busy || loading || !counts?.all" @click="analyzeAll">全部重新分析</button>
  </header>
  <div class="admin-check-filters">
    <button v-for="item in filters" :key="item.key" type="button" class="admin-check-chip"
      :aria-pressed="filter === item.key" :disabled="busy" @click="changeFilter(item.key)">
      {{ item.label }} <b>{{ counts?.[item.key] ?? '—' }}</b>
    </button>
    <select v-model="library" class="problem-library" aria-label="书库筛选" :disabled="busy">
      <option value="">全部书库</option>
      <option v-for="item in libraries" :key="item.id" :value="item.id">{{ item.name }}</option>
    </select>
  </div>
  <div v-if="selection.length" class="problem-bulk">
    <b>已选 {{ selection.length }} 本</b>
    <div class="problem-actions">
      <button class="admin-btn small" :disabled="busy" @click="analyze(selection)">重新分析</button>
      <button class="admin-btn small" :disabled="busy" @click="copyPaths">复制路径</button>
      <button class="admin-btn small danger" :disabled="busy || Boolean(writeHint)"
        :title="writeHint || undefined" @click="removeSelected">删除文件</button>
    </div>
    <small v-if="writeHint" class="admin-meta">{{ writeHint }}</small>
  </div>
  <p v-if="message" class="admin-message" role="status">{{ message }}</p>
  <p v-if="actionError" class="admin-error problem-errors" role="alert">{{ actionError }}</p>
  <p v-if="loadError" class="admin-error" role="alert">{{ loadError }}
    <button class="admin-link" @click="update++">重试</button></p>
  <p v-else-if="loading" class="admin-meta problem-state" role="status">正在读取文件问题…</p>
  <p v-else-if="!result?.content.length" class="admin-meta problem-state">没有符合条件的文件问题。</p>
  <table v-else class="admin-table problem-table">
    <thead><tr>
      <th scope="col" class="problem-select" aria-label="选择"></th>
      <th scope="col" class="problem-book">书</th><th scope="col" class="problem-wide">书库</th>
      <th scope="col">状态</th><th scope="col" class="problem-wide">时间</th><th scope="col">操作</th>
    </tr></thead>
    <tbody>
      <tr v-for="row in result.content" :key="row.bookId" :class="{ 'problem-selected': selected[row.bookId] }">
        <td><input type="checkbox" :aria-label="'选择 ' + row.title" :checked="Boolean(selected[row.bookId])"
          :disabled="busy" @change="select(row, ($event.target as HTMLInputElement).checked)"></td>
        <td class="problem-book">
          <RouterLink :to="{ name: 'book', params: { id: row.bookId } }" :title="row.title">{{ row.title }}</RouterLink>
          <span v-if="row.comment" class="problem-reason" :title="row.comment">{{ row.comment }}</span>
          <span v-else-if="row.staleOnDisk" class="problem-reason">文件大小或修改时间已变更</span>
        </td>
        <td class="admin-meta problem-wide">{{ row.libraryName }}</td>
        <td><span class="admin-badge" :class="statusStyles[row.mediaStatus]">{{ statusLabels[row.mediaStatus] }}</span></td>
        <td class="admin-meta problem-wide">{{ formatDate(row.updatedAt, true) }}</td>
        <td><button class="admin-btn small" :disabled="busy" @click="analyze([row])">重新分析</button></td>
      </tr>
    </tbody>
  </table>
  <div v-if="!loading && result && result.totalPages > 1" class="admin-actions">
    <button class="admin-btn small" :disabled="busy || page === 0" @click="page--">上一页</button>
    <span class="admin-meta">{{ page + 1 }} / {{ result.totalPages }}</span>
    <button class="admin-btn small" :disabled="busy || page + 1 >= result.totalPages" @click="page++">下一页</button>
  </div>
</template>

<style scoped>
.problem-library { margin-inline-start: auto; max-width: min(100%, 230px); }
.problem-state { margin-top: 16px; }
.problem-table { margin-top: 6px; }
.problem-table .problem-select { width: 34px; }
.problem-table .problem-book { width: 100%; max-width: 0; }
.problem-book a, .problem-reason { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.problem-book a { font-weight: 600; }
.problem-book a:hover { text-decoration: underline; }
.problem-reason { color: var(--error-text); font: 11px/1.45 var(--mono); }
.problem-table .admin-badge { white-space: nowrap; }
.problem-selected { background: var(--raised); }
.problem-bulk { margin-top: 12px; padding: 10px 12px; background: var(--raised); border-inline-start: 3px solid var(--hanko); }
.problem-bulk, .problem-actions { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
.problem-actions { margin-inline-start: auto; }
.problem-bulk small { flex-basis: 100%; }
.problem-errors { white-space: pre-line; }
@media (max-width: 1000px) { .problem-wide { display: none; } }
@media (max-width: 640px) {
  .problem-library, .problem-actions { margin-inline-start: 0; }
  .problem-table .problem-select { width: 25px; }
  .problem-table td:last-child { padding-inline-end: 0; }
}
</style>
