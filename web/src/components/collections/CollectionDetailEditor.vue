<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { RouterLink, useRouter } from 'vue-router'
import { describeApiError } from '../../api/client'
import {
  allCollectionSeries,
  deleteCollection,
  listAllCollections,
  updateCollection,
  type Collection,
} from '../../api/collections'
import type { DisplayTitles } from '../../api/ext'
import { listSeries, seriesThumbnail, type Series } from '../../api/series'
import CoverImage from '../catalog/CoverImage.vue'
import { t } from '../../i18n'
import { seriesRoute, seriesTitle } from '../../lib/catalog'
import {
  isDuplicateCollectionName,
  mergeUniqueIds,
  reorderList,
} from '../../lib/collection-manage'

const props = defineProps<{
  collection: Collection
  seriesList: Series[]
  total: number
  titles: DisplayTitles
  admin: boolean
}>()

const emit = defineEmits<{
  updated: []
  deleted: []
  editingChange: [boolean]
}>()

const router = useRouter()

const editing = ref(false)
watch(editing, value => emit('editingChange', value))
const mutating = ref(false)
const loadingMembers = ref(false)
const membersLoaded = ref(false)
const membersDisabled = computed(() => props.collection.filtered || mutating.value || !membersLoaded.value)
const actionError = ref('')

const localName = ref(props.collection.name)
const localOrdered = ref(props.collection.ordered)
const localSeriesIds = ref<string[]>([...props.collection.seriesIds])

const fullMembers = ref<Series[]>([])
const allCatalogSeries = ref<Series[]>([])
const allCollections = ref<Collection[]>([])

const showRenameForm = ref(false)
const renameInput = ref('')
const showDeleteConfirm = ref(false)
const addQuery = ref('')

const dragFromIndex = ref<number | null>(null)
const dragOverIndex = ref<number | null>(null)
const handleRefs = ref<Map<string, HTMLButtonElement>>(new Map())

let editLoadController: AbortController | undefined

function abortEditLoad() {
  editLoadController?.abort()
  editLoadController = undefined
}

function sortSeriesByName(items: readonly Series[]): Series[] {
  return [...items].sort((a, b) => {
    const left = a.metadata.titleSort || seriesTitle(a, props.titles)
    const right = b.metadata.titleSort || seriesTitle(b, props.titles)
    return left.localeCompare(right, 'zh-Hans-CN')
  })
}

function alignSeriesByIds(items: readonly Series[], ids: readonly string[]): Series[] {
  const byId = new Map(items.map(item => [item.id, item]))
  const ordered: Series[] = []
  const seen = new Set<string>()
  for (const id of ids) {
    const match = byId.get(id)
    if (match && !seen.has(id)) {
      seen.add(id)
      ordered.push(match)
    }
  }
  for (const item of items) {
    if (!seen.has(item.id)) ordered.push(item)
  }
  return ordered
}

const orderedDisplayList = computed(() => {
  const source = membersLoaded.value ? fullMembers.value : props.seriesList
  return localOrdered.value
    ? alignSeriesByIds(source, localSeriesIds.value)
    : sortSeriesByName(source)
})

const draftList = computed(() => orderedDisplayList.value)

const memberIdSet = computed(() => {
  const ids = new Set(localSeriesIds.value)
  for (const item of fullMembers.value) ids.add(item.id)
  return ids
})

const availableSeries = computed(() =>
  allCatalogSeries.value.filter(item => !memberIdSet.value.has(item.id)),
)

function setHandleRef(id: string, el: unknown) {
  if (el instanceof HTMLButtonElement) {
    handleRefs.value.set(id, el)
  } else {
    handleRefs.value.delete(id)
  }
}

watch(() => props.collection, (next, prev) => {
  localName.value = next.name
  localOrdered.value = next.ordered
  localSeriesIds.value = [...next.seriesIds]
  if (prev && next.id !== prev.id) {
    abortEditLoad()
    editing.value = false
    membersLoaded.value = false
    showRenameForm.value = false
    showDeleteConfirm.value = false
    actionError.value = ''
  }
}, { deep: true })

