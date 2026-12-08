<script setup lang="ts">
import { computed, inject, ref, watch, onUnmounted } from 'vue'
import { failedBooks, hashGroups, submitLibraryJob } from '../../api/admin'
import { describeApiError } from '../../api/client'
import { recentLogins, type LoginEvent } from '../../api/me'
import { countLibraryBooks } from '../../api/books'
import { t } from '../../i18n'
import { formatDate, loginMethod } from '../me/details'
import { adminContext } from './context'
import Queue from './Queue.vue'
import { formatCheckBytes } from './checkFormat'

const { libraries, queue, revision, checkup } = inject(adminContext)!
const failed = ref<number>()
const duplicates = ref<number>()
const activity = ref<LoginEvent[]>()
const activityStep = 16
const visibleActivityCount = ref(activityStep)
const bookCounts = ref<Record<string, number>>({})
const errors = ref<string[]>([])
const submitError = ref('')
const message = ref('')
const busy = ref(false)
const failures = computed(() => activity.value?.filter(event => !event.success).length)
const tiles = computed(() => [
  { id: 'failed', label: 'adminFailedBooks', value: failed.value, path: '/admin/libraries#analysis' },
  { id: 'duplicates', label: 'adminPendingDuplicates', value: duplicates.value, path: '/admin/duplicates' },
  { id: 'login', label: 'adminFailedLogins', value: failures.value, path: '#security' },
  { id: 'queue', label: 'adminQueueCount', value: queue.value?.count, path: '/admin/tasks' },
] as const)
const checkTiles = computed(() => {
  const check = checkup.value
  return [
    { id: 'media-problems', path: '/admin/media-problems', label: '文件有问题', value: check?.mediaProblems.total,
      detail: check && `分析失败 ${check.mediaProblems.error} · 不支持 ${check.mediaProblems.unsupported} · 过时 ${check.mediaProblems.outdated}`, alarm: true },
    { id: 'duplicate-files', path: '/admin/duplicate-files', label: '组重复文件', value: check?.duplicateFiles.confirmedGroups,
      detail: check && `多占 ${formatCheckBytes(check.duplicateFiles.extraBytes)}` },
    { id: 'missing-posters', path: '/admin/missing-posters', label: '本缺封面', value: check?.missingPosters.books.total,
      detail: check && `生成失败 ${check.missingPosters.books.failed} · 空白 ${check.missingPosters.books.blank}`, alarm: true },
    { id: 'unavailable-libraries', path: '/admin/stats#unavailable', label: '书库失联', value: check?.unavailableLibraries,
      detail: check && (check.unavailableLibraries ? '查看各书库状态' : '全部在线') },
  ]
})
const lifetime = new AbortController()

watch(revision, async (_, __, cleanup) => {
  const request = new AbortController()
  cleanup(() => request.abort())
  const results = await Promise.allSettled([
    failedBooks(0, 1, request.signal).then(data => { if (!request.signal.aborted) failed.value = data.totalElements }),
    hashGroups('unknown', 0, 1, request.signal).then(data => { if (!request.signal.aborted) duplicates.value = data.totalElements }),
  ])
  if (!request.signal.aborted) errors.value = results.flatMap(result => result.status === 'rejected' ? [describeApiError(result.reason)] : [])
}, { immediate: true })

watch(libraries, async (rows, _, cleanup) => {
  let current = true
  cleanup(() => { current = false })
  if (!rows) return
  const counts = await Promise.allSettled(rows.map(row => countLibraryBooks(row.id)))
  if (current) bookCounts.value = Object.fromEntries(rows.flatMap((row, i) => {
    const count = counts[i]
    return count.status === 'fulfilled' ? [[row.id, count.value]] : []
  }))
}, { immediate: true })

const activityError = ref('')
async function loadActivity() {
  try { activity.value = await recentLogins(lifetime.signal, true) }
  catch (cause) { if (!lifetime.signal.aborted) activityError.value = describeApiError(cause) }
}
void loadActivity()
const refreshActivity = setInterval(loadActivity, 30_000)
onUnmounted(() => { clearInterval(refreshActivity); lifetime.abort() })

