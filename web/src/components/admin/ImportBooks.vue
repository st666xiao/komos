<script setup lang="ts">
import { computed, inject, onUnmounted, ref, watch } from 'vue'
import { findImports, importBooks, importImage, importIntoNewSeries, previewImport, type TransientBook } from '../../api/admin'
import { getSeries, listSeries, type Series } from '../../api/series'
import { listSeriesBooks, type Book } from '../../api/books'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'
import FolderPicker from '../setup/FolderPicker.vue'
import { adminContext, writesUnavailable } from './context'

const { libraries, settings } = inject(adminContext)!
const path = ref('')
const listedPath = ref('')
const items = ref<TransientBook[]>()
const selected = ref<TransientBook>()
const preview = ref<TransientBook>()
const search = ref('')
const series = ref<Series[]>([])
const seriesError = ref('')
const seriesSize = ref(0)
const NEW_SERIES = 'new'
const seriesId = ref('')
const newName = ref('')
const newLibraryId = ref('')
const upgrade = ref(false)
const bookId = ref('')
const seriesBooks = ref<Book[]>([])
const copyMode = ref<'COPY' | 'MOVE'>('COPY')
const loading = ref(false)
const analyzing = ref(false)
const sending = ref(false)
const error = ref('')
const previewError = ref('')
const message = ref('')
let scan: AbortController | undefined
let analyze: AbortController | undefined
onUnmounted(() => { scan?.abort(); analyze?.abort() })

async function browse(folder: string) {
  analyze?.abort()
  analyzing.value = false
  scan?.abort()
  items.value = undefined
  selected.value = undefined
  preview.value = undefined
  error.value = ''
  previewError.value = ''
  message.value = ''
  if (!folder) { loading.value = false; return }
  const request = new AbortController()
  scan = request
  loading.value = true
  try {
    const rows = await findImports(folder, request.signal)
    if (!request.signal.aborted) {
      items.value = rows
      listedPath.value = folder
    }
  } catch (cause) { if (!request.signal.aborted) error.value = describeApiError(cause) }
  finally { if (!request.signal.aborted) loading.value = false }
}

async function inspect(book: TransientBook) {
  analyze?.abort()
  const request = new AbortController()
  analyze = request
  selected.value = book
  preview.value = undefined
  previewError.value = ''
  message.value = ''
  analyzing.value = true
  try {
    const row = await previewImport(book.id, request.signal)
    if (!request.signal.aborted) {
      preview.value = row
      if (row.seriesId && series.value.some(series => series.id === row.seriesId)) seriesId.value = row.seriesId
    }
  } catch (cause) { if (!request.signal.aborted) previewError.value = describeApiError(cause) }
  finally { if (!request.signal.aborted) analyzing.value = false }
}

watch(search, (_, __, cleanup) => {
  const request = new AbortController()
  const timer = setTimeout(async () => {
    seriesError.value = ''
    try {
      const query = new URLSearchParams({ size: '50', deleted: 'false', 'sort': 'metadata.titleSort,asc' })
      if (search.value.trim()) query.set('search', search.value.trim())
      const result = await listSeries(query, request.signal)
      if (request.signal.aborted) return
      const current = series.value.find(item => item.id === seriesId.value)
      series.value = current && !result.content.some(item => item.id === current.id) ? [current, ...result.content] : result.content
      seriesSize.value = result.totalElements
    } catch (cause) { if (!request.signal.aborted) seriesError.value = describeApiError(cause) }
  }, 200)
  cleanup(() => { clearTimeout(timer); request.abort() })
}, { immediate: true })

const creating = computed(() => seriesId.value === NEW_SERIES)
watch(creating, value => { if (value) upgrade.value = false })

watch([seriesId, upgrade], async (_, __, cleanup) => {
  const request = new AbortController()
  cleanup(() => request.abort())
  seriesBooks.value = []
  bookId.value = ''
  if (!upgrade.value || !seriesId.value) return
  previewError.value = ''
  try {
    const result = await listSeriesBooks(seriesId.value, new URLSearchParams({ unpaged: 'true', deleted: 'false' }), request.signal)
    if (!request.signal.aborted) seriesBooks.value = result.content
  } catch (cause) { if (!request.signal.aborted) previewError.value = describeApiError(cause) }
})

const target = computed(() => series.value.find(item => item.id === seriesId.value))
const library = computed(() => libraries.value?.find(item => item.id === (creating.value ? newLibraryId.value : target.value?.libraryId)))
const gate = computed(() => writesUnavailable(settings.value?.allowFileWrites, !!library.value?.allowFileWrites)
  || (library.value?.unavailable ? t('adminUnavailable') : ''))
const destinationReady = computed(() => creating.value
  ? Boolean(library.value && newName.value.trim())
  : Boolean(target.value && (!upgrade.value || bookId.value)))
const canImport = computed(() => preview.value?.status === 'READY' && destinationReady.value && !gate.value)