watch(() => props.seriesList, () => {
  if (!editing.value) membersLoaded.value = false
})

watch(() => props.admin, isAdmin => {
  if (!isAdmin && editing.value) {
    abortEditLoad()
    editing.value = false
    showRenameForm.value = false
    showDeleteConfirm.value = false
  }
})

onBeforeUnmount(() => abortEditLoad())

async function enterEditMode() {
  if (!props.admin || editing.value) return
  editing.value = true
  actionError.value = ''
  showRenameForm.value = false
  showDeleteConfirm.value = false
  addQuery.value = ''
  membersLoaded.value = false
  loadingMembers.value = true
  fullMembers.value = [...props.seriesList]

  abortEditLoad()
  const controller = new AbortController()
  editLoadController = controller

  try {
    const [membersRes, allSeriesRes, collectionsRes] = await Promise.all([
      allCollectionSeries(props.collection.id, controller.signal),
      listSeries(
        new URLSearchParams({ unpaged: 'true', deleted: 'false', sort: 'metadata.titleSort,asc' }),
        controller.signal,
      ).catch(() => null),
      listAllCollections(controller.signal).catch(() => null),
    ])
    if (controller.signal.aborted) return
    fullMembers.value = membersRes.content
    if (localSeriesIds.value.length === 0) {
      localSeriesIds.value = membersRes.content.map(item => item.id)
    }
    if (allSeriesRes) allCatalogSeries.value = allSeriesRes.content
    if (collectionsRes) allCollections.value = collectionsRes.content
    membersLoaded.value = true
  } catch (cause) {
    if (!controller.signal.aborted) {
      actionError.value = describeApiError(cause)
    }
  } finally {
    if (!controller.signal.aborted) loadingMembers.value = false
  }
}

function exitEditMode() {
  abortEditLoad()
  editing.value = false
  showRenameForm.value = false
  showDeleteConfirm.value = false
  actionError.value = ''
  emit('updated')
}

async function setOrdered(nextOrdered: boolean) {
  if (!props.admin || mutating.value || localOrdered.value === nextOrdered) return
  mutating.value = true
  actionError.value = ''
  try {
    await updateCollection(props.collection.id, { ordered: nextOrdered })
    localOrdered.value = nextOrdered
  } catch (cause) {
    actionError.value = describeApiError(cause)
  } finally {
    mutating.value = false
  }
}

function toggleRenameForm() {
  showDeleteConfirm.value = false
  actionError.value = ''
  showRenameForm.value = !showRenameForm.value
  if (showRenameForm.value) renameInput.value = localName.value
}

async function saveRename() {
  if (!props.admin || mutating.value) return
  const trimmed = renameInput.value.trim()
  if (!trimmed) {
    actionError.value = t('collectionNameRequired')
    return
  }
  if (!allCollections.value.length) {
    try {
      const res = await listAllCollections()
      allCollections.value = res.content
    } catch {
      // Fall back to empty list if unavailable; server still enforces uniqueness.
    }
  }
  if (isDuplicateCollectionName(trimmed, allCollections.value, props.collection.id)) {
    actionError.value = t('collectionNameDuplicate')
    return
  }
  mutating.value = true
  actionError.value = ''
  try {
    await updateCollection(props.collection.id, { name: trimmed })
    localName.value = trimmed
    allCollections.value = allCollections.value.map(item =>
      item.id === props.collection.id ? { ...item, name: trimmed } : item,
    )
    showRenameForm.value = false
  } catch (cause) {
    actionError.value = describeApiError(cause)
  } finally {
    mutating.value = false
  }
}

function toggleDeleteConfirm() {
  showRenameForm.value = false
  actionError.value = ''
  showDeleteConfirm.value = !showDeleteConfirm.value
}

