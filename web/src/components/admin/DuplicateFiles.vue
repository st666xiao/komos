<script setup lang="ts">
import { computed, inject, onUnmounted, ref, watch } from 'vue'
import { deleteBookFile } from '../../api/adminCheckup'
import {
  listDuplicateFiles,
  type DuplicateFileCopy,
  type DuplicateFileGroup,
  type DuplicateFileStatus,
} from '../../api/adminCopiesPosters'
import { bookThumbnail } from '../../api/books'
import { ApiError, describeApiError } from '../../api/client'
import type { CatalogPage } from '../../api/pagination'
import { t } from '../../i18n'
import CoverImage from '../catalog/CoverImage.vue'
import { formatDate } from '../me/details'
import { formatCheckBytes } from './checkFormat'
import { adminContext, writesUnavailable } from './context'

const { checkup, revision, settings, libraries } = inject(adminContext)!
const status = ref<DuplicateFileStatus>('confirmed')
const page = ref(0)
const retry = ref(0)
const result = ref<CatalogPage<DuplicateFileGroup>>()
const loading = ref(true)
const loadError = ref('')
const deleting = ref(false)
const actionError = ref('')
const message = ref('')
const lifetime = new AbortController()
onUnmounted(() => lifetime.abort())

const tabs = computed(() => ([
  { value: 'confirmed', label: '已确认', count: checkup.value?.duplicateFiles.confirmedGroups },
  { value: 'pending', label: '待确认', count: checkup.value?.duplicateFiles.pendingGroups },
] as const))
const hashProgress = computed(() => checkup.value?.fullHashProgress)
const hashPercent = computed(() => {
  const progress = hashProgress.value
  return progress?.total ? Math.floor(progress.hashed / progress.total * 100) : 100
})

watch([status, page, revision, retry], async ([kind, index], old, cleanup) => {
  const request = new AbortController()
  cleanup(() => request.abort())
  if (kind !== old[0] || index !== old[1]) result.value = undefined
  loading.value = true
  loadError.value = ''
  try {
    const response = await listDuplicateFiles(kind, index, request.signal)
    if (request.signal.aborted) return
    if (index > 0 && index >= response.totalPages) {
      page.value = Math.max(0, response.totalPages - 1)
    } else {
      result.value = response
    }
  } catch (cause) {
    if (!request.signal.aborted) loadError.value = describeApiError(cause)
  } finally {
    if (!request.signal.aborted) loading.value = false
  }
}, { immediate: true })

function selectStatus(value: DuplicateFileStatus) {
  status.value = value
  page.value = 0
  message.value = actionError.value = ''
}

function progressLabel(copy: DuplicateFileCopy) {
  if (copy.readProgress?.completed) return '读完'
  if (copy.readProgress) return `读到 P${copy.readProgress.page}`
  return copy.anyUserReadProgress ? '有人读过' : '未读'
}

function deleteReason(group: DuplicateFileGroup, copy: DuplicateFileCopy) {
  if (group.status === 'pending') return '全量哈希确认后才能删除。'
  if (copy.recommendedKeep || copy.bookId === group.recommendedKeepBookId) return '建议保留的副本。'
  if (group.copies.some(other => other.bookId !== copy.bookId && other.path === copy.path)) return '有其他记录指向同一文件路径。'
  const library = libraries.value?.find(item => item.id === copy.libraryId)
  return writesUnavailable(settings.value?.allowFileWrites, Boolean(library?.allowFileWrites && copy.libraryAllowFileWrites))
    || (library?.unavailable ? '书库失联。' : '')
}

async function removeCopy(group: DuplicateFileGroup, copy: DuplicateFileCopy) {
  if (loading.value || deleting.value || deleteReason(group, copy)) return
  deleting.value = true
  message.value = actionError.value = ''
  try {
    const { signal } = lifetime
    const current = await listDuplicateFiles('confirmed', page.value, signal)
    if (signal.aborted) return
    const latest = current.content.find(candidate => candidate.groupKey === group.groupKey)
    const target = latest?.copies.find(candidate => candidate.bookId === copy.bookId)
    const keep = latest?.copies.find(candidate => candidate.bookId === latest.recommendedKeepBookId)
    if (!latest || !target || !keep || target.path !== copy.path || deleteReason(latest, target)) {
      actionError.value = '副本状态已变化，请核对列表后再操作。'
      revision.value++
      return
    }
    if (!window.confirm(`永久删除这份文件？\n\n${target.path}\n\n也可能清理搭配的封面文件和空文件夹。所有人的阅读进度、收藏和阅读列表位置会转到保留的这份：\n\n${keep.path}`)) return
    await deleteBookFile(target.bookId, keep.bookId)
    revision.value++
    message.value = '已提交删除，正在刷新列表。'
  } catch (cause) {
    if (!lifetime.signal.aborted) {
      if (cause instanceof ApiError && cause.status === 409) {
        actionError.value = '副本状态已变化，请核对列表后再操作。'
        revision.value++
      } else {
        actionError.value = cause instanceof Error && !(cause instanceof ApiError) ? cause.message : describeApiError(cause)
      }
    }
  } finally {
    deleting.value = false
  }
}
</script>