async function scanAll() {
  busy.value = true
  submitError.value = ''
  message.value = ''
  const results = await Promise.allSettled((libraries.value ?? []).map(row => submitLibraryJob(row.id, 'scan')))
  const rejected = results.filter(result => result.status === 'rejected')
  message.value = t('adminScansSubmitted', { count: results.length - rejected.length })
  if (rejected.length) submitError.value = describeApiError(rejected[0].reason)
  busy.value = false
}
</script>

<template>
  <header class="admin-heading">
    <h1>{{ t('adminDuty') }}</h1>
    <button class="admin-btn" :disabled="busy || !libraries?.length" @click="scanAll">{{ t('adminScanAll') }}</button>
  </header>
  <p v-if="message" class="admin-message" role="status">{{ message }}</p>
  <p v-if="submitError" class="admin-error" role="alert">{{ submitError }}</p>
  <div class="admin-tiles admin-check-tiles">
    <RouterLink v-for="tile in checkTiles" :key="tile.id" :to="tile.path"
      class="admin-tile" :class="{ quiet: !tile.value, alarm: tile.value && tile.alarm }">
      <b :data-testid="tile.id + '-count'">{{ tile.value ?? '—' }}</b>
      <span>{{ tile.label }}</span><small v-if="tile.detail" class="admin-meta">{{ tile.detail }}</small>
    </RouterLink>
  </div>
  <div class="admin-tiles">
    <RouterLink v-for="tile in tiles" :key="tile.id" :to="tile.path"
      class="admin-tile" :class="{ quiet: !tile.value, alarm: tile.value && ['failed', 'login'].includes(tile.id) }">
      <b :data-testid="tile.id + '-count'">{{ tile.value ?? '—' }}</b><span>{{ t(tile.label) }} →</span>
    </RouterLink>
  </div>
  <p v-if="errors.length" class="admin-error" role="alert">{{ errors[0] }}</p>
  <div class="admin-block admin-duty">
    <section><Queue compact /></section>
    <section>
      <div class="admin-block-head"><h2>{{ t('libraries') }}</h2></div>
      <p v-if="!libraries?.length" class="admin-meta">{{ t(libraries ? 'adminNoLibraries' : 'opening') }}</p>
      <ul v-else class="admin-library-status">
        <li v-for="library in libraries" :key="library.id">
          <b>{{ library.name }}</b>
          <span class="admin-badge" :class="library.unavailable ? 'bad' : 'ok'">{{ t(library.unavailable ? 'adminUnavailable' : 'adminAvailable') }}</span>
          <small class="admin-meta">{{ t('adminBooksTotal', { count: bookCounts[library.id] ?? '—' }) }} ·
            {{ t(library.allowFileWrites ? 'adminLibraryWritesOn' : 'adminReadOnly') }}</small>
        </li>
      </ul>
    </section>
  </div>
  <section id="security" class="admin-block">
    <div class="admin-block-head"><h2>{{ t('adminSecurityFeed') }}</h2></div>
    <p v-if="activityError" class="admin-error" role="alert">{{ activityError }}</p>
    <p v-else-if="!activity?.length" class="admin-meta">{{ t(activity ? 'meNoLogins' : 'opening') }}</p>
    <ul v-else class="admin-feed">
      <li v-for="(event, i) in activity.slice(0, visibleActivityCount)" :key="i" :class="{ bad: !event.success }">
        <time class="admin-meta">{{ formatDate(event.dateTime, true) }}</time>
        <span>{{ event.email || '—' }} · {{ t(event.success ? 'meSuccess' : 'meFailure') }}
          <small class="admin-meta">{{ loginMethod(event.source) === 'password' ? t('meLoginPassword') : event.source }} · {{ event.ip || '—' }}</small>
        </span>
      </li>
    </ul>
    <button v-if="activity && activity.length > visibleActivityCount && !activityError" type="button" class="admin-btn"
      @click="visibleActivityCount += activityStep">{{ t('adminSecurityMore') }}</button>
  </section>
</template>
