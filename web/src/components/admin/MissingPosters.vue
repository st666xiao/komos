<script setup lang="ts">
import { computed, inject, onUnmounted, ref, shallowRef, watch } from 'vue'
import {
  listMissingPosters,
  regenerateMissingPosters,
  type MissingPoster,
  type MissingPosterKind,
  type MissingPosterReason,
} from '../../api/adminCopiesPosters'
import { bookThumbnail, getBook, type Book } from '../../api/books'
import { describeApiError } from '../../api/client'
import type { CatalogPage } from '../../api/pagination'
import { getSeries, seriesThumbnail, type Series } from '../../api/series'
import { t } from '../../i18n'
import CoverImage from '../catalog/CoverImage.vue'
import EditMetadataDrawer from '../find-read/EditMetadataDrawer.vue'
import { adminContext } from './context'

const { checkup, revision } = inject(adminContext)!
const kind = ref<MissingPosterKind>('book')
const reason = ref<MissingPosterReason | 'all'>('all')
const page = ref(0)
const retry = ref(0)
const result = ref<CatalogPage<MissingPoster>>()
const loading = ref(true)
const loadError = ref('')
const actionError = ref('')
const message = ref('')
const regenerating = ref(false)
const openingEditor = ref(false)
const editor = shallowRef<{ entity: 'books'; book: Book } | { entity: 'series'; series: Series; firstBook?: Book }>()
const lifetime = new AbortController()
onUnmounted(() => lifetime.abort())

const kinds = { book: '单本', series: '系列' } as const
const reasons = { all: '全部', none: '没有缩略图', failed: '生成失败', blank: '空白页当封面' } as const
const kindCounts = computed(() => ({ book: checkup.value?.missingPosters.books, series: checkup.value?.missingPosters.series }))
const reasonCounts = computed(() => kindCounts.value[kind.value])

