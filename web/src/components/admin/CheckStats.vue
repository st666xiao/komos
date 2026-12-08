<script setup lang="ts">
import { computed, inject, ref, shallowRef, watch } from 'vue'
import { getAdminStats, type AdminStats } from '../../api/adminHistoryStats'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'
import { formatDate } from '../me/details'
import { formatCheckBytes as bytes } from './checkFormat'
import { adminContext } from './context'

const { revision } = inject(adminContext)!
const stats = shallowRef<AdminStats>()
const retry = ref(0)
const loading = ref(true)
const error = ref('')
const count = new Intl.NumberFormat('zh-CN')
const percent = new Intl.NumberFormat('zh-CN', { style: 'percent', maximumFractionDigits: 1 })

function duration(seconds: number) {
  const days = Math.floor(seconds / 86400)
  const hours = Math.floor((seconds % 86400) / 3600)
  const minutes = Math.floor((seconds % 3600) / 60)
  if (days) return `${days} 天 ${hours} 小时`
  if (hours) return `${hours} 小时 ${minutes} 分钟`
  if (minutes) return `${minutes} 分钟`
  return `${seconds} 秒`
}

function ratio(part: number, whole: number) {
  return whole > 0 ? Math.max(0, Math.min(1, part / whole)) : 0
}

const cards = computed(() => {
  const data = stats.value
  if (!data) return []
  return [
    { label: '本书', value: count.format(data.totals.bookCount) },
    { label: '部系列', value: count.format(data.totals.seriesCount) },
    { label: '页', value: count.format(data.totals.pageCount) },
    { label: '文件总大小', value: bytes(data.totals.totalFileSizeBytes) },
    { label: '缩略图 / 缓存', value: bytes(data.cache.sizeBytes) },
  ]
})

const mediaLabels = new Map([
  ['application/zip', 'CBZ / ZIP'], ['application/vnd.comicbook+zip', 'CBZ / ZIP'],
  ['application/x-rar-compressed', 'RAR / CBR'], ['application/vnd.rar', 'RAR / CBR'],
  ['application/vnd.comicbook-rar', 'RAR / CBR'], ['application/pdf', 'PDF'],
  ['application/epub+zip', 'EPUB'], ['unknown', '未知'],
])

const formats = computed(() => {
  const data = stats.value
  if (!data) return []
  const groups = new Map<string, number>()
  for (const format of data.formats) {
    const mime = format.mediaType.split(';', 1)[0]!.trim()
    const label = mediaLabels.get(mime) ?? mime
    groups.set(label, (groups.get(label) ?? 0) + format.bookCount)
  }
  return Array.from(groups, ([label, number]) => ({
    label, number, share: ratio(number, data.totals.bookCount),
  })).sort((a, b) => b.number - a.number)
})

const volumes = computed(() => {
  const data = stats.value
  if (!data) return []
  const byLibrary = new Map(data.libraries.map(library => [library.id, library.totalFileSizeBytes]))
  return data.volumes.filter(volume => volume.totalBytes > 0).map(volume => {
    const reserved = Math.max(0, volume.freeBytes - volume.availableBytes)
    const catalogBytes = volume.libraryIds.reduce((sum, id) => sum + (byLibrary.get(id) ?? 0), 0)
    // Catalog size is logical file size. Only volume-wide used/available bytes are measured on disk.
    const segments = [
      { kind: 'used', label: '已用', value: volume.usedBytes },
      { kind: 'reserved', label: '保留', value: reserved },
      { kind: 'available', label: '可用', value: volume.availableBytes },
    ].filter(segment => segment.kind !== 'reserved' || segment.value > 0)
    return { ...volume, catalogBytes, segments }
  })
})

const cacheHitRate = computed(() => {
  const cache = stats.value?.cache
  return cache && cache.hits + cache.misses > 0 ? ratio(cache.hits, cache.hits + cache.misses) : null
})

