<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, shallowRef } from 'vue'
import { useRouter } from 'vue-router'
import { listManagedLibraries } from '../api/admin'
import { ApiError } from '../api/client'
import { removeSourceSave, saveSourceChapters, sourceChapters, sourceDetail, sourceSaveJobs, type SourceSaveJob } from '../api/plugins'
import SourceSubnav from '../components/source/SourceSubnav.vue'
import { t } from '../i18n'
import { pluginErrorText, pluginRequestError, sourceItemLocation } from '../lib/source-ui'
import '../styles/admin.css'
import '../styles/sources.css'

const router = useRouter()
const jobs = shallowRef<SourceSaveJob[]>([])
const libraries = shallowRef(new Map<string, string>())
const names = shallowRef(new Map<string, { title?: string; chapters?: Map<string, string> }>())
const requested = new Set<string>()
const loading = ref(true)
const polling = ref(false)
const busy = ref(false)
const error = ref('')
const pollError = ref('')
const lifetime = new AbortController()
let timer: ReturnType<typeof setTimeout> | undefined

const active = (job: SourceSaveJob) => job.state === 'queued' || job.state === 'running'
const finished = computed(() => jobs.value.filter(job => !active(job)))
const itemKey = (job: SourceSaveJob) => JSON.stringify([job.plugin, job.item])

async function loadNames(list: SourceSaveJob[]) {
  for (const job of list) {
    if (lifetime.signal.aborted) return
    const key = itemKey(job)
    if (requested.has(key)) continue
    requested.add(key)
    const [detail, chapters] = await Promise.allSettled([
      sourceDetail(job.plugin, job.item, lifetime.signal),
      sourceChapters(job.plugin, job.item, lifetime.signal),
    ])
    if (lifetime.signal.aborted) return
    names.value = new Map(names.value).set(key, {
      title: detail.status === 'fulfilled' ? detail.value.item.title : undefined,
      chapters: chapters.status === 'fulfilled' ? new Map(chapters.value.map(chapter => [chapter.id, chapter.title])) : undefined,
    })
  }
}

async function refresh() {
  clearTimeout(timer)
  if (polling.value || lifetime.signal.aborted) return
  polling.value = true
  pollError.value = ''
  try {
    const list = await sourceSaveJobs(lifetime.signal)
    if (lifetime.signal.aborted) return
    jobs.value = list
    void loadNames(list)
  } catch (cause) {
    if (lifetime.signal.aborted) return
    if (cause instanceof ApiError && cause.status === 404) void router.replace({ name: 'home' })
    else pollError.value = pluginRequestError(cause)
  } finally {
    polling.value = false
    loading.value = false
    if (!lifetime.signal.aborted && !busy.value && jobs.value.some(active)) timer = setTimeout(refresh, 1200)
  }
}
onMounted(() => {
  void refresh()
  void listManagedLibraries(lifetime.signal).then(result => {
    libraries.value = new Map(result.map(entry => [entry.id, entry.name]))
  }).catch(() => {})
})
onUnmounted(() => { clearTimeout(timer); lifetime.abort() })

async function mutate(action: () => Promise<unknown>) {
  if (busy.value || polling.value) return
  busy.value = true
  clearTimeout(timer)
  error.value = ''
  try { await action() }
  catch (cause) { if (!lifetime.signal.aborted) error.value = pluginRequestError(cause) }
  finally { busy.value = false; await refresh() }
}
function clearFinished() {
  void mutate(async () => {
    for (const job of finished.value) {
      if (lifetime.signal.aborted) return
      await removeSourceSave(job.id)
    }
  })
}
function retry(job: SourceSaveJob) {
  void mutate(async () => {
    await saveSourceChapters(job.plugin, job.libraryId, job.item, [job.chapter])
    await removeSourceSave(job.id)
  })
}
function stateLabel(job: SourceSaveJob) {
  switch (job.state) {
    case 'queued': return t('sourceSaveQueued')
    case 'running': return job.total ? t('sourcePagePosition', { page: job.done, pages: job.total }) : t('sourceSaveRunning')
    case 'done': return t('sourceSaveDone')
    case 'cancelled': return t('sourceSaveCancelled')
    case 'failed': return t('sourceSaveFailed', { reason: pluginErrorText(job.error) })
  }
}
</script>

<template>
  <div class="source-room">
    <SourceSubnav />
    <header class="source-heading">
      <h1>{{ t('sourceSaves') }}</h1>
      <button type="button" class="admin-btn small" :disabled="!finished.length || busy || polling" @click="clearFinished">{{ t('sourceClearSaves') }}</button>
    </header>
    <p v-if="loading" class="meta" role="status">{{ t('sourceLoading') }}</p>
    <p v-else-if="!jobs.length && !pollError" class="meta">{{ t('sourceNoSaves') }}</p>
    <p v-if="pollError" class="admin-error" role="alert">{{ pollError }} <button type="button" class="admin-link" @click="refresh">{{ t('sourceRetry') }}</button></p>
    <p v-if="error" class="admin-error" role="alert">{{ error }}</p>
    <ul class="source-jobs">
      <li v-for="job in jobs" :key="job.id">
        <div>
          <RouterLink class="admin-link" :to="sourceItemLocation(job.plugin, job.item)">
            <b>{{ names.get(itemKey(job))?.title ?? job.item }} · {{ names.get(itemKey(job))?.chapters?.get(job.chapter) ?? job.chapter }}</b>
          </RouterLink>
          <p class="meta" :class="{ 'admin-error': job.state === 'failed' }">
            {{ stateLabel(job) }}<template v-if="libraries.get(job.libraryId)"> · {{ libraries.get(job.libraryId) }}</template>
          </p>
        </div>
        <div class="source-progress" :class="{ done: job.state === 'done' }" role="progressbar"
          :aria-label="t('sourceSaves')" :aria-valuenow="job.done" :aria-valuemax="Math.max(1, job.total)" aria-valuemin="0">
          <i :style="{ width: (job.state === 'done' ? 100 : job.total ? 100 * job.done / job.total : 0) + '%' }" />
        </div>
        <button v-if="active(job)" type="button" class="admin-btn small" :disabled="busy || polling"
          @click="mutate(() => removeSourceSave(job.id))">{{ t('sourceSaveStop') }}</button>
        <button v-else-if="job.state === 'failed'" type="button" class="admin-btn small" :disabled="busy || polling"
          @click="retry(job)">{{ t('sourceSaveRetry') }}</button>
        <RouterLink v-else-if="job.bookId" class="admin-link" :to="{ name: 'book', params: { id: job.bookId } }">{{ t('sourceSaveOpen') }}</RouterLink>
      </li>
    </ul>
  </div>
</template>