watch([kind, reason, page, revision, retry], async ([entity, filter, index], old, cleanup) => {
  const request = new AbortController()
  cleanup(() => request.abort())
  if (entity !== old[0] || filter !== old[1] || index !== old[2]) result.value = undefined
  loading.value = true
  loadError.value = ''
  try {
    const response = await listMissingPosters(entity, filter, index, request.signal)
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

function selectKind(value: MissingPosterKind) {
  kind.value = value
  page.value = 0
}

function selectReason(value: MissingPosterReason | 'all') {
  reason.value = value
  page.value = 0
}

function previewSource(poster: MissingPoster) {
  if (poster.reason !== 'blank') return undefined
  return poster.kind === 'book' ? bookThumbnail(poster.id) : seriesThumbnail(poster.id)
}

async function openEditor(poster: MissingPoster) {
  if (openingEditor.value) return
  openingEditor.value = true
  actionError.value = message.value = ''
  const { signal } = lifetime
  try {
    if (poster.kind === 'book') {
      const book = await getBook(poster.id, signal)
      if (!signal.aborted) editor.value = { entity: 'books', book }
    } else {
      const [series, firstBook] = await Promise.all([
        getSeries(poster.id, signal),
        poster.coverBookId ? getBook(poster.coverBookId, signal) : undefined,
      ])
      if (!signal.aborted) editor.value = { entity: 'series', series, firstBook }
    }
  } catch (cause) {
    if (!signal.aborted) actionError.value = describeApiError(cause)
  } finally {
    openingEditor.value = false
  }
}

function onSaved({ metadataChanged, coverChanged }: { metadataChanged: boolean; coverChanged: boolean }) {
  if (!metadataChanged && !coverChanged) return
  message.value = t('saved')
  revision.value++
}

async function regenerate(poster?: MissingPoster) {
  const bookId = poster?.coverBookId
  if (regenerating.value || (poster && !bookId)) return
  regenerating.value = true
  actionError.value = message.value = ''
  try {
    const { enqueuedCount } = await regenerateMissingPosters(bookId ?? undefined)
    revision.value++
    message.value = enqueuedCount ? `已将 ${enqueuedCount} 本书加入缩略图重建队列。` : '暂无生成失败或空白的单本缩略图需要重建。'
  } catch (cause) {
    if (!lifetime.signal.aborted) actionError.value = describeApiError(cause)
  } finally {
    regenerating.value = false
  }
}
</script>

<template>
  <div class="posters-pane">
    <header class="admin-heading">
      <div><h1>缺封面</h1><p>没有缩略图、生成失败或封面近乎纯色的书和系列。</p></div>
      <button type="button" class="admin-btn" :disabled="regenerating" aria-describedby="poster-regenerate-scope"
        @click="regenerate()">全部重新生成</button>
    </header>
    <div class="admin-check-filters poster-filters">
      <div role="group" aria-label="封面类型" class="poster-filter-group">
        <button v-for="(label, item) in kinds" :key="item" type="button" class="admin-check-chip"
          :aria-pressed="kind === item" :disabled="openingEditor" @click="selectKind(item)">
          {{ label }} <b v-if="kindCounts[item]">{{ kindCounts[item]?.total }}</b>
        </button>
      </div>
      <div role="group" aria-label="缺封面原因" class="poster-filter-group">
        <button v-for="(label, item) in reasons" :key="item" type="button" class="admin-check-chip"
          :aria-pressed="reason === item" :disabled="openingEditor" @click="selectReason(item)">
          {{ label }} <b v-if="reasonCounts">{{ reasonCounts[item === 'all' ? 'total' : item] }}</b>
        </button>
      </div>
    </div>
    <p v-if="actionError" role="alert" class="admin-error">{{ actionError }}</p>
    <p v-if="message" role="status" class="admin-message">{{ message }}</p>
    <p v-if="loadError" role="alert" class="admin-error">
      {{ loadError }} <button class="admin-link" type="button" @click="retry++">{{ t('readerRetry') }}</button>
    </p>
    <p v-else-if="!result" class="admin-meta poster-note" role="status">{{ t('opening') }}</p>
    <p v-else-if="!result.content.length" class="admin-meta poster-note">没有符合条件的缺封面项目。</p>
    <div v-else class="poster-grid" :aria-busy="loading">
      <article v-for="poster in result.content" :key="poster.id" class="poster-card" :data-poster-id="poster.id">
        <CoverImage class="poster-cover" :src="previewSource(poster)" />
        <h2>{{ poster.title }}</h2>
        <p class="admin-meta poster-reason" :title="poster.error ?? undefined">{{ reasons[poster.reason] }}</p>
        <div class="poster-actions">
          <button type="button" class="admin-btn small" :disabled="openingEditor || loading"
            @click="openEditor(poster)">换封面</button>
          <button type="button" class="admin-btn small" :disabled="!poster.coverBookId || regenerating || loading"
            :title="poster.coverBookId ? undefined : '系列中没有可用于生成缩略图的书。'" @click="regenerate(poster)">重新生成</button>
        </div>
      </article>
    </div>
    <div v-if="result && result.totalPages > 1" class="admin-actions" aria-label="缺封面分页">
      <button class="admin-btn small" type="button" :disabled="loading || openingEditor || page === 0" @click="page--">{{ t('adminPrev') }}</button>
      <span class="admin-meta">{{ page + 1 }} / {{ result.totalPages }}</span>
      <button class="admin-btn small" type="button" :disabled="loading || openingEditor || page + 1 >= result.totalPages" @click="page++">{{ t('adminNext') }}</button>
    </div>
    <p id="poster-regenerate-scope" class="admin-meta poster-note">
      批量重建处理所有书库中生成失败或空白的单本缩略图。系列的「重新生成」重建其来源书的缩略图，自定义系列封面可用「换封面」更换。
    </p>
    <EditMetadataDrawer v-if="editor" v-bind="editor" open initial-tab="poster" @saved="onSaved" @close="editor = undefined" />
  </div>
</template>

<style scoped>
.admin-heading { flex-wrap: wrap; }
.poster-filters { column-gap: 16px; }
.poster-filter-group { display: flex; flex-wrap: wrap; gap: 8px; }
.poster-grid { display: grid; grid-template-columns: repeat(6, minmax(0, 1fr)); gap: var(--gap); margin-top: 14px; }
.poster-card { min-width: 0; }
.poster-cover { width: 100%; border: 1px solid var(--line); }
.poster-card h2 { margin-top: 6px; font: 12px/1.4 var(--sans); overflow-wrap: anywhere; }
.poster-reason { color: var(--error-text); margin: 2px 0 0; }
.poster-actions { display: grid; gap: 4px; margin-top: 6px; }
.poster-actions .admin-btn { width: 100%; min-width: 0; white-space: normal; }
.poster-note { margin-block: 14px; }
@media (max-width: 1000px) {
  .poster-grid { grid-template-columns: repeat(4, minmax(0, 1fr)); }
}
@media (max-width: 640px) {
  .poster-grid { grid-template-columns: repeat(3, minmax(0, 1fr)); gap: calc(12px + var(--gap) - 16px); }
}
</style>
