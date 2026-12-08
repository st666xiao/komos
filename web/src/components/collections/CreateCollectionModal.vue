<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { describeApiError } from '../../api/client'
import { createCollection, type Collection } from '../../api/collections'
import { displayTitles, type DisplayTitles } from '../../api/ext'
import { listSeries, type Series } from '../../api/series'
import { t } from '../../i18n'
import { seriesTitle } from '../../lib/catalog'
import { isDuplicateCollectionName } from '../../lib/collection-manage'

const props = defineProps<{
  open: boolean
  existingCollections: Collection[]
}>()

const emit = defineEmits<{
  close: []
  created: [collection: Collection]
}>()

const name = ref('')
const ordered = ref(false)
const filterText = ref('')
const series = ref<Series[]>([])
const titles = ref<DisplayTitles>({ books: {}, series: {} })
const selectedIds = ref<string[]>([])
const loading = ref(false)
const saving = ref(false)
const error = ref('')

let loadController: AbortController | undefined

const filteredSeries = computed(() => {
  const query = filterText.value.trim().toLowerCase()
  if (!query) return series.value
  return series.value.filter(item => {
    const label = seriesTitle(item, titles.value).toLowerCase()
    const metaTitle = item.metadata.title.toLowerCase()
    const rawName = item.name.toLowerCase()
    return label.includes(query) || metaTitle.includes(query) || rawName.includes(query)
  })
})

function abortLoad() {
  loadController?.abort()
  loadController = undefined
}

async function loadOptions() {
  abortLoad()
  const controller = new AbortController()
  loadController = controller
  loading.value = true
  error.value = ''
  try {
    const query = new URLSearchParams({
      unpaged: 'true',
      deleted: 'false',
      sort: 'metadata.titleSort,asc',
    })
    const [seriesPage, titleMap] = await Promise.all([
      listSeries(query, controller.signal),
      displayTitles(controller.signal).catch(() => ({ books: {}, series: {} })),
    ])
    if (controller.signal.aborted) return
    series.value = seriesPage.content
    titles.value = titleMap
  } catch (cause) {
    if (!controller.signal.aborted) error.value = describeApiError(cause)
  } finally {
    if (!controller.signal.aborted) loading.value = false
  }
}

function close() {
  if (saving.value) return
  emit('close')
}

async function submit() {
  if (saving.value) return
  const trimmed = name.value.trim()
  if (!trimmed) {
    error.value = t('collectionNameRequired')
    return
  }
  if (isDuplicateCollectionName(trimmed, props.existingCollections)) {
    error.value = t('collectionNameDuplicate')
    return
  }
  if (selectedIds.value.length === 0) {
    error.value = t('collectionCreateNeedSeries')
    return
  }

  saving.value = true
  error.value = ''
  try {
    const created = await createCollection({
      name: trimmed,
      ordered: ordered.value,
      seriesIds: [...selectedIds.value],
    })
    emit('created', created)
    emit('close')
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    saving.value = false
  }
}

function onKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape' && props.open) close()
}

watch(() => props.open, isOpen => {
  if (isOpen) {
    name.value = ''
    ordered.value = false
    filterText.value = ''
    selectedIds.value = []
    error.value = ''
    void loadOptions()
  } else {
    abortLoad()
  }
}, { immediate: true })

onMounted(() => window.addEventListener('keydown', onKeydown))
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKeydown)
  abortLoad()
})
</script>

<template>
  <Teleport to="body">
    <div v-if="open" class="g1b-modal-scrim" @click.self="close">
      <div
        class="pop wide"
        role="dialog"
        aria-modal="true"
        :aria-label="t('createCollection')"
      >
        <div class="pop-head">
          <h3>{{ t('createCollection') }}</h3>
          <button
            type="button"
            class="pop-close"
            :aria-label="t('editClose')"
            :disabled="saving"
            @click="close"
          >
            ×
          </button>
        </div>

        <form @submit.prevent="submit">
          <label class="pop-field">
            <span>{{ t('collectionName') }}</span>
            <input
              v-model="name"
              type="text"
              :disabled="saving"
              autocomplete="off"
            >
          </label>

          <div class="pop-field">
            <span>{{ t('collectionOrderMode') }}</span>
            <div class="g1b-seg" role="group" :aria-label="t('collectionOrderMode')">
              <button
                type="button"
                :aria-pressed="!ordered"
                :disabled="saving"
                @click="ordered = false"
              >
                {{ t('collectionSortByName') }}
              </button>
              <button
                type="button"
                :aria-pressed="ordered"
                :disabled="saving"
                @click="ordered = true"
              >
                {{ t('collectionSortManual') }}
              </button>
            </div>
          </div>

          <label class="pop-field">
            <span>{{ t('collectionFilterSeries') }}</span>
            <input
              v-model="filterText"
              type="search"
              :placeholder="t('collectionFilterSeries')"
              :disabled="saving"
            >
          </label>

          <p v-if="loading" class="meta" role="status">{{ t('collectionCreateLoading') }}</p>
          <div v-else class="pop-list">
            <label v-for="item in filteredSeries" :key="item.id" class="pop-item">
              <input
                v-model="selectedIds"
                type="checkbox"
                :value="item.id"
                :disabled="saving"
              >
              {{ seriesTitle(item, titles) }}
              <span class="meta">{{ t('bookCount', { count: item.booksCount }) }}</span>
            </label>
            <p v-if="!filteredSeries.length" class="meta">{{ t('collectionAddEmpty') }}</p>
          </div>

          <p v-if="error" class="pop-err" role="alert">{{ error }}</p>

          <div class="pop-actions">
            <button type="button" class="g1b-btn ghost" :disabled="saving" @click="close">
              {{ t('cancel') }}
            </button>
            <button type="submit" class="g1b-btn primary" :disabled="saving">
              {{ t('collectionCreateSubmit') }}
            </button>
          </div>
        </form>
      </div>
    </div>
  </Teleport>
</template>
