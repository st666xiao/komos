<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue'
import { libraryDetails, readSettings } from '../../api/admin'
import type { Book } from '../../api/books'
import { catalogAction } from '../../api/catalogManagement'
import { describeApiError } from '../../api/client'
import type { Series } from '../../api/series'
import { canDownload } from '../../api/users'
import { t } from '../../i18n'
import { currentUser } from '../../router'
import AddToCollectionModal from '../collections/AddToCollectionModal.vue'
import AddToReadlistModal from '../collections/AddToReadlistModal.vue'
import DeleteFilesDialog from './DeleteFilesDialog.vue'
import EditMetadataDrawer from './EditMetadataDrawer.vue'
import ManagementMenu from './ManagementMenu.vue'

const props = defineProps<{
  entity: 'books' | 'series'
  id: string
  series?: Series
  book?: Book
  books?: Book[]
  firstBook?: Book
  libraryName?: string
  displayTitle?: string
  downloadSize?: string
}>()

const emit = defineEmits<{ changed: []; coverChanged: [id: string] }>()
const drawerOpen = ref(false)
const focusTotalBookCount = ref(false)
const collectionModalOpen = ref(false)
const readlistModalOpen = ref(false)
const deleteDialogOpen = ref(false)
const pending = ref(false)
const downloading = ref(false)
const status = ref('')
const error = ref('')
const globalWrites = ref<boolean>()
const libraryWrites = ref<boolean>()
const resolvedLibraryName = ref('')
const lifetime = new AbortController()
onUnmounted(() => lifetime.abort())

const libraryId = computed(() => props.series?.libraryId ?? props.book?.libraryId ?? '')
const effectiveLibraryName = computed(() => props.libraryName || resolvedLibraryName.value || libraryId.value)
const effectiveTitle = computed(() =>
  props.displayTitle || props.series?.metadata.title || props.series?.name || props.book?.metadata.title || props.book?.name || '',
)
const fileCount = computed(() =>
  props.entity === 'books' ? (props.book ? 1 : 0) : (props.books?.length || props.series?.booksCount || 0),
)
const canDownloadArchive = computed(() => {
  if (!canDownload(currentUser.value)) return false
  return props.entity === 'series' ? fileCount.value > 0 : Boolean(props.book && !props.book.deleted)
})
const writeDisabledReason = computed(() => {
  if (globalWrites.value === false) return t('deleteWriteGlobalOff')
  if (globalWrites.value !== true) return t('deleteWriteGlobalUnknown')
  if (libraryWrites.value === false) return t('deleteWriteLibOff', { name: effectiveLibraryName.value })
  if (libraryWrites.value !== true) return t('deleteWriteGlobalUnknown')
  return ''
})

async function refreshWritePermissions() {
  try {
    const [settings, lib] = await Promise.all([
      readSettings(lifetime.signal),
      libraryId.value ? libraryDetails(libraryId.value, lifetime.signal) : Promise.resolve(undefined),
    ])
    if (lifetime.signal.aborted) return
    globalWrites.value = settings.allowFileWrites
    if (lib) {
      libraryWrites.value = lib.allowFileWrites
      resolvedLibraryName.value = lib.name
    }
  } catch {
    // Keep unknown state so destructive action remains safely disabled.
  }
}

function openEditor(focusTotal = false) {
  status.value = error.value = ''
  focusTotalBookCount.value = focusTotal
  drawerOpen.value = true
}

defineExpose({ openEditor })

function openCollectionModal() {
  status.value = error.value = ''
  collectionModalOpen.value = true
}

function openReadlistModal() {
  status.value = error.value = ''
  readlistModalOpen.value = true
}

function openDeleteDialog() {
  if (writeDisabledReason.value) return
  status.value = error.value = ''
  deleteDialogOpen.value = true
}

function onSaved(result: { metadataChanged: boolean; coverChanged: boolean }) {
  status.value = t('saved')
  if (result.coverChanged) emit('coverChanged', String(Date.now()))
  if (result.metadataChanged || result.coverChanged) emit('changed')
}

function onMembershipSaved() {
  status.value = t('saved')
  emit('changed')
}

