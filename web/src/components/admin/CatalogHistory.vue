<script setup lang="ts">
import { computed, inject, ref, shallowRef, watch } from 'vue'
import { historyEvents, type HistoryEvent } from '../../api/admin'
import { getBook } from '../../api/books'
import { ApiError, describeApiError } from '../../api/client'
import { getSeries } from '../../api/series'
import { t } from '../../i18n'
import { formatDate } from '../me/details'
import { adminContext } from './context'

const types = {
  all: '全部', added: '新增', deleted: '删除', moved: '搬家 / 改名',
  converted: '转 CBZ', page: '删重复页', cover: '改封面', other: '其他',
} as const

type EventType = Exclude<keyof typeof types, 'all'>
const filters = ['all', 'added', 'deleted', 'moved', 'converted', 'page', 'cover'] as const
const eventTypes = new Map<string, EventType>([
  ['BookAdded', 'added'], ['BookImported', 'added'],
  ['BookDeleted', 'deleted'], ['BookFileDeleted', 'deleted'], ['SeriesFolderDeleted', 'deleted'],
  ['BookMoved', 'moved'], ['BookConverted', 'converted'], ['DuplicatePageDeleted', 'page'],
  ['BookThumbnailChanged', 'cover'], ['SeriesThumbnailChanged', 'cover'],
])

interface HistoryRow {
  event: HistoryEvent
  type: EventType
  title: string
  detail: string
  route?: { name: 'book' | 'series'; params: { id: string } }
  deleted: boolean
}

interface HistoryTarget { title: string; name: string; deleted: boolean }