async function confirmDelete() {
  if (!props.admin || mutating.value) return
  mutating.value = true
  actionError.value = ''
  try {
    await deleteCollection(props.collection.id)
    emit('deleted')
    await router.push({ name: 'collections' })
  } catch (cause) {
    actionError.value = describeApiError(cause)
  } finally {
    mutating.value = false
  }
}

async function persistReorder(nextList: Series[]) {
  if (!props.admin || membersDisabled.value) return
  const prevIds = [...localSeriesIds.value]
  const nextIds = nextList.map(item => item.id)
  localSeriesIds.value = nextIds
  mutating.value = true
  actionError.value = ''
  try {
    await updateCollection(props.collection.id, { ordered: true, seriesIds: nextIds })
    localOrdered.value = true
  } catch (cause) {
    localSeriesIds.value = prevIds
    actionError.value = describeApiError(cause)
  } finally {
    mutating.value = false
  }
}

function onDragStart(index: number, event: DragEvent) {
  if (!localOrdered.value || membersDisabled.value) {
    event.preventDefault()
    return
  }
  dragFromIndex.value = index
  if (event.dataTransfer) {
    event.dataTransfer.effectAllowed = 'move'
    event.dataTransfer.setData('text/plain', String(index))
  }
}

function onDragOver(index: number) {
  if (dragFromIndex.value === null) return
  dragOverIndex.value = index
}

function onDragLeave(index: number) {
  if (dragOverIndex.value === index) dragOverIndex.value = null
}

async function onDrop(toIndex: number, event: DragEvent) {
  const rawIndex = event.dataTransfer?.getData('text/plain')
  const fromIndex = dragFromIndex.value ?? (rawIndex !== undefined && rawIndex !== '' ? Number(rawIndex) : null)
  dragFromIndex.value = null
  dragOverIndex.value = null
  if (fromIndex === null || Number.isNaN(fromIndex) || fromIndex === toIndex || membersDisabled.value) return
  const reordered = reorderList(draftList.value, fromIndex, toIndex)
  await persistReorder(reordered)
}

function onDragEnd() {
  dragFromIndex.value = null
  dragOverIndex.value = null
}

async function moveMember(index: number, shift: -1 | 1) {
  if (!localOrdered.value || membersDisabled.value) return
  const target = index + shift
  if (target < 0 || target >= draftList.value.length) return
  const movedId = draftList.value[index]?.id
  const reordered = reorderList(draftList.value, index, target)
  await persistReorder(reordered)
  if (movedId) {
    await nextTick()
    handleRefs.value.get(movedId)?.focus()
  }
}

function onHandleKeydown(index: number, event: KeyboardEvent) {
  if (event.key === 'ArrowUp' || event.key === 'ArrowLeft') {
    event.preventDefault()
    void moveMember(index, -1)
  } else if (event.key === 'ArrowDown' || event.key === 'ArrowRight') {
    event.preventDefault()
    void moveMember(index, 1)
  }
}

async function removeMember(seriesId: string) {
  if (!props.admin || membersDisabled.value) return
  if (draftList.value.length <= 1) return

  const prevIds = [...localSeriesIds.value]
  const prevMembers = [...fullMembers.value]
  const nextMembers = fullMembers.value.filter(item => item.id !== seriesId)
  const nextIds = localOrdered.value
    ? draftList.value.filter(item => item.id !== seriesId).map(item => item.id)
    : localSeriesIds.value.filter(id => id !== seriesId)
  const resolvedIds = nextIds.length ? nextIds : nextMembers.map(item => item.id)

  fullMembers.value = nextMembers
  localSeriesIds.value = resolvedIds
  mutating.value = true
  actionError.value = ''
  try {
    await updateCollection(props.collection.id, { seriesIds: resolvedIds })
  } catch (cause) {
    fullMembers.value = prevMembers
    localSeriesIds.value = prevIds
    actionError.value = describeApiError(cause)
  } finally {
    mutating.value = false
  }
}