watch([revision, retry], async ([catalogRevision, attempts], _, cleanup) => {
  const request = new AbortController()
  cleanup(() => request.abort())
  loading.value = true
  error.value = ''
  try {
    const data = await getAdminStats(request.signal, catalogRevision > 0 || attempts > 0)
    if (!request.signal.aborted) stats.value = data
  } catch (cause) {
    if (!request.signal.aborted) error.value = describeApiError(cause)
  } finally {
    if (!request.signal.aborted) loading.value = false
  }
}, { immediate: true })
</script>

<template>
  <header class="admin-heading"><div>
    <h1>统计</h1>
    <p>查看馆藏规模、磁盘用量和文件格式分布。</p>
  </div></header>
  <p v-if="error" class="admin-error" role="alert">{{ error }} <button class="admin-link" type="button" @click="retry++">{{ t('readerRetry') }}</button></p>
  <p v-if="loading && !stats" class="admin-meta admin-block" role="status">正在加载统计…</p>
  <dl v-if="stats" class="stats-kpis" aria-label="馆藏总计">
    <div v-for="card in cards" :key="card.label" class="stats-kpi">
      <dt>{{ card.label }}</dt><dd>{{ card.value }}</dd>
    </div>
  </dl>
  <div class="stats-columns">
    <section id="unavailable" class="admin-block" aria-labelledby="stats-libraries-heading">
      <template v-if="stats">
        <div class="admin-block-head"><h2 id="stats-libraries-heading">各书库</h2></div>
        <table v-if="stats.libraries.length" class="admin-table stats-table" aria-labelledby="stats-libraries-heading">
          <thead><tr>
            <th scope="col">书库</th><th scope="col" class="numeric">本</th>
            <th scope="col" class="numeric stats-wide">页</th><th scope="col" class="numeric">大小</th>
            <th scope="col" class="numeric stats-wide">上次扫描</th>
          </tr></thead>
          <tbody><tr v-for="library in stats.libraries" :key="library.id">
            <td>{{ library.name }} <span v-if="library.unavailable" class="admin-badge bad">失联</span></td>
            <td class="numeric">{{ count.format(library.bookCount) }}</td>
            <td class="numeric stats-wide">{{ count.format(library.pageCount) }}</td>
            <td class="numeric">{{ bytes(library.totalFileSizeBytes) }}</td>
            <td class="numeric stats-wide admin-meta">{{ formatDate(library.lastScanAt, true) }}</td>
          </tr></tbody>
        </table>
        <p v-else class="admin-meta">暂无书库。</p>
        <section v-if="volumes.length" class="admin-block" aria-labelledby="stats-disk-heading">
          <div class="admin-block-head"><h2 id="stats-disk-heading">盘</h2></div>
          <div v-for="volume in volumes" :key="volume.path" class="stats-volume">
            <div class="stats-volume-name admin-meta"><span>{{ volume.path }}</span><span>总计 {{ bytes(volume.totalBytes) }}</span></div>
            <div class="stats-disk-bar" aria-hidden="true">
              <span v-for="segment in volume.segments" :key="segment.kind" :class="segment.kind"
                :style="{ width: ratio(segment.value, volume.totalBytes) * 100 + '%' }"></span>
            </div>
            <ul class="stats-disk-legend admin-meta">
              <li v-for="segment in volume.segments" :key="segment.kind" :class="segment.kind">{{ segment.label }} {{ bytes(segment.value) }}</li>
              <li>馆藏文件 {{ bytes(volume.catalogBytes) }}</li>
            </ul>
          </div>
        </section>
      </template>
    </section>
    <section v-if="stats" class="admin-block" aria-labelledby="stats-formats-heading">
      <div class="admin-block-head"><h2 id="stats-formats-heading">格式</h2></div>
      <ul v-if="formats.length" class="stats-formats">
        <li v-for="format in formats" :key="format.label" class="stats-meter-row">
          <span>{{ format.label }}</span>
          <span class="stats-track" aria-hidden="true"><i :style="{ width: format.share * 100 + '%' }"></i></span>
          <span class="stats-meter-value admin-meta">{{ count.format(format.number) }}</span>
        </li>
      </ul>
      <p v-else class="admin-meta">暂无格式数据。</p>
      <section class="admin-block" aria-labelledby="stats-service-heading">
        <div class="admin-block-head"><h2 id="stats-service-heading">服务</h2></div>
        <dl class="stats-service">
          <div class="stats-meter-row">
            <dt>内存</dt><dd class="stats-meter-value admin-meta">{{ stats.process.rssBytes === null ? '—' : bytes(stats.process.rssBytes) }}</dd>
          </div>
          <div class="stats-meter-row stats-cache-meter">
            <dt>缓存命中</dt>
            <dd class="stats-track" aria-hidden="true"><i :style="{ width: (cacheHitRate ?? 0) * 100 + '%' }"></i></dd>
            <dd class="stats-meter-value admin-meta">{{ cacheHitRate === null ? '—' : percent.format(cacheHitRate) }}</dd>
          </div>
        </dl>
        <p class="admin-meta stats-service-meta">运行 {{ duration(stats.process.uptimeSeconds) }} · 版本 {{ stats.process.version }}</p>
      </section>
    </section>
  </div>
