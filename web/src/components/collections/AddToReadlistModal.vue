<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { listSeriesBooks } from '../../api/books'
import { describeApiError } from '../../api/client'
import {
  appendBooksToReadlist,
  createReadlist,
  getReadlist,
  listReadlists,
  type ReadList,
} from '../../api/readlists'
import { t } from '../../i18n'
import { mergeUniqueIds } from '../../lib/collection-manage'

const props = defineProps<{
  open: boolean
  bookIds: string[]
  seriesIds?: string[]
}>()

const emit = defineEmits<{
  close: []
  saved: []
}>()

const readlists = ref<ReadList[]>([])
const selectedIds = ref<string[]>([])
const resolvedIds = ref<string[]>([])
const newName = ref('')
const loading = ref(false)
const saving = ref(false)
const error = ref('')

let loadController: AbortController | undefined

function abortLoad() {
  loadController?.abort()
  loadController = undefined
}

async function resolveTargetBookIds(signal: AbortSignal): Promise<string[]> {
  if (props.bookIds.length > 0) {
    return mergeUniqueIds([], props.bookIds)
  }
  const sids = props.seriesIds ?? []
  if (sids.length === 0) return []
  const query = new URLSearchParams({
    unpaged: 'true',
    deleted: 'false',
    sort: 'metadata.numberSort,asc',
  })
  const collected: string[] = []
  for (const sid of sids) {
    if (signal.aborted) return []
    const page = await listSeriesBooks(sid, query, signal)
    for (const book of page.content) collected.push(book.id)
  }
  return mergeUniqueIds([], collected)
}

async function loadData() {
  abortLoad()
  const controller = new AbortController()
  loadController = controller
  loading.value = true
  error.value = ''
  try {
    const [listsPage, targetBookIds] = await Promise.all([
      listReadlists(new URLSearchParams({ unpaged: 'true' }), controller.signal),
      resolveTargetBookIds(controller.signal),
    ])
    if (controller.signal.aborted) return
    readlists.value = listsPage.content.filter(list => !list.filtered)
    resolvedIds.value = targetBookIds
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
  if (saving.value || loading.value) return
  const trimmed = newName.value.trim()
  if (!trimmed) {
    error.value = t('selectAtLeastOneReadlist')
    return
  }

  saving.value = true
  error.value = ''
  try {
    await createReadlist({
      name: trimmed,
      ordered: true,
      bookIds: [...resolvedIds.value],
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
  if (saving.value || loading.value) return
  if (selectedIds.value.length === 0) {
    error.value = t('selectAtLeastOneReadlist')
    return
  }

  saving.value = true
  error.value = ''
  try {
    for (const id of selectedIds.value) {
      const latest = await getReadlist(id)
      await appendBooksToReadlist(latest, resolvedIds.value)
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
    resolvedIds.value = []
    error.value = ''
    void loadData()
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
        :aria-label="t('addToList')"
      >
        <div class="pop-head">
          <h3>{{ t('addToList') }}</h3>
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
          <label v-for="list in readlists" :key="list.id" class="pop-item">
            <input
              v-model="selectedIds"
              type="checkbox"
              :value="list.id"
              :disabled="saving"
            >
            {{ list.name }}
            <span class="meta">{{ t('bookCount', { count: list.bookIds.length }) }}</span>
          </label>
        </div>

        <div class="newc">
          <input
            v-model="newName"
            type="text"
            :placeholder="t('newReadlistPlaceholder')"
            :disabled="saving || loading"
            autocomplete="off"
            @keydown.enter.prevent="createAndAdd"
          >
          <button
            type="button"
            class="g1b-btn ghost"
            :disabled="saving || loading"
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
          <button type="button" class="g1b-btn primary" :disabled="saving || loading" @click="submit">
            {{ t('addToList') }}
          </button>
        </div>
      </div>
    </div>
  </Teleport>
</template>
