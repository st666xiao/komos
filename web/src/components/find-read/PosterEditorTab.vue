<script lang="ts">
export interface UploadPosterItem {
  key: string
  file: File
  previewUrl: string
}

export interface PosterDraft {
  selectedKey: string
  uploadQueue: UploadPosterItem[]
  deleteIds: string[]
  pickedPage: number | null
}
</script>

<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { pageThumbnail, type Book } from '../../api/books'
import { COVER_UPLOAD_LIMIT_BYTES, thumbnailImageUrl, type CatalogThumbnail } from '../../api/catalogManagement'
import { t } from '../../i18n'

const props = defineProps<{
  entity: 'series' | 'books'
  entityId: string
  sourceBook?: Book
  oneshot?: boolean
  thumbnails: CatalogThumbnail[]
  loading: boolean
  loadError: string
  modelValue: PosterDraft
}>()

const emit = defineEmits<{
  'update:modelValue': [value: PosterDraft]
  'error': [message: string]
}>()

const visiblePages = ref<Set<number>>(new Set())
const pickerGrid = ref<HTMLElement>()
let observer: IntersectionObserver | undefined
let uploadCounter = 0

const imagePagesCount = computed(() => {
  if (props.oneshot || !props.sourceBook) return 0
  const { media } = props.sourceBook
  if (media.status !== 'READY') return 0
  if (media.mediaProfile === 'EPUB' && !media.epubDivinaCompatible) return 0
  return media.pagesCount ?? 0
})

const pickedPagePreviewUrl = computed(() => {
  if (!props.sourceBook || props.modelValue.pickedPage === null) return ''
  return pageThumbnail(props.sourceBook.id, props.modelValue.pickedPage)
})

function sourceLabel(type: string) {
  if (type === 'SIDECAR') return t('editPosterSidecar')
  if (type === 'GENERATED') return t('editPosterGenerated')
  return t('editPosterUploaded')
}

function isDeleting(id: string) {
  return props.modelValue.deleteIds.includes(id)
}

function defaultFallbackKey(excludeId?: string) {
  const original = props.thumbnails.find(item => item.selected && item.id !== excludeId && !isDeleting(item.id))
  if (original) return `existing:${original.id}`
  const firstActive = props.thumbnails.find(item => item.id !== excludeId && !isDeleting(item.id))
  if (firstActive) return `existing:${firstActive.id}`
  if (props.modelValue.uploadQueue.length) return props.modelValue.uploadQueue[0].key
  return ''
}

function selectKey(key: string) {
  emit('update:modelValue', {
    ...props.modelValue,
    selectedKey: key,
  })
}

function toggleDeleteExisting(thumb: CatalogThumbnail) {
  const deleting = isDeleting(thumb.id)
  const deleteIds = deleting
    ? props.modelValue.deleteIds.filter(id => id !== thumb.id)
    : [...props.modelValue.deleteIds, thumb.id]
  let selectedKey = props.modelValue.selectedKey
  if (!deleting && selectedKey === `existing:${thumb.id}`) {
    selectedKey = ''
  }
  emit('update:modelValue', {
    ...props.modelValue,
    deleteIds,
    selectedKey,
  })
}

function onFileChange(event: Event) {
  const input = event.target as HTMLInputElement
  const files = Array.from(input.files ?? [])
  input.value = ''
  if (!files.length) return
  const nextQueue = [...props.modelValue.uploadQueue]
  let selectedKey = props.modelValue.selectedKey
  let hadOversize = false
  for (const file of files) {
    if (file.size > COVER_UPLOAD_LIMIT_BYTES) {
      hadOversize = true
      continue
    }
    uploadCounter += 1
    const key = `upload:${uploadCounter}`
    nextQueue.push({
      key,
      file,
      previewUrl: URL.createObjectURL(file),
    })
    selectedKey = key
  }
  emit('error', hadOversize ? t('coverTooLarge') : '')
  if (nextQueue.length !== props.modelValue.uploadQueue.length) {
    emit('update:modelValue', {
      ...props.modelValue,
      uploadQueue: nextQueue,
      selectedKey,
    })
  }
}

function removeQueuedUpload(key: string) {
  const target = props.modelValue.uploadQueue.find(item => item.key === key)
  if (target) URL.revokeObjectURL(target.previewUrl)
  const uploadQueue = props.modelValue.uploadQueue.filter(item => item.key !== key)
  let selectedKey = props.modelValue.selectedKey
  if (selectedKey === key) {
    selectedKey = uploadQueue[0]?.key ?? defaultFallbackKey()
  }
  emit('update:modelValue', {
    ...props.modelValue,
    uploadQueue,
    selectedKey,
  })
}

function pickPage(page: number) {
  emit('update:modelValue', {
    ...props.modelValue,
    pickedPage: page,
    selectedKey: `page:${page}`,
  })
}

function clearPickedPage() {
  let selectedKey = props.modelValue.selectedKey
  if (selectedKey.startsWith('page:')) {
    selectedKey = defaultFallbackKey()
  }
  emit('update:modelValue', {
    ...props.modelValue,
    pickedPage: null,
    selectedKey,
  })
}