function findMatchingSeries(raw: string): Series | undefined {
  const query = raw.trim().toLowerCase()
  if (!query) return undefined
  const candidates = availableSeries.value
  const exact = candidates.find(item =>
    seriesTitle(item, props.titles).toLowerCase() === query
    || item.metadata.title.toLowerCase() === query
    || item.name.toLowerCase() === query,
  )
  if (exact) return exact
  const prefixes = candidates.filter(item =>
    seriesTitle(item, props.titles).toLowerCase().startsWith(query)
    || item.metadata.title.toLowerCase().startsWith(query)
    || item.name.toLowerCase().startsWith(query),
  )
  return prefixes.length === 1 ? prefixes[0] : undefined
}

async function addSeriesByInput() {
  if (!props.admin || membersDisabled.value) return
  const match = findMatchingSeries(addQuery.value)
  if (!match) {
    actionError.value = t('collectionAddEmpty')
    return
  }

  const baseIds = localSeriesIds.value.length
    ? localSeriesIds.value
    : draftList.value.map(item => item.id)
  const nextIds = mergeUniqueIds(baseIds, [match.id])

  mutating.value = true
  actionError.value = ''
  try {
    await updateCollection(props.collection.id, { seriesIds: nextIds })
    localSeriesIds.value = nextIds
    if (!fullMembers.value.some(item => item.id === match.id)) {
      fullMembers.value = [...fullMembers.value, match]
    }
    addQuery.value = ''
  } catch (cause) {
    actionError.value = describeApiError(cause)
  } finally {
    mutating.value = false
  }
}
</script>