const { revision } = inject(adminContext)!
const filter = ref<typeof filters[number]>('all')
const search = ref('')
const rows = shallowRef<HistoryRow[]>([])
const loading = ref(true)
const more = ref(true)
const error = ref('')
const loadButton = ref<HTMLButtonElement>()
const time = new Intl.DateTimeFormat('zh-CN', { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
const groups = computed(() => {
  const days = new Map<string, { day: string; entries: { time: string; row: HistoryRow }[] }>()
  const today = new Date()
  const yesterday = new Date(today)
  yesterday.setDate(today.getDate() - 1)
  for (const row of rows.value) {
    const date = new Date(row.event.timestamp)
    const valid = !Number.isNaN(date.getTime())
    const key = valid ? date.toDateString() : ''
    const day = !valid ? '日期未知' : key === today.toDateString() ? '今天'
      : key === yesterday.toDateString() ? '昨天' : formatDate(row.event.timestamp)
    let group = days.get(key)
    if (!group) {
      group = { day, entries: [] }
      days.set(key, group)
    }
    group.entries.push({ time: valid ? time.format(date) : '—', row })
  }
  return [...days.values()]
})

const targetCache = new Map<string, HistoryTarget | null>()
let loadMore = () => {}
let lastRevision: number | undefined

async function resolveTarget(name: 'book' | 'series', id: string, signal: AbortSignal) {
  const key = name + ':' + id
  if (targetCache.has(key)) return targetCache.get(key) ?? null
  let target: HistoryTarget | null
  try {
    const item = await (name === 'book' ? getBook(id, signal) : getSeries(id, signal))
    target = { title: item.metadata.title, name: item.name, deleted: item.deleted }
  } catch (cause) {
    if (!(cause instanceof ApiError) || ![403, 404].includes(cause.status)) throw cause
    target = null
  }
  if (!signal.aborted) targetCache.set(key, target)
  return target
}

async function matchHistory(event: HistoryEvent, type: EventType, query: string, signal: AbortSignal): Promise<HistoryRow | undefined> {
  const props = event.properties
  const path = props.name || props.path || ''
  const previousPath = props['previous name'] || (event.type === 'BookImported' ? props.source : '') || ''
  const fileName = path.split(/[\\/]/).filter(Boolean).at(-1) || ''
  const historicalTitle = props.title || fileName
  const currentRecord = event.bookId ? { name: 'book' as const, id: event.bookId }
    : event.seriesId ? { name: 'series' as const, id: event.seriesId } : undefined
  const target = currentRecord && type !== 'deleted'
    ? await resolveTarget(currentRecord.name, currentRecord.id, signal) : null
  if (query && ![historicalTitle, path, previousPath, target?.title, target?.name].some(value => value?.toLowerCase().includes(query))) return

  const deletion = type === 'deleted' || (Boolean(currentRecord) && (!target || target.deleted))
  const route = !deletion && currentRecord ? { name: currentRecord.name, params: { id: currentRecord.id } } : undefined
  const paths = previousPath && previousPath !== path ? [previousPath, path].filter(Boolean).join(' → ') : path
  const page = type === 'page' && props['page number'] ? [
    `第 ${props['page number']} 页`, props['page file name'],
  ].filter(Boolean).join(' · ') : undefined
  return {
    event, type, route, deleted: deletion,
    title: historicalTitle || target?.title || currentRecord?.id || '—',
    detail: [paths, page].filter(Boolean).join(' · '),
  }
}

watch([filter, search, revision], ([selected, rawSearch, catalogRevision], previous, cleanup) => {
  const request = new AbortController()
  if (catalogRevision !== lastRevision) {
    lastRevision = catalogRevision
    targetCache.clear()
  }
  const query = rawSearch.trim().toLowerCase()
  const seen = new Set<string>()
  let page = 0
  rows.value = []
  error.value = ''
  more.value = true
  loading.value = true

  async function fetchMore() {
    try {
      // The compatibility API only paginates. Continue through sparse source pages until a match is visible.
      while (!request.signal.aborted && more.value) {
        const result = await historyEvents(page, request.signal)
        if (request.signal.aborted) return
        const candidates = result.content.flatMap(event => {
          const type = eventTypes.get(event.type) ?? 'other'
          return !seen.has(event.id) && (selected === 'all' || type === selected) ? [{ event, type }] : []
        })
        const matches: HistoryRow[] = []
        for (let start = 0; start < candidates.length && !request.signal.aborted; start += 5) {
          const batch = await Promise.all(candidates.slice(start, start + 5).map(({ event, type }) =>
            matchHistory(event, type, query, request.signal)))
          matches.push(...batch.filter(row => row !== undefined))
        }
        if (request.signal.aborted) return
        for (const match of matches) seen.add(match.event.id)
        more.value = ++page < result.totalPages
        if (matches.length) {
          rows.value = [...rows.value, ...matches]
          break
        }
      }
    } catch (cause) {
      if (!request.signal.aborted) error.value = describeApiError(cause)
    } finally {
      if (!request.signal.aborted) loading.value = false
    }
  }

  loadMore = () => {
    if (request.signal.aborted || loading.value || !more.value) return
    error.value = ''
    loading.value = true
    void fetchMore()
  }
  const timer = setTimeout(fetchMore, previous?.[1] !== rawSearch && rawSearch ? 200 : 0)
  cleanup(() => {
    clearTimeout(timer)
    request.abort()
  })
}, { immediate: true })

watch([loadButton, loading, error], ([button, pending, failed], _, cleanup) => {
  if (!button || pending || failed || !('IntersectionObserver' in window)) return
  const observer = new IntersectionObserver(entries => {
    if (entries.some(entry => entry.isIntersecting)) loadMore()
  }, { rootMargin: '180px' })
  observer.observe(button)
  cleanup(() => observer.disconnect())
}, { flush: 'post' })
</script>

<template>
  <header class="admin-heading"><div>
    <h1>馆藏历史</h1>
    <p>查看书库里的增删改记录，追查一本书何时入库、搬家或被删除。</p>
  </div></header>
  <div class="admin-check-filters" role="group" aria-label="事件类型">
    <button v-for="option in filters" :key="option" type="button" class="admin-check-chip"
      :aria-pressed="filter === option" @click="filter = option">{{ types[option] }}</button>
    <input v-model="search" class="history-search" type="search" aria-label="按书名 / 路径搜" placeholder="按书名 / 路径搜">
  </div>
  <div class="history-days">
    <section v-for="group in groups" :key="group.day">
      <h2>{{ group.day }}</h2>
      <ul>
        <li v-for="entry in group.entries" :key="entry.row.event.id" class="history-row">
          <time class="admin-meta" :datetime="entry.row.event.timestamp">{{ entry.time }}</time>
          <span class="history-type" :class="entry.row.type">{{ entry.row.type === 'other' ? entry.row.event.type : types[entry.row.type] }}</span>
          <div class="history-target">
            <RouterLink v-if="entry.row.route" class="admin-link" :to="entry.row.route">{{ entry.row.title }}</RouterLink>
            <span v-else :class="{ 'history-deleted': entry.row.deleted }">{{ entry.row.title }}</span>
            <small v-if="entry.row.detail">{{ entry.row.detail }}</small>
          </div>
        </li>
      </ul>
    </section>
  </div>
  <p v-if="loading" class="admin-meta history-status" role="status">正在加载历史…</p>
  <p v-else-if="error" class="admin-error history-status" role="alert">{{ error }}</p>
  <p v-else-if="!rows.length" class="admin-meta history-status">没有符合条件的馆藏历史。</p>
  <button v-if="more && (!loading || rows.length)" ref="loadButton" type="button" class="admin-btn small history-status"
    :disabled="loading" @click="loadMore">{{ error ? t('readerRetry') : '加载更早的记录' }}</button>
</template>

<style scoped>
.history-search { width: 200px; margin-inline-start: auto; font: 12px var(--mono); }
.history-days { margin-top: 14px; }
.history-days h2 { padding: 14px 0 6px; border-bottom: 1px solid var(--ink); font: 11px var(--mono); letter-spacing: .12em; color: var(--dim); }
.history-days ul { padding: 0; margin: 0; list-style: none; }
.history-row { display: grid; grid-template-columns: 64px 130px minmax(0, 1fr); gap: 14px; align-items: baseline; padding: calc(9px + (var(--row-y) - 16px) / 2) 0; border-bottom: 1px solid var(--line); font-size: 13px; }
.history-type { font: 11px var(--mono); overflow-wrap: anywhere; }
.history-type.deleted, .history-type.page { color: var(--error-text); }
.history-type.added { color: var(--ok); }
.history-type.moved, .history-type.converted, .history-type.cover { color: var(--gold); }
.history-target { overflow-wrap: anywhere; }
.history-target small { display: block; font: 11px/1.5 var(--mono); color: var(--dim); }
.history-deleted { color: var(--dim); }
.history-status { margin-top: 12px; }
@media (max-width: 640px) {
  .history-row { grid-template-columns: 52px minmax(0, 1fr); gap: 2px 10px; }
  .history-target { grid-column: 1/-1; }
  .history-search { flex-basis: 100%; width: 100%; margin-inline-start: 0; }
}
</style>
