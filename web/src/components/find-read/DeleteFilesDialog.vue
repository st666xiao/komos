<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import type { Book } from '../../api/books'
import { deleteBookFile, deleteSeriesFiles, getSeriesReaderCount } from '../../api/catalogManagement'
import { describeApiError } from '../../api/client'
import type { Series } from '../../api/series'
import { t } from '../../i18n'
import { libraryRoute } from '../../lib/catalog'
import { setFlashNotice } from '../../lib/client-settings'
import { matchesDeleteConfirm } from '../../lib/g5-settings'

const props = defineProps<{
  open: boolean
  entity: 'series' | 'books'
  id: string
  libraryId: string
  libraryName: string
  displayTitle: string
  series?: Series
  book?: Book
  books?: Book[]
}>()

const emit = defineEmits<{ close: [] }>()
const router = useRouter()

const confirmInput = ref('')
const readerCount = ref<number | null>(null)
const deleting = ref(false)
const error = ref('')
let controller: AbortController | undefined

onUnmounted(() => controller?.abort())

const targetBooks = computed(() => {
  if (props.entity === 'books') return props.book ? [props.book] : []
  return props.books ?? []
})

const fileCount = computed(() => {
  if (props.entity === 'books') return props.book ? 1 : 0
  return targetBooks.value.length || props.series?.booksCount || 0
})

const totalBytes = computed(() =>
  targetBooks.value.reduce((sum, item) => sum + (item.sizeBytes ?? 0), 0),
)

const formattedSize = computed(() => {
  if (props.entity === 'books' && props.book?.size) return props.book.size
  let size = totalBytes.value
  for (const unit of ['B', 'KiB', 'MiB', 'GiB', 'TiB']) {
    if (size < 1024 || unit === 'TiB') return `${size.toFixed(unit === 'B' ? 0 : 1)} ${unit}`
    size /= 1024
  }
  return '0 B'
})

const seriesFolder = computed(() => {
  if (props.series?.url) return props.series.url
  const first = targetBooks.value[0]?.url
  if (!first) return ''
  const idx = Math.max(first.lastIndexOf('/'), first.lastIndexOf('\\'))
  return idx > 0 ? first.slice(0, idx) : ''
})

const bookFileNames = computed(() => {
  const folder = seriesFolder.value
  return targetBooks.value.map(item => {
    if (folder && item.url.startsWith(folder)) {
      const rest = item.url.slice(folder.length).replace(/^[/\\]+/, '')
      if (rest) return rest
    }
    return item.url || item.name
  })
})

const confirmValid = computed(() => {
  if (props.entity === 'books') return true
  return matchesDeleteConfirm(confirmInput.value, [
    props.displayTitle,
    props.series?.metadata.title,
    props.series?.name,
  ])
})

watch(() => [props.open, props.entity, props.id] as const, ([isOpen]) => {
  controller?.abort()
  confirmInput.value = ''
  error.value = ''
  deleting.value = false
  readerCount.value = null
  if (!isOpen || props.entity !== 'series') return
  const req = new AbortController()
  controller = req
  void getSeriesReaderCount(props.id, req.signal)
    .then(data => {
      if (!req.signal.aborted) readerCount.value = data.readerCount
    })
    .catch(() => {
      if (!req.signal.aborted) readerCount.value = 0
    })
}, { immediate: true })

async function confirmDelete() {
  if (!confirmValid.value || deleting.value) return
  deleting.value = true
  error.value = ''
  try {
    if (props.entity === 'series') await deleteSeriesFiles(props.id)
    else await deleteBookFile(props.id)
    setFlashNotice(t('deletedFilesToast', { count: Math.max(1, fileCount.value) }))
    emit('close')
    await router.replace(libraryRoute(props.libraryId || 'all'))
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    deleting.value = false
  }
}
</script>

<template>
  <div v-if="open" class="g5-scrim" @click.self="!deleting && emit('close')" @keydown.esc.stop.prevent="!deleting && emit('close')">
    <div class="g5-dlg" role="alertdialog" aria-modal="true" aria-labelledby="g5-delete-title">
      <h2 id="g5-delete-title">
        {{ entity === 'series' ? t('deleteSeriesTitle', { title: displayTitle }) : t('deleteBookTitle', { title: displayTitle }) }}
      </h2>
      <p class="g5-dlg-sub">{{ entity === 'series' ? t('deleteSeriesWarning') : t('deleteBookWarning') }}</p>

      <div v-if="entity === 'series'" class="g5-facts">
        <div><b>{{ fileCount }}</b><span>{{ t('deleteFactFiles') }}</span></div>
        <div><b>{{ formattedSize }}</b><span>{{ t('deleteFactSize') }}</span></div>
        <div><b>{{ readerCount === null ? '—' : readerCount }}</b><span>{{ t('deleteFactReaders') }}</span></div>
      </div>

      <div class="g5-paths">
        <template v-if="entity === 'series'">
          <b v-if="seriesFolder">{{ seriesFolder }}/</b>
          <div v-for="(name, index) in bookFileNames" :key="index" class="g5-path-item">{{ name }}</div>
          <div v-if="!bookFileNames.length && series?.url">{{ series.url }}</div>
        </template>
        <template v-else>
          <b>{{ book?.url || book?.name }}</b>
        </template>
      </div>

      <label v-if="entity === 'series'" class="g5-typecheck">
        <span>{{ t('deleteTypeConfirm') }}</span>
        <input v-model="confirmInput" type="text" autocomplete="off" :placeholder="displayTitle" :disabled="deleting">
      </label>

      <p v-if="error" class="fr-message" role="alert">{{ error }}</p>

      <div class="g5-dfoot">
        <span class="meta">{{ t('deleteLibraryWritable', { name: libraryName || libraryId }) }}</span>
        <button type="button" class="fr-button" :disabled="deleting" @click="emit('close')">{{ t('cancel') }}</button>
        <button type="button" class="fr-button primary" :disabled="!confirmValid || deleting" @click="confirmDelete">
          {{ entity === 'series' ? t('deleteSeriesConfirmBtn', { count: fileCount }) : t('deleteBookConfirmBtn') }}
        </button>
      </div>
    </div>
  </div>
</template>