async function downloadArchive(close: (restoreFocus?: boolean) => void) {
  if (downloading.value || !canDownloadArchive.value) return
  downloading.value = true
  error.value = ''
  try {
    const url = `/api/v1/${props.entity}/${encodeURIComponent(props.id)}/file`
    const response = await fetch(url, { credentials: 'same-origin', signal: lifetime.signal })
    if (!response.ok) throw new Error(`HTTP ${response.status}`)
    const blob = await response.blob()
    const disposition = response.headers.get('content-disposition') ?? ''
    const match = disposition.match(/filename\*=UTF-8''([^;]+)|filename="?([^";]+)"?/i)
    const fallback = props.entity === 'series' ? `${effectiveTitle.value || 'series'}.zip` : `${props.book?.name || 'book'}`
    const filename = match ? decodeURIComponent(match[1] || match[2]) : fallback
    const objectUrl = URL.createObjectURL(blob)
    const link = document.createElement('a')
    link.href = objectUrl
    link.download = filename
    document.body.append(link)
    link.click()
    link.remove()
    URL.revokeObjectURL(objectUrl)
    close(true)
  } catch (cause) {
    if (!lifetime.signal.aborted) error.value = describeApiError(cause)
  } finally {
    downloading.value = false
  }
}

async function mutate(action: 'analyze' | 'metadata/refresh') {
  if (pending.value) return
  status.value = error.value = ''
  pending.value = true
  try {
    await catalogAction(props.entity, props.id, action)
    status.value = t('queued')
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    pending.value = false
  }
}
</script>

<template>
  <div class="fr-admin">
    <ManagementMenu v-slot="{ close }" @opened="refreshWritePermissions">
      <div class="fr-menu-k">{{ t('menuGroupOrganize') }}</div>
      <button type="button" :disabled="pending" @click="openEditor(); close()">{{ t('editItem') }}</button>
      <button v-if="entity === 'series'" type="button" :disabled="pending" @click="openCollectionModal(); close()">{{ t('addToCollection') }}</button>
      <button type="button" :disabled="pending" @click="openReadlistModal(); close()">{{ t('addToList') }}</button>
      <button type="button" :disabled="pending" @click="mutate('analyze'); close(true)">{{ t('analyze') }}</button>
      <button type="button" :disabled="pending" @click="mutate('metadata/refresh'); close(true)">{{ t('refreshMetadata') }}</button>
      <hr>
      <div class="fr-menu-k">{{ t('menuGroupFiles') }}</div>
      <button v-if="canDownloadArchive" type="button" :disabled="downloading" @click="downloadArchive(close)">
        <span>{{ downloading ? t('preparingDownload') : (entity === 'series' ? t('seriesDownloadZip') : t('download')) }}</span>
        <small v-if="entity === 'series' ? downloadSize : book?.size">{{ entity === 'series' ? downloadSize : book?.size }}</small>
      </button>
      <button
        type="button"
        class="danger"
        :class="{ off: Boolean(writeDisabledReason) }"
        :disabled="Boolean(writeDisabledReason) || pending"
        :title="writeDisabledReason || undefined"
        @click="openDeleteDialog(); close()"
      >
        <span>{{ entity === 'series' ? t('deleteSeriesFiles') : t('deleteBookFile') }}</span>
        <small v-if="entity === 'series' && fileCount">{{ fileCount }} 个</small>
      </button>
      <p v-if="writeDisabledReason" class="fr-menu-reason">{{ writeDisabledReason }}</p>
    </ManagementMenu>
    <EditMetadataDrawer
      :open="drawerOpen"
      :entity="entity"
      :series="series"
      :book="book"
      :first-book="firstBook"
      :focus-total-book-count="focusTotalBookCount"
      @close="drawerOpen = false"
      @saved="onSaved"
    />
    <AddToCollectionModal
      v-if="entity === 'series'"
      :open="collectionModalOpen"
      :series-ids="[id]"
      @close="collectionModalOpen = false"
      @saved="onMembershipSaved"
    />
    <AddToReadlistModal
      :open="readlistModalOpen"
      :book-ids="entity === 'books' ? [id] : []"
      :series-ids="entity === 'series' ? [id] : []"
      @close="readlistModalOpen = false"
      @saved="onMembershipSaved"
    />
    <DeleteFilesDialog
      :open="deleteDialogOpen"
      :entity="entity"
      :id="id"
      :library-id="libraryId"
      :library-name="effectiveLibraryName"
      :display-title="effectiveTitle"
      :series="series"
      :book="book"
      :books="books"
      @close="deleteDialogOpen = false"
    />
    <p v-if="error" class="fr-message" role="alert">{{ error }}</p>
    <p v-if="status" class="fr-message" role="status">{{ status }}</p>
  </div>
</template>