<template>
  <header class="admin-heading">
    <div>
      <h1>重复文件</h1>
      <p>全量哈希一致的整本书文件。指纹相同且还在计算全量哈希的文件列为「待确认」。</p>
    </div>
  </header>
  <div class="admin-check-filters" aria-label="重复文件状态" role="group">
    <button v-for="tab in tabs" :key="tab.value" type="button" class="admin-check-chip"
      :aria-pressed="status === tab.value" :disabled="deleting" @click="selectStatus(tab.value)">
      {{ tab.label }} <b v-if="tab.count !== undefined">{{ tab.count }}</b>
    </button>
    <span v-if="hashProgress" class="admin-meta hash-progress">
      后台哈希 {{ hashPercent }}% · 还剩 {{ hashProgress.remaining.toLocaleString() }} 本
    </span>
  </div>
  <p v-if="actionError" role="alert" class="admin-error">{{ actionError }}</p>
  <p v-if="message" role="status" class="admin-message">{{ message }}</p>
  <p v-if="loadError" role="alert" class="admin-error">
    {{ loadError }} <button class="admin-link" type="button" @click="retry++">{{ t('readerRetry') }}</button>
  </p>
  <p v-else-if="!result" class="admin-meta state" role="status">{{ t('opening') }}</p>
  <p v-else-if="!result.content.length" class="admin-meta state">暂无{{ status === 'confirmed' ? '已确认' : '待确认' }}的重复文件。</p>
  <div v-else class="copy-groups" :aria-busy="loading">
    <article v-for="group in result.content" :key="group.groupKey" class="copy-group" :data-group-key="group.groupKey">
      <header>
        <h2>{{ group.title }}</h2>
        <span class="admin-meta">
          {{ group.copyCount }} 份 · 每份 {{ formatCheckBytes(group.fileSize) }}<template v-if="group.status === 'confirmed'"> · 多占 {{ formatCheckBytes(group.extraBytes) }}</template>
        </span>
      </header>
      <div v-for="copy in group.copies" :key="copy.bookId" class="copy-row" :data-book-id="copy.bookId">
        <CoverImage class="copy-cover" :src="copy.pagesCount ? bookThumbnail(copy.bookId) : undefined" :width="40" :height="60" />
        <div class="copy-file">
          <span class="copy-path">{{ copy.path }}</span>
          <span v-if="copy.recommendedKeep" class="admin-badge ok keep">建议保留</span>
        </div>
        <span class="admin-meta copy-extra">{{ progressLabel(copy) }}</span>
        <span class="admin-meta copy-extra">加入 {{ formatDate(copy.createdAt) }}</span>
        <div class="copy-actions">
          <RouterLink class="admin-btn small" :to="{ name: 'book', params: { id: copy.bookId } }">打开</RouterLink>
          <button type="button" class="admin-btn small danger" :disabled="loading || deleting || !!deleteReason(group, copy)"
            :title="deleteReason(group, copy) || undefined" @click="removeCopy(group, copy)">删掉这份</button>
        </div>
        <p v-if="deleteReason(group, copy) && !copy.recommendedKeep && group.status === 'confirmed'"
          class="admin-meta copy-gate">{{ deleteReason(group, copy) }}</p>
      </div>
    </article>
    <div v-if="result.totalPages > 1" class="admin-actions" aria-label="重复文件分页">
      <button class="admin-btn small" type="button" :disabled="loading || deleting || page === 0" @click="page--">{{ t('adminPrev') }}</button>
      <span class="admin-meta">{{ page + 1 }} / {{ result.totalPages }}</span>
      <button class="admin-btn small" type="button" :disabled="loading || deleting || page + 1 >= result.totalPages" @click="page++">{{ t('adminNext') }}</button>
    </div>
  </div>
  <p v-if="result?.content.length" class="admin-meta state">
    保留建议优先考虑阅读进度、加入时间和路径长度。待确认的副本须等后台哈希完成后才能删除。
  </p>
</template>

<style scoped>
.hash-progress { margin-inline-start: auto; }
.state { margin-block: 14px; }
.copy-group { border: 1px solid var(--line); margin-top: 14px; }
.copy-group header { display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between; gap: 3px 12px; padding: 10px 14px; border-bottom: 1px solid var(--line); background: var(--raised); }
.copy-group h2 { font: 14px var(--serif); overflow-wrap: anywhere; }
.copy-row { display: grid; grid-template-columns: 40px minmax(0, 1fr) 90px 100px auto; gap: 6px 14px; align-items: center; padding: calc(10px + (var(--row-y) - 16px) / 2) 14px; border-bottom: 1px solid var(--line); }
.copy-row:last-child { border-bottom: 0; }
.copy-cover { border: 1px solid var(--line); }
.copy-file { line-height: 1.45; min-width: 0; }
.copy-path { font: 12px var(--mono); color: var(--dim); overflow-wrap: anywhere; }
.keep { margin-inline-start: 6px; white-space: nowrap; }
.copy-actions { display: flex; flex-wrap: wrap; gap: 6px; }
.copy-gate { grid-column: 2/-1; margin: 0; }
@media (max-width: 1000px) {
  .copy-row { grid-template-columns: 40px minmax(0, 1fr) auto; }
  .copy-extra { display: none; }
}
@media (max-width: 640px) {
  .copy-row { grid-template-columns: 36px minmax(0, 1fr); gap: 8px 10px; }
  .copy-actions, .copy-gate { grid-column: 1/-1; }
}
</style>
