<script setup lang="ts">
import { computed, inject, ref, watch } from 'vue'
import { type ManagedLibrary, failedBooks, submitLibraryJob, libraryJobs } from '../../api/admin'
import { countLibraryBooks, type Book } from '../../api/books'
import { describeApiError } from '../../api/client'
import type { CatalogPage } from '../../api/pagination'
import { t } from '../../i18n'
import { formatDate } from '../me/details'
import { adminContext } from './context'
import LibraryScanBar from './LibraryScanBar.vue'
import LibraryEditor from './LibraryEditor.vue'

const { libraries, revision, refreshLibraries } = inject(adminContext)!
const editor = ref<ManagedLibrary | 'new'>()
const counts = ref<Record<string, number>>({})
const failures = ref<CatalogPage<Book>>()
const failurePage = ref(0)
const busy = ref(false)
const error = ref('')
const failureError = ref('')
const message = ref('')
const job = ref<keyof typeof libraryJobs>('scan')
const jobs = { scan: 'adminScan', deep: 'adminDeepScan', analyze: 'adminAnalyze', metadata: 'adminMetadata', filenames: 'adminReparse', trash: 'adminEmptyTrash' } as const

// Progress replaces rows every second; recount books only when the catalog may have changed.
const libraryIds = computed(() => libraries.value?.map(row => row.id).join(' '))
watch([libraryIds, revision], async (_, __, cleanup) => {
  const rows = libraries.value
  let active = true
  cleanup(() => { active = false })
  if (!rows) return
  const results = await Promise.allSettled(rows.map(row => countLibraryBooks(row.id)))
  if (active) counts.value = Object.fromEntries(rows.flatMap((row, i) => {
    const result = results[i]
    return result.status === 'fulfilled' ? [[row.id, result.value]] : []
  }))
}, { immediate: true })

watch([revision, failurePage], async (_, __, cleanup) => {
  const request = new AbortController()
  cleanup(() => request.abort())
  failureError.value = ''
  try { failures.value = await failedBooks(failurePage.value, 20, request.signal) }
  catch (cause) { if (!request.signal.aborted) failureError.value = describeApiError(cause) }
}, { immediate: true })

async function enqueue(library: ManagedLibrary) {
  if (job.value === 'trash' && !window.confirm(t('adminEmptyTrashConfirm', { name: library.name }))) return
  busy.value = true
  error.value = ''
  message.value = ''
  try {
    await submitLibraryJob(library.id, job.value)
    message.value = t('adminJobSubmitted', { name: library.name })
    if (job.value === 'scan' || job.value === 'deep') await refreshLibraries()
  } catch (cause) { error.value = describeApiError(cause) }
  finally { busy.value = false }
}

async function saved(scanned: string | null) {
  editor.value = undefined
  message.value = scanned ? t('adminJobSubmitted', { name: scanned }) : t('adminSaved')
  await refreshLibraries()
}
</script>

