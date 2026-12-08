<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { describeApiError } from '../../api/client'
import {
  createCollection,
  getCollection,
  listAllCollections,
  updateCollection,
  type Collection,
} from '../../api/collections'
import { t } from '../../i18n'
import { isDuplicateCollectionName, mergeUniqueIds } from '../../lib/collection-manage'

const props = defineProps<{
  open: boolean
  seriesIds: string[]
}>()

const emit = defineEmits<{
  close: []
  saved: []
}>()

const collections = ref<Collection[]>([])
const selectedIds = ref<string[]>([])
const initialCheckedIds = ref<Set<string>>(new Set())
const newName = ref('')
const loading = ref(false)
const saving = ref(false)
const error = ref('')

let loadController: AbortController | undefined

function abortLoad() {
  loadController?.abort()
  loadController = undefined
}

async function loadCollections() {
  abortLoad()
  const controller = new AbortController()
  loadController = controller
  loading.value = true
  error.value = ''
  try {
    const res = await listAllCollections(controller.signal)
    if (controller.signal.aborted) return
    collections.value = res.content
    const prechecked = res.content
      .filter(coll => props.seriesIds.length > 0 && props.seriesIds.every(sid => coll.seriesIds.includes(sid)))
      .map(coll => coll.id)
    selectedIds.value = prechecked
    initialCheckedIds.value = new Set(prechecked)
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

async function createAndAdd() {
  if (saving.value) return
  const trimmed = newName.value.trim()
  if (!trimmed) {
    error.value = t('collectionNameRequired')
    return
  }
  if (isDuplicateCollectionName(trimmed, collections.value)) {
    error.value = t('collectionNameDuplicate')
    return
  }
  if (props.seriesIds.length === 0) {
    error.value = t('collectionCreateNeedSeries')
    return
  }

  saving.value = true
  error.value = ''
  try {
    await createCollection({
      name: trimmed,
      ordered: false,
      seriesIds: mergeUniqueIds([], props.seriesIds),
    })
    emit('saved')
    emit('close')
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    saving.value = false
  }
}

async function submit() {
  if (saving.value) return
  if (selectedIds.value.length === 0) {
    error.value = t('selectAtLeastOneCollection')
    return
  }

  const targets = selectedIds.value.filter(id => !initialCheckedIds.value.has(id))
  if (targets.length === 0) {
    emit('saved')
    emit('close')
    return
  }

  saving.value = true
  error.value = ''
  try {
    for (const id of targets) {
      const latest = await getCollection(id)
      const merged = mergeUniqueIds(latest.seriesIds, props.seriesIds)
      await updateCollection(id, { seriesIds: merged })
    }
    emit('saved')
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
    newName.value = ''
    selectedIds.value = []
    initialCheckedIds.value = new Set()
    error.value = ''
    void loadCollections()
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
        class="pop"
        role="dialog"
        aria-modal="true"
        :aria-label="t('addToCollection')"
      >
        <div class="pop-head">
          <h3>{{ t('addToCollection') }}</h3>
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

        <p v-if="loading" class="meta" role="status">{{ t('loading') }}</p>
        <div v-else class="pop-list">
          <label v-for="coll in collections" :key="coll.id" class="pop-item">
            <input
              v-model="selectedIds"
              type="checkbox"
              :value="coll.id"
              :disabled="saving"
            >
            {{ coll.name }}
            <span class="meta">{{ coll.seriesIds.length }}</span>
          </label>
        </div>

        <div class="newc">
          <input
            v-model="newName"
            type="text"
            :placeholder="t('newCollectionPlaceholder')"
            :disabled="saving"
            autocomplete="off"
            @keydown.enter.prevent="createAndAdd"
          >
          <button
            type="button"
            class="g1b-btn ghost"
            :disabled="saving"
            @click="createAndAdd"
          >
            {{ t('createAndAdd') }}
          </button>
        </div>

        <p v-if="error" class="pop-err" role="alert">{{ error }}</p>

        <div class="pop-actions">
          <button type="button" class="g1b-btn ghost" :disabled="saving" @click="close">
            {{ t('cancel') }}
          </button>
          <button type="button" class="g1b-btn primary" :disabled="saving" @click="submit">
            {{ t('addToCollectionCount', { count: seriesIds.length }) }}
          </button>
        </div>
      </div>
    </div>
  </Teleport>
</template>