async function submit() {
  if (!canImport.value || !preview.value) return
  if ((copyMode.value === 'MOVE' || upgrade.value) && !window.confirm(t('adminImportConfirm'))) return
  sending.value = true
  previewError.value = ''
  try {
    const folder = listedPath.value
    if (creating.value) {
      const created = await importIntoNewSeries(copyMode.value, newLibraryId.value, newName.value.trim(), preview.value.url)
      const added = await getSeries(created.seriesId).catch(() => undefined)
      if (added) series.value = [added, ...series.value.filter(item => item.id !== added.id)]
      seriesId.value = added?.id ?? ''
      newName.value = ''
    } else if (target.value) {
      await importBooks(copyMode.value, [{
        sourceFile: preview.value.url, seriesId: target.value.id, upgradeBookId: upgrade.value ? bookId.value : undefined,
      }])
    }
    if (copyMode.value === 'MOVE') await browse(folder)
    else { selected.value = undefined; preview.value = undefined }
    message.value = t('adminImported')
  } catch (cause) { previewError.value = describeApiError(cause) }
  finally { sending.value = false }
}
</script>

<template>
  <header class="admin-heading"><div><h1>{{ t('adminImport') }}</h1><p>{{ t('adminImportLead') }}</p></div></header>
  <div class="admin-block admin-import">
    <div class="admin-import-files">
      <FolderPicker v-model="path" id="admin-import-folder" :label="t('adminSourceDirectory')" :disabled="sending" compact @listed="browse" />
      <p v-if="error" class="admin-error" role="alert">{{ error }}</p>
      <p v-else-if="loading" class="admin-meta">{{ t('adminImportFinding') }}</p>
      <p v-else-if="items && !items.length" class="admin-meta">{{ t('adminNoImportBooks') }}</p>
      <ul v-if="items?.length" class="admin-files-list">
        <li v-for="book in items" :key="book.id">
          <button type="button" :title="book.url" :aria-pressed="selected?.id === book.id" :disabled="sending" @click="inspect(book)">
            <span>{{ book.name }}</span><small class="admin-meta">{{ book.size }}</small>
          </button>
        </li>
      </ul>
    </div>
    <section class="admin-import-preview">
      <div class="admin-block-head"><h2>{{ t('adminImportPreview') }}</h2></div>
      <p v-if="analyzing" class="admin-meta">{{ t('adminAnalyzing') }}</p>
      <p v-else-if="!preview" class="admin-meta">{{ t('adminSelectImport') }}</p>
      <template v-else>
        <h3>{{ preview.name }}</h3><p class="admin-meta">{{ preview.size }} · {{ preview.mediaType }} · {{ t('adminPreviewPages', { count: preview.pages.length }) }}</p>
        <p v-if="preview.status !== 'READY'" class="admin-error">{{ preview.comment || t('adminAnalysisError') }}</p>
        <div v-else class="admin-import-images">
          <img v-for="item in preview.pages.slice(0, 4)" :key="item.number" :src="importImage(preview.id, item.number)"
            :alt="t('adminPageNumber', { page: item.number })">
        </div>
      </template>
      <form class="admin-fields" @submit.prevent="submit">
        <fieldset :disabled="sending" class="admin-fields">
          <label class="admin-field">{{ t('adminSeriesSearch') }}<input v-model="search" type="search"></label>
          <label class="admin-field">{{ t('adminImportSeries') }}<select v-model="seriesId">
            <option value="">{{ t('adminChooseSeries') }}</option>
            <option v-for="item in series" :key="item.id" :value="item.id">{{ item.metadata.title || item.name }}（{{ libraries?.find(library => library.id === item.libraryId)?.name ?? '—' }}）</option>
            <option :value="NEW_SERIES">{{ t('adminNewSeries') }}</option>
          </select></label>
          <template v-if="creating">
            <label class="admin-field">{{ t('adminNewSeriesName') }}<input v-model="newName" autocomplete="off"></label>
            <label class="admin-field">{{ t('adminNewSeriesLibrary') }}<select v-model="newLibraryId">
              <option value="">{{ t('adminChooseLibrary') }}</option>
              <option v-for="item in libraries" :key="item.id" :value="item.id">{{ item.name }}</option>
            </select></label>
          </template>
          <p v-if="seriesSize > 50" class="admin-meta">{{ t('adminSearchToNarrow') }}</p>
          <p v-if="seriesError" class="admin-error" role="alert">{{ seriesError }}</p>
          <label class="admin-field">{{ t('adminImportMode') }}<select v-model="copyMode">
            <option value="COPY">{{ t('adminCopy') }}</option><option value="MOVE">{{ t('adminMove') }}</option>
          </select></label>
          <label class="admin-check"><input v-model="upgrade" type="checkbox" :disabled="!target">{{ t('adminReplaceBook') }}</label>
          <label v-if="upgrade" class="admin-field">{{ t('adminBookToReplace') }}<select v-model="bookId">
            <option value="">{{ t('adminChooseBook') }}</option>
            <option v-for="book in seriesBooks" :key="book.id" :value="book.id">{{ book.metadata.title || book.name }}</option>
          </select></label>
          <p v-if="gate && (target || library || settings?.allowFileWrites !== true)" class="admin-meta">{{ gate }}</p>
          <button class="admin-btn primary" :disabled="!canImport">{{ t('adminImportOne') }}</button>
        </fieldset>
      </form>
      <p v-if="previewError" class="admin-error" role="alert">{{ previewError }}</p>
      <p v-if="message" class="admin-message" role="status">{{ message }}</p>
    </section>
  </div>
</template>