</template>

<style scoped>
.stats-kpis { display: grid; grid-template-columns: repeat(5, minmax(0, 1fr)); gap: 14px; margin: 20px 0 0; }
.stats-kpi { display: flex; flex-direction: column-reverse; justify-content: flex-end; gap: 4px; border: 2px solid var(--ink); padding: 12px 14px; }
.stats-kpi dd { margin: 0; font: 28px/1.1 var(--serif); overflow-wrap: anywhere; }
.stats-kpi dt { font: 11px var(--mono); color: var(--dim); }
.stats-columns { display: grid; grid-template-columns: minmax(0, 1.4fr) minmax(0, 1fr); gap: 32px; }
.stats-table .numeric { text-align: end; }
.stats-volume + .stats-volume { margin-top: 16px; }
.stats-volume-name { display: flex; flex-wrap: wrap; justify-content: space-between; gap: 4px 12px; overflow-wrap: anywhere; }
.stats-disk-bar { display: flex; height: 22px; border: 1px solid var(--ink); margin-top: 8px; }
.stats-disk-bar span { background: var(--segment-color); }
.stats-disk-legend { display: flex; flex-wrap: wrap; gap: 4px 18px; padding: 0; margin: 8px 0 0; list-style: none; }
.stats-disk-legend [class]::before { content: ''; display: inline-block; width: 10px; height: 10px; margin-inline-end: 6px; background: var(--segment-color); }
.used { --segment-color: var(--ink); }
.reserved { --segment-color: var(--gold); }
.available { --segment-color: var(--line); }
.stats-formats, .stats-service { padding: 0; margin: 0; list-style: none; }
.stats-meter-row { display: grid; grid-template-columns: minmax(0, 90px) minmax(0, 1fr) minmax(0, 70px); align-items: center; gap: 10px; padding: 5px 0; font-size: 12px; overflow-wrap: anywhere; }
.stats-track { display: block; height: 10px; background: var(--line); margin: 0; }
.stats-track i { display: block; height: 100%; background: var(--ink); }
.stats-cache-meter i { background: var(--ok); }
.stats-meter-value { grid-column: 3; margin: 0; text-align: end; }
.stats-service-meta { margin-top: 6px; overflow-wrap: anywhere; }
@media (max-width: 1000px) {
  .stats-kpis { grid-template-columns: repeat(3, minmax(0, 1fr)); }
  .stats-kpi dd { font-size: 22px; }
  .stats-columns { grid-template-columns: minmax(0, 1fr); gap: 0; }
  .stats-wide { display: none; }
}
@media (max-width: 640px) {
  .stats-kpis { grid-template-columns: repeat(2, minmax(0, 1fr)); }
}
</style>