<template>
  <header class="admin-heading"><h1>{{ t('libraries') }}</h1><button class="admin-btn primary" @click="editor = 'new'">{{ t('adminNewLibrary') }}</button></header>
  <p v-if="message" class="admin-message" role="status">{{ message }} <RouterLink v-if="message !== t('adminSaved')" class="admin-link" to="/admin/tasks">{{ t('adminQueue') }} →</RouterLink></p>
  <p v-if="error" class="admin-error" role="alert">{{ error }}</p>
  <div class="admin-block">
    <div v-if="libraries?.length" class="admin-actions">
      <label class="admin-meta">{{ t('adminLibraryAction') }}
        <select v-model="job" :disabled="busy"><option v-for="(label, key) in jobs" :key="key" :value="key">{{ t(label) }}</option></select>
      </label>
    </div>
    <p v-if="!libraries?.length" class="admin-meta">{{ t(libraries ? 'adminNoLibraries' : 'opening') }}</p>
    <table v-else class="admin-table">
      <thead><tr><th scope="col">{{ t('adminName') }}</th><th scope="col" class="admin-hide-small">{{ t('folder') }}</th>
        <th scope="col">{{ t('adminBookColumn') }}</th><th scope="col">{{ t('adminFiles') }}</th><th scope="col">{{ t('adminLibraryAction') }}</th></tr></thead>
      <tbody>
        <template v-for="row in libraries" :key="row.id">
        <tr :class="{ 'has-scan': row.scan }">
          <td><button class="admin-link admin-name" @click="editor = row">{{ row.name }}</button>
            <small v-if="row.unavailable" class="admin-meta bad">{{ t('adminUnavailable') }}</small>
            <small v-if="row.emptyTrashAfterScan && !row.scanRequireMarker" class="admin-meta bad">{{ t('adminAutoTrashRisk') }}</small>
            <small v-if="!row.scan" class="admin-meta admin-scan-line">
              <span>{{ row.lastScanAt ? t('adminLastScan', { time: formatDate(row.lastScanAt, true) }) : t('adminNeverScanned') }}</span>
              <span v-if="row.lastScanStatus === 'INCOMPLETE'" class="admin-badge warn">{{ t('adminScanIncomplete') }}</span>
              <span v-else-if="row.lastScanStatus === 'FAILED'" class="admin-badge bad">{{ t('adminScanFailed') }}</span>
            </small></td>
          <td class="admin-hide-small admin-meta">{{ row.root }}</td><td>{{ counts[row.id] ?? '—' }}</td>
          <td><span class="admin-badge" :class="{ warn: row.allowFileWrites }">{{ t(row.allowFileWrites ? 'adminLibraryWritesOn' : 'adminReadOnly') }}</span></td>
          <td><button class="admin-btn small" :disabled="busy || Boolean(row.scan && (job === 'scan' || job === 'deep'))" :aria-label="t('adminRunFor', { name: row.name })" @click="enqueue(row)">{{ t('adminRun') }}</button></td>
        </tr>
        <tr v-if="row.scan" class="scan-row"><td colspan="5"><LibraryScanBar :scan="row.scan" /></td></tr>
        </template>
      </tbody>
    </table>
  </div>
  <section id="analysis" class="admin-block">
    <div class="admin-block-head"><h2>{{ t('adminFailedBooks') }}</h2><span v-if="failures" class="admin-meta">{{ t('adminBooksTotal', { count: failures.totalElements }) }}</span></div>
    <p v-if="failureError" class="admin-error" role="alert">{{ failureError }}</p>
    <p v-else-if="!failures?.content.length" class="admin-meta">{{ t(failures ? 'adminNoFailedBooks' : 'opening') }}</p>
    <table v-else class="admin-table">
      <thead><tr><th scope="col">{{ t('adminBookColumn') }}</th><th scope="col">{{ t('libraries') }}</th><th scope="col">{{ t('adminResult') }}</th></tr></thead>
      <tbody><tr v-for="book in failures.content" :key="book.id">
        <td><RouterLink class="admin-link" :to="{ name: 'book', params: { id: book.id } }">{{ book.name }}</RouterLink></td>
        <td>{{ libraries?.find(row => row.id === book.libraryId)?.name ?? '—' }}</td>
        <td class="bad">{{ t(book.media.status === 'UNSUPPORTED' ? 'adminUnsupported' : 'adminAnalysisError') }}</td>
      </tr></tbody>
    </table>
    <div v-if="failures && failures.totalPages > 1" class="admin-actions">
      <button class="admin-btn small" :disabled="failurePage === 0" @click="failurePage--">{{ t('adminPrev') }}</button>
      <button class="admin-btn small" :disabled="failurePage + 1 >= failures.totalPages" @click="failurePage++">{{ t('adminNext') }}</button>
    </div>
  </section>
  <LibraryEditor v-if="editor" :library="editor === 'new' ? undefined : editor" @close="editor = undefined" @saved="saved" />
</template>