<template>
  <section>
    <header class="c-head">
      <div>
        <span class="kicker">合集 · COLLECTION</span>
        <h1>{{ localName }}</h1>
        <p class="meta">
          {{ t(localOrdered ? 'collectionManualMeta' : 'collectionNameMeta', { count: editing ? orderedDisplayList.length : total }) }}
        </p>
      </div>

      <div class="c-tools">
        <slot v-if="!editing" name="filters" />
        <button
          v-if="admin && !editing"
          type="button"
          class="g1b-btn"
          @click="enterEditMode"
        >
          {{ t('triageEdit') }}
        </button>
        <template v-else-if="admin">
          <div class="g1b-seg" role="group" :aria-label="t('collectionOrderMode')">
            <button
              type="button"
              :aria-pressed="!localOrdered"
              :disabled="mutating || !membersLoaded"
              @click="setOrdered(false)"
            >
              {{ t('collectionSortByName') }}
            </button>
            <button
              type="button"
              :aria-pressed="localOrdered"
              :disabled="mutating || !membersLoaded"
              @click="setOrdered(true)"
            >
              {{ t('collectionSortManual') }}
            </button>
          </div>
          <button
            type="button"
            class="g1b-btn ghost"
            :aria-expanded="showRenameForm"
            :disabled="mutating"
            @click="toggleRenameForm"
          >
            {{ t('collectionRename') }}
          </button>
          <button
            type="button"
            class="g1b-btn danger"
            :aria-expanded="showDeleteConfirm"
            :disabled="mutating"
            @click="toggleDeleteConfirm"
          >
            {{ t('collectionDelete') }}
          </button>
          <button
            type="button"
            class="g1b-btn primary"
            :disabled="mutating"
            @click="exitEditMode"
          >
            {{ t('triageDone') }}
          </button>
        </template>
      </div>
    </header>

    <form v-if="admin && editing && showRenameForm" class="c-inline-form" @submit.prevent="saveRename">
      <label for="coll-rename-input">{{ t('collectionNewName') }}</label>
      <input
        id="coll-rename-input"
        v-model="renameInput"
        type="text"
        :disabled="mutating"
        autocomplete="off"
      >
      <button type="submit" class="g1b-btn primary" :disabled="mutating">
        {{ t('collectionSaveName') }}
      </button>
      <button type="button" class="g1b-btn ghost" :disabled="mutating" @click="showRenameForm = false">
        {{ t('cancel') }}
      </button>
    </form>

    <div v-if="admin && editing && showDeleteConfirm" class="c-inline-form" role="region" :aria-label="t('collectionDelete')">
      <span>{{ t('collectionDeletePrompt', { name: localName }) }}</span>
      <button type="button" class="g1b-btn danger" :disabled="mutating" @click="confirmDelete">
        {{ t('collectionConfirmDelete') }}
      </button>
      <button type="button" class="g1b-btn ghost" :disabled="mutating" @click="showDeleteConfirm = false">
        {{ t('cancel') }}
      </button>
    </div>

    <p v-if="admin && editing && loadingMembers" class="meta" role="status">{{ t('collectionCreateLoading') }}</p>
    <p v-if="actionError" class="pop-err" role="alert">{{ actionError }}</p>
    <p v-if="admin && editing && collection.filtered" class="meta">{{ t('restrictedListEdit') }}</p>
    <p v-else-if="admin && editing && membersLoaded && draftList.length <= 1" class="meta">
      {{ t('collectionKeepOne') }}
    </p>

    <div class="mgrid">
      <div
        v-for="(item, index) in orderedDisplayList"
        :key="item.id"
        class="m"
        :class="{
          drag: dragFromIndex === index,
          drop: dragOverIndex === index && dragFromIndex !== index,
        }"
        @dragover.prevent="onDragOver(index)"
        @dragleave="onDragLeave(index)"
        @drop.prevent="onDrop(index, $event)"
      >
        <button
          v-if="admin && editing && localOrdered"
          :ref="el => setHandleRef(item.id, el)"
          type="button"
          class="handle"
          :draggable="!membersDisabled"
          :aria-label="t('collectionDragHandle', { title: seriesTitle(item, titles) })"
          :disabled="membersDisabled"
          @dragstart="onDragStart(index, $event)"
          @dragend="onDragEnd"
          @keydown="onHandleKeydown(index, $event)"
        >
          ⋮⋮
        </button>

        <button
          v-if="admin && editing"
          type="button"
          class="rm"
          :aria-label="t('collectionRemoveMember', { title: seriesTitle(item, titles) })"
          :title="draftList.length <= 1 ? t('collectionKeepOne') : t('collectionRemoveMember', { title: seriesTitle(item, titles) })"
          :disabled="draftList.length <= 1 || membersDisabled"
          @click="removeMember(item.id)"
        >
          ×
        </button>

        <RouterLink class="m-link series-card" :to="seriesRoute(item.id)">
          <CoverImage
            class="m-cov"
            :src="item.booksCount ? seriesThumbnail(item.id) : undefined"
          />
          <span class="t">
            <template v-if="localOrdered">{{ index + 1 }}. </template>{{ seriesTitle(item, titles) }}
          </span>
        </RouterLink>
      </div>
    </div>

    <form v-if="admin && editing" class="addbar" @submit.prevent="addSeriesByInput">
      <label for="coll-add-series">{{ t('collectionAddLabel') }}</label>
      <input
        id="coll-add-series"
        v-model="addQuery"
        type="text"
        :placeholder="t('collectionAddPlaceholder')"
        list="coll-add-suggestions"
        :disabled="membersDisabled"
        autocomplete="off"
      >
      <datalist id="coll-add-suggestions">
        <option
          v-for="item in availableSeries"
          :key="item.id"
          :value="seriesTitle(item, titles)"
        />
      </datalist>
      <button
        type="submit"
        class="g1b-btn ghost"
        :disabled="membersDisabled || !addQuery.trim()"
      >
        {{ t('includeBookInList') }}
      </button>
    </form>
  </section>
</template>