function setupObserver() {
  observer?.disconnect()
  if (!pickerGrid.value || !imagePagesCount.value) return
  if (typeof IntersectionObserver === 'undefined') {
    visiblePages.value = new Set(Array.from({ length: imagePagesCount.value }, (_, idx) => idx + 1))
    return
  }
  observer = new IntersectionObserver(
    entries => {
      let changed = false
      const next = new Set(visiblePages.value)
      for (const entry of entries) {
        if (!entry.isIntersecting) continue
        const page = Number((entry.target as HTMLElement).dataset.page)
        if (page > 0 && !next.has(page)) {
          next.add(page)
          changed = true
        }
        observer?.unobserve(entry.target)
      }
      if (changed) visiblePages.value = next
    },
    { rootMargin: '60px' },
  )
  for (const tile of pickerGrid.value.querySelectorAll<HTMLElement>('[data-page]')) {
    observer.observe(tile)
  }
}

watch(imagePagesCount, async () => {
  visiblePages.value = new Set()
  await nextTick()
  setupObserver()
})

onMounted(() => {
  void nextTick().then(setupObserver)
})

onUnmounted(() => {
  observer?.disconnect()
})
</script>

<template>
  <div>
    <p class="ed-hint">
      {{ oneshot ? t('editPosterHintOneshot') : entity === 'series' ? t('editPosterHintSeries') : t('editPosterHintBook') }}
    </p>
    <p v-if="loadError" class="ed-err" role="alert">{{ loadError }}</p>
    <p v-else-if="loading" class="meta">{{ t('loading') }}</p>

    <div v-if="!oneshot" class="ed-posters">
      <div
        v-for="item in thumbnails"
        :key="item.id"
        class="ed-poster"
        :class="{ on: modelValue.selectedKey === `existing:${item.id}`, deleting: isDeleting(item.id) }"
      >
        <span v-if="modelValue.selectedKey === `existing:${item.id}`" class="ed-poster-badge">{{ t('editPosterCurrent') }}</span>
        <button
          v-if="item.type === 'USER_UPLOADED'"
          type="button"
          class="ed-poster-del"
          :aria-label="isDeleting(item.id) ? t('editUndoDelete') : t('editDeleteUploadAria')"
          :title="isDeleting(item.id) ? t('editUndoDelete') : t('editDeleteUploadAria')"
          @click="toggleDeleteExisting(item)"
        >{{ isDeleting(item.id) ? '↺' : '×' }}</button>
        <button
          type="button"
          class="ed-poster-btn"
          @click="isDeleting(item.id) ? toggleDeleteExisting(item) : selectKey(`existing:${item.id}`)"
        >
          <img class="ed-poster-img" :src="thumbnailImageUrl(entity, entityId, item.id)" :alt="sourceLabel(item.type)" loading="lazy">
          <span class="ed-poster-src">{{ isDeleting(item.id) ? t('editMarkedDelete') : sourceLabel(item.type) }}</span>
        </button>
      </div>

      <div
        v-for="item in modelValue.uploadQueue"
        :key="item.key"
        class="ed-poster"
        :class="{ on: modelValue.selectedKey === item.key }"
      >
        <span v-if="modelValue.selectedKey === item.key" class="ed-poster-badge">{{ t('editPosterCurrent') }}</span>
        <button
          type="button"
          class="ed-poster-del"
          :aria-label="t('editDeleteUploadAria')"
          @click="removeQueuedUpload(item.key)"
        >×</button>
        <button type="button" class="ed-poster-btn" @click="selectKey(item.key)">
          <img class="ed-poster-img" :src="item.previewUrl" :alt="item.file.name">
          <span class="ed-poster-src">{{ t('editPosterPendingUpload') }}</span>
        </button>
      </div>

      <div
        v-if="modelValue.pickedPage !== null && pickedPagePreviewUrl"
        class="ed-poster"
        :class="{ on: modelValue.selectedKey === `page:${modelValue.pickedPage}` }"
      >
        <span v-if="modelValue.selectedKey === `page:${modelValue.pickedPage}`" class="ed-poster-badge">{{ t('editPosterCurrent') }}</span>
        <button
          type="button"
          class="ed-poster-del"
          :aria-label="t('editDeleteUploadAria')"
          @click="clearPickedPage"
        >×</button>
        <button type="button" class="ed-poster-btn" @click="selectKey(`page:${modelValue.pickedPage}`)">
          <img class="ed-poster-img" :src="pickedPagePreviewUrl" :alt="t('editPosterPageSrc', { page: modelValue.pickedPage })">
          <span class="ed-poster-src">{{ t('editPosterPageSrc', { page: modelValue.pickedPage }) }}</span>
        </button>
      </div>

      <div class="ed-poster">
        <label class="ed-poster-up">
          <span>＋</span>
          <input type="file" accept="image/*" :aria-label="t('editUploadCoverAria')" @change="onFileChange">
        </label>
        <span class="ed-poster-src">{{ t('editPosterUploadBtn') }}</span>
      </div>
    </div>

    <template v-if="imagePagesCount > 0 && sourceBook">
      <h3 class="ed-subhead">{{ t('editPickPageHeading') }}</h3>
      <p class="meta">{{ t('editPickPageHint') }}</p>
      <div ref="pickerGrid" class="ed-pages-pick">
        <button
          v-for="page in imagePagesCount"
          :key="page"
          type="button"
          class="ed-page-tile"
          :class="{ sel: modelValue.pickedPage === page && modelValue.selectedKey === `page:${page}` }"
          :data-page="page"
          :aria-label="t('editPickPageAria', { page })"
          @click="pickPage(page)"
        >
          <img
            v-if="visiblePages.has(page)"
            :src="pageThumbnail(sourceBook.id, page)"
            :alt="t('pageLabel', { page })"
            loading="lazy"
          >
          <span class="ed-page-num">P{{ page }}</span>
        </button>
      </div>
    </template>
  </div>
</template>
