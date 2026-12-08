<script setup lang="ts">
import { computed, onUnmounted, reactive, ref, watch } from 'vue'
import { bookThumbnail, type Book } from '../../api/books'
import {
  editBooksMetadataBatch,
  editMetadata,
  listAuthorNames,
  listReferential,
} from '../../api/catalogManagement'
import { describeApiError } from '../../api/client'
import { seriesThumbnail, type Series } from '../../api/series'
import { t } from '../../i18n'
import {
  buildBookBulkPatches,
  buildSeriesBulkPatches,
  countBulkBookChanges,
  countBulkSeriesChanges,
  createBulkBookDraft,
  createBulkSeriesDraft,
  validateBulkBookDraft,
  validateBulkSeriesDraft,
  type BulkBookDraft,
  type BulkSeriesDraft,
  type BulkSetMode,
  type PerBookBasicRow,
} from '../../lib/bulk-metadata'
import { AUTHOR_ROLES, READING_DIRECTIONS, SERIES_STATUSES } from '../../lib/metadata-editor'
import CoverImage from '../catalog/CoverImage.vue'
import TagChipInput from './TagChipInput.vue'

const props = defineProps<{
  open: boolean
  entity: 'series' | 'books'
  seriesList?: Series[]
  books?: Book[]
}>()

const emit = defineEmits<{
  close: []
  saved: []
}>()

type SeriesBulkTab = 'basic' | 'tags' | 'sharing'
type BookBulkTab = 'authors' | 'tags' | 'basic'
type AnyTab = SeriesBulkTab | BookBulkTab

const activeTab = ref<AnyTab>('basic')
const triedSave = ref(false)
const saving = ref(false)
const saveError = ref('')
const confirmDiscard = ref(false)

const seriesDraft = reactive<BulkSeriesDraft>(createBulkSeriesDraft([]))
const bookDraft = reactive<BulkBookDraft>(createBulkBookDraft([]))

const availableTags = ref<string[]>([])
const availableGenres = ref<string[]>([])
const availableSharingLabels = ref<string[]>([])
const availableAuthors = ref<string[]>([])

let loadAbort: AbortController | undefined
let prevBodyOverflow = ''

const statusLabels: Record<string, string> = {
  ENDED: t('editStatusEnded'),
  ONGOING: t('editStatusOngoing'),
  ABANDONED: t('editStatusAbandoned'),
  HIATUS: t('editStatusHiatus'),
}

const directionLabels: Record<string, string> = {
  LEFT_TO_RIGHT: t('editDirLtr'),
  RIGHT_TO_LEFT: t('editDirRtl'),
  VERTICAL: t('editDirVertical'),
  WEBTOON: t('editDirWebtoon'),
}

const roleLabels: Record<string, string> = {
  writer: t('editRoleWriter'),
  penciller: t('editRolePenciller'),
  inker: t('editRoleInker'),
  colorist: t('editRoleColorist'),
  letterer: t('editRoleLetterer'),
  cover: t('editRoleCover'),
  editor: t('editRoleEditor'),
  translator: t('editRoleTranslator'),
}

const seriesItems = computed(() => props.seriesList ?? [])
const bookItems = computed(() => props.books ?? [])

const drawerTitle = computed(() =>
  props.entity === 'series'
    ? t('bulkEditSeriesTitle', { count: seriesItems.value.length })
    : t('bulkEditBooksTitle', { count: bookItems.value.length }),
)

const headerThumb = computed(() => {
  if (props.entity === 'series') {
    const first = seriesItems.value[0]
    return first ? seriesThumbnail(first.id) : undefined
  }
  const first = bookItems.value[0]
  return first ? bookThumbnail(first.id) : undefined
})

const headerSummary = computed(() => {
  const names = props.entity === 'series'
    ? seriesItems.value.map(s => s.metadata.title || s.name)
    : bookItems.value.map(b => b.metadata.title || b.name)
  if (!names.length) return ''
  const preview = names.slice(0, 3).join(' · ')
  return names.length > 3 ? `${preview} …` : preview
})

const allAuthorRoles = computed(() => {
  const known = new Set<string>(AUTHOR_ROLES)
  for (const author of bookDraft.authors) {
    if (author.role && !known.has(author.role)) known.add(author.role)
  }
  return Array.from(known)
})

const orderedBookRows = computed<PerBookBasicRow[]>(() =>
  bookItems.value.map(b => bookDraft.perBook[b.id]).filter((row): row is PerBookBasicRow => Boolean(row)),
)

const tabs = computed<{ id: AnyTab; label: string }[]>(() => {
  if (props.entity === 'series') {
    return [
      { id: 'basic', label: t('editTabBasic') },
      { id: 'tags', label: t('editTabTagsGenres') },
      { id: 'sharing', label: t('editTabSharing') },
    ]
  }
  return [
    { id: 'authors', label: t('editTabAuthors') },
    { id: 'tags', label: t('editTabTags') },
    { id: 'basic', label: t('bulkTabBasicEach') },
  ]
})

const seriesChanges = computed(() => countBulkSeriesChanges(seriesDraft))
const bookChanges = computed(() => countBulkBookChanges(bookDraft))

const totalChangeCount = computed(() =>
  props.entity === 'series' ? seriesChanges.value.totalCount : bookChanges.value.totalCount,
)

const hasUnsavedChanges = computed(() => totalChangeCount.value > 0)

const validationErrors = computed<Record<string, string>>(() => {
  if (!triedSave.value) return {}
  return props.entity === 'series' ? validateBulkSeriesDraft(seriesDraft) : validateBulkBookDraft(bookDraft)
})

function tabBadge(tabId: AnyTab): string {
  const counts: Record<string, number> =
    props.entity === 'series' ? seriesChanges.value.tabCounts : bookChanges.value.tabCounts
  const count = counts[tabId] ?? 0
  return count > 0 ? String(count) : ''
}

function resetState() {
  loadAbort?.abort()
  activeTab.value = props.entity === 'series' ? 'basic' : 'authors'
  triedSave.value = false
  saving.value = false
  saveError.value = ''
  confirmDiscard.value = false

  if (props.entity === 'series') {
    Object.assign(seriesDraft, createBulkSeriesDraft(seriesItems.value))
  } else {
    Object.assign(bookDraft, createBulkBookDraft(bookItems.value))
  }
}

async function loadAuxiliary() {
  loadAbort?.abort()
  loadAbort = new AbortController()
  const { signal } = loadAbort

  void listReferential('tags', signal).then(rows => { availableTags.value = rows }).catch(() => {})
  if (props.entity === 'series') {
    void listReferential('genres', signal).then(rows => { availableGenres.value = rows }).catch(() => {})
    void listReferential('sharing-labels', signal).then(rows => { availableSharingLabels.value = rows }).catch(() => {})
  } else {
    void listAuthorNames(signal).then(rows => { availableAuthors.value = rows }).catch(() => {})
  }
}

function requestClose() {
  if (saving.value) return
  if (hasUnsavedChanges.value) {
    confirmDiscard.value = true
    return
  }
  emit('close')
}

function forceDiscard() {
  confirmDiscard.value = false
  emit('close')
}

function onKeydown(event: KeyboardEvent) {
  if (!props.open || event.key !== 'Escape') return
  event.preventDefault()
  event.stopPropagation()
  requestClose()
}

function findFirstErrorTab(errors: Record<string, string>): AnyTab | undefined {
  const keys = Object.keys(errors)
  if (!keys.length) return undefined
  if (props.entity === 'series') return 'basic'
  if (keys.some(k => k.startsWith('authors.'))) return 'authors'
  return 'basic'
}

async function save() {
  if (saving.value) return
  triedSave.value = true
  saveError.value = ''

  const errors = props.entity === 'series'
    ? validateBulkSeriesDraft(seriesDraft)
    : validateBulkBookDraft(bookDraft)
  if (Object.keys(errors).length > 0) {
    const firstTab = findFirstErrorTab(errors)
    if (firstTab) activeTab.value = firstTab
    return
  }

  if (props.entity === 'series') {
    const patches = buildSeriesBulkPatches(seriesItems.value, seriesDraft).filter(
      item => Object.keys(item.patch).length > 0,
    )
    if (!patches.length) {
      emit('close')
      return
    }
    saving.value = true
    try {
      for (const item of patches) {
        await editMetadata('series', item.id, item.patch)
      }
      emit('saved')
      emit('close')
    } catch (err) {
      saveError.value = describeApiError(err)
    } finally {
      saving.value = false
    }
    return
  }

  const patches = buildBookBulkPatches(bookItems.value, bookDraft)
  if (!Object.keys(patches).length) {
    emit('close')
    return
  }
  saving.value = true
  try {
    await editBooksMetadataBatch(patches)
    emit('saved')
    emit('close')
  } catch (err) {
    saveError.value = describeApiError(err)
  } finally {
    saving.value = false
  }
}

watch(
  () => props.open,
  opened => {
    if (opened) {
      prevBodyOverflow = document.body.style.overflow
      document.body.style.overflow = 'hidden'
      window.addEventListener('keydown', onKeydown)
      resetState()
      void loadAuxiliary()
    } else {
      window.removeEventListener('keydown', onKeydown)
      document.body.style.overflow = prevBodyOverflow
      loadAbort?.abort()
    }
  },
  { immediate: true },
)

onUnmounted(() => {
  window.removeEventListener('keydown', onKeydown)
  if (props.open) document.body.style.overflow = prevBodyOverflow
  loadAbort?.abort()
})

function setSeriesTagMode(field: 'genres' | 'tags' | 'sharingLabels', mode: BulkSetMode) {
  if (field === 'genres') {
    seriesDraft.genresMode = mode
    if (mode === 'replace') {
      seriesDraft.genresTouched = true
      seriesDraft.genresLock = true
    } else if (seriesDraft.genres.length === 0) {
      seriesDraft.genresTouched = false
    }
  } else if (field === 'tags') {
    seriesDraft.tagsMode = mode
    if (mode === 'replace') {
      seriesDraft.tagsTouched = true
      seriesDraft.tagsLock = true
    } else if (seriesDraft.tags.length === 0) {
      seriesDraft.tagsTouched = false
    }
  } else {
    seriesDraft.sharingLabelsMode = mode
    if (mode === 'replace') {
      seriesDraft.sharingLabelsTouched = true
      seriesDraft.sharingLabelsLock = true
    } else if (seriesDraft.sharingLabels.length === 0) {
      seriesDraft.sharingLabelsTouched = false
    }
  }
}

function onSeriesTagUpdate(field: 'genres' | 'tags' | 'sharingLabels', value: string[]) {
  if (field === 'genres') {
    seriesDraft.genres = value
    seriesDraft.genresTouched = value.length > 0 || seriesDraft.genresMode === 'replace'
    if (seriesDraft.genresTouched) seriesDraft.genresLock = true
  } else if (field === 'tags') {
    seriesDraft.tags = value
    seriesDraft.tagsTouched = value.length > 0 || seriesDraft.tagsMode === 'replace'
    if (seriesDraft.tagsTouched) seriesDraft.tagsLock = true
  } else {
    seriesDraft.sharingLabels = value
    seriesDraft.sharingLabelsTouched = value.length > 0 || seriesDraft.sharingLabelsMode === 'replace'
    if (seriesDraft.sharingLabelsTouched) seriesDraft.sharingLabelsLock = true
  }
}

function toggleSeriesScalarLock(field: 'status' | 'readingDirection' | 'publisher' | 'language' | 'ageRating') {
  if (field === 'status') {
    seriesDraft.statusLock = !seriesDraft.statusLock
    if (seriesDraft.status) seriesDraft.statusTouched = true
  } else if (field === 'readingDirection') {
    seriesDraft.readingDirectionLock = !seriesDraft.readingDirectionLock
    if (!seriesDraft.mixed.readingDirection || seriesDraft.readingDirectionTouched) {
      seriesDraft.readingDirectionTouched = true
    }
  } else if (field === 'publisher') {
    seriesDraft.publisherLock = !seriesDraft.publisherLock
    if (!seriesDraft.mixed.publisher || seriesDraft.publisherTouched) {
      seriesDraft.publisherTouched = true
    }
  } else if (field === 'language') {
    seriesDraft.languageLock = !seriesDraft.languageLock
    if (!seriesDraft.mixed.language || seriesDraft.languageTouched) {
      seriesDraft.languageTouched = true
    }
  } else {
    seriesDraft.ageRatingLock = !seriesDraft.ageRatingLock
    if (!seriesDraft.mixed.ageRating || seriesDraft.ageRatingTouched) {
      seriesDraft.ageRatingTouched = true
    }
  }
}

function setBookAuthorsMode(mode: BulkSetMode) {
  bookDraft.authorsMode = mode
  if (mode === 'replace') {
    bookDraft.authorsTouched = true
    bookDraft.authorsLock = true
  } else if (bookDraft.authors.length === 0) {
    bookDraft.authorsTouched = false
  }
}

function addBookAuthor() {
  bookDraft.authors.push({ role: 'writer', name: '' })
  bookDraft.authorsTouched = true
  bookDraft.authorsLock = true
}

function removeBookAuthor(idx: number) {
  bookDraft.authors.splice(idx, 1)
  if (bookDraft.authors.length === 0 && bookDraft.authorsMode === 'append') {
    bookDraft.authorsTouched = false
  } else {
    bookDraft.authorsTouched = true
    bookDraft.authorsLock = true
  }
}

function setBookTagsMode(mode: BulkSetMode) {
  bookDraft.tagsMode = mode
  if (mode === 'replace') {
    bookDraft.tagsTouched = true
    bookDraft.tagsLock = true
  } else if (bookDraft.tags.length === 0) {
    bookDraft.tagsTouched = false
  }
}

function onBookTagsUpdate(value: string[]) {
  bookDraft.tags = value
  bookDraft.tagsTouched = value.length > 0 || bookDraft.tagsMode === 'replace'
  if (bookDraft.tagsTouched) bookDraft.tagsLock = true
}

function isRowFieldChanged(
  row: PerBookBasicRow,
  field: 'title' | 'number' | 'numberSort' | 'releaseDate' | 'isbn',
): boolean {
  const init = bookDraft.initialPerBook[row.id]
  if (!init) return false
  if (field === 'title') return row.title.trim() !== init.title.trim() || row.titleLock !== init.titleLock
  if (field === 'number') return row.number.trim() !== init.number.trim() || row.numberLock !== init.numberLock
  if (field === 'numberSort') {
    return row.numberSort.trim() !== init.numberSort.trim() || row.numberSortLock !== init.numberSortLock
  }
  if (field === 'releaseDate') {
    return (row.releaseDate.trim() || null) !== (init.releaseDate.trim() || null) || row.releaseDateLock !== init.releaseDateLock
  }
  return row.isbn.replace(/[-\s]/g, '') !== init.isbn.replace(/[-\s]/g, '') || row.isbnLock !== init.isbnLock
}
</script>

<template>
  <Teleport to="body">
    <template v-if="open">
      <div class="ed-scrim" aria-hidden="true" @click="requestClose" />
      <aside
        class="ed-drawer"
        role="dialog"
        aria-modal="true"
        :aria-label="drawerTitle"
      >
        <header class="ed-head">
          <div v-if="headerThumb" class="ed-head-thumb">
            <CoverImage :src="headerThumb" eager />
          </div>
          <div class="ed-head-info">
            <h2>{{ drawerTitle }}</h2>
            <span v-if="headerSummary" class="meta">{{ headerSummary }}</span>
          </div>
          <button type="button" class="ed-close" :aria-label="t('editClose')" @click="requestClose">×</button>
        </header>

        <div class="ed-body">
          <nav class="ed-vtabs" role="tablist">
            <button
              v-for="tab in tabs"
              :key="tab.id"
              type="button"
              role="tab"
              :aria-selected="activeTab === tab.id"
              @click="activeTab = tab.id"
            >
              <span>{{ tab.label }}</span>
              <b v-if="tabBadge(tab.id)">{{ tabBadge(tab.id) }}</b>
            </button>
          </nav>

          <div class="ed-pane">
            <p class="ed-hint">{{ t('bulkEditHint') }}</p>

            <!-- SERIES TABS -->
            <template v-if="entity === 'series'">
              <template v-if="activeTab === 'basic'">
                <div class="ed-row2">
                  <div class="ed-f" :class="{ changed: seriesDraft.statusTouched }">
                    <label for="bed-s-status">{{ t('editFieldStatus') }}</label>
                    <div class="ed-f-ctrl">
                      <select
                        id="bed-s-status"
                        v-model="seriesDraft.status"
                        @change="seriesDraft.statusTouched = true; seriesDraft.statusLock = true"
                      >
                        <option
                          v-if="seriesDraft.mixed.status && !seriesDraft.statusTouched"
                          value=""
                          disabled
                        >{{ t('bulkMixedPlaceholder') }}</option>
                        <option v-for="status in SERIES_STATUSES" :key="status" :value="status">{{ statusLabels[status] }}</option>
                      </select>
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: seriesDraft.statusLock }"
                      :aria-pressed="seriesDraft.statusLock"
                      :aria-label="t('editLockAria', { label: t('editFieldStatus') })"
                      :title="seriesDraft.statusLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                      @click="toggleSeriesScalarLock('status')"
                    >{{ seriesDraft.statusLock ? '🔒' : '🔓' }}</button>
                  </div>

                  <div class="ed-f" :class="{ changed: seriesDraft.readingDirectionTouched }">
                    <label for="bed-s-direction">{{ t('editFieldDirection') }}</label>
                    <div class="ed-f-ctrl">
                      <select
                        id="bed-s-direction"
                        v-model="seriesDraft.readingDirection"
                        @change="seriesDraft.readingDirectionTouched = true; seriesDraft.readingDirectionLock = true"
                      >
                        <option
                          v-if="seriesDraft.mixed.readingDirection && !seriesDraft.readingDirectionTouched"
                          value=""
                        >{{ t('bulkMixedPlaceholder') }}</option>
                        <option v-else value="">{{ t('editFieldDirectionDefault') }}</option>
                        <option v-for="dir in READING_DIRECTIONS" :key="dir" :value="dir">{{ directionLabels[dir] }}</option>
                      </select>
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: seriesDraft.readingDirectionLock }"
                      :aria-pressed="seriesDraft.readingDirectionLock"
                      :aria-label="t('editLockAria', { label: t('editFieldDirection') })"
                      :title="seriesDraft.readingDirectionLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                      @click="toggleSeriesScalarLock('readingDirection')"
                    >{{ seriesDraft.readingDirectionLock ? '🔒' : '🔓' }}</button>
                  </div>

                  <div class="ed-f" :class="{ changed: seriesDraft.publisherTouched }">
                    <label for="bed-s-publisher">{{ t('editFieldPublisher') }}</label>
                    <div class="ed-f-ctrl">
                      <input
                        id="bed-s-publisher"
                        v-model="seriesDraft.publisher"
                        :placeholder="seriesDraft.mixed.publisher && !seriesDraft.publisherTouched ? t('bulkMixedPlaceholder') : undefined"
                        @input="seriesDraft.publisherTouched = true; seriesDraft.publisherLock = true"
                      >
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: seriesDraft.publisherLock }"
                      :aria-pressed="seriesDraft.publisherLock"
                      :aria-label="t('editLockAria', { label: t('editFieldPublisher') })"
                      :title="seriesDraft.publisherLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                      @click="toggleSeriesScalarLock('publisher')"
                    >{{ seriesDraft.publisherLock ? '🔒' : '🔓' }}</button>
                  </div>

                  <div class="ed-f" :class="{ changed: seriesDraft.languageTouched, invalid: validationErrors.language }">
                    <label for="bed-s-language">{{ t('editFieldLanguage') }}</label>
                    <div class="ed-f-ctrl">
                      <input
                        id="bed-s-language"
                        v-model="seriesDraft.language"
                        :placeholder="seriesDraft.mixed.language && !seriesDraft.languageTouched ? t('bulkMixedPlaceholder') : 'zh-Hans / ja / en'"
                        @input="seriesDraft.languageTouched = true; seriesDraft.languageLock = true"
                      >
                      <p v-if="validationErrors.language" class="ed-err">{{ validationErrors.language }}</p>
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: seriesDraft.languageLock }"
                      :aria-pressed="seriesDraft.languageLock"
                      :aria-label="t('editLockAria', { label: t('editFieldLanguage') })"
                      :title="seriesDraft.languageLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                      @click="toggleSeriesScalarLock('language')"
                    >{{ seriesDraft.languageLock ? '🔒' : '🔓' }}</button>
                  </div>

                  <div class="ed-f" :class="{ changed: seriesDraft.ageRatingTouched, invalid: validationErrors.ageRating }">
                    <label for="bed-s-agerating">{{ t('editFieldAgeRating') }}</label>
                    <div class="ed-f-ctrl">
                      <input
                        id="bed-s-agerating"
                        v-model="seriesDraft.ageRating"
                        type="text"
                        inputmode="numeric"
                        :placeholder="seriesDraft.mixed.ageRating && !seriesDraft.ageRatingTouched ? t('bulkMixedPlaceholder') : undefined"
                        @input="seriesDraft.ageRatingTouched = true; seriesDraft.ageRatingLock = true"
                      >
                      <p v-if="validationErrors.ageRating" class="ed-err">{{ validationErrors.ageRating }}</p>
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: seriesDraft.ageRatingLock }"
                      :aria-pressed="seriesDraft.ageRatingLock"
                      :aria-label="t('editLockAria', { label: t('editFieldAgeRating') })"
                      :title="seriesDraft.ageRatingLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                      @click="toggleSeriesScalarLock('ageRating')"
                    >{{ seriesDraft.ageRatingLock ? '🔒' : '🔓' }}</button>
                  </div>
                </div>
              </template>

              <template v-else-if="activeTab === 'tags'">
                <div class="ed-mode-bar">
                  <span>{{ t('editFieldGenres') }} · {{ t('bulkModeLabel') }}</span>
                  <div class="g1b-seg" role="group" :aria-label="`${t('editFieldGenres')} ${t('bulkModeLabel')}`">
                    <button
                      type="button"
                      :aria-pressed="seriesDraft.genresMode === 'append'"
                      @click="setSeriesTagMode('genres', 'append')"
                    >{{ t('bulkModeAppend') }}</button>
                    <button
                      type="button"
                      :aria-pressed="seriesDraft.genresMode === 'replace'"
                      @click="setSeriesTagMode('genres', 'replace')"
                    >{{ t('bulkModeReplace') }}</button>
                  </div>
                </div>
                <div class="ed-f" :class="{ changed: seriesDraft.genresTouched }">
                  <label for="bed-s-genres">{{ t('editFieldGenres') }}</label>
                  <div class="ed-f-ctrl">
                    <TagChipInput
                      input-id="bed-s-genres"
                      :model-value="seriesDraft.genres"
                      :suggestions="availableGenres"
                      @update:model-value="onSeriesTagUpdate('genres', $event)"
                    />
                  </div>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: seriesDraft.genresLock }"
                    :aria-pressed="seriesDraft.genresLock"
                    :aria-label="t('editLockAria', { label: t('editFieldGenres') })"
                    :title="seriesDraft.genresLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                    @click="seriesDraft.genresLock = !seriesDraft.genresLock; seriesDraft.genresTouched = true"
                  >{{ seriesDraft.genresLock ? '🔒' : '🔓' }}</button>
                </div>

                <div class="ed-mode-bar">
                  <span>{{ t('editFieldTags') }} · {{ t('bulkModeLabel') }}</span>
                  <div class="g1b-seg" role="group" :aria-label="`${t('editFieldTags')} ${t('bulkModeLabel')}`">
                    <button
                      type="button"
                      :aria-pressed="seriesDraft.tagsMode === 'append'"
                      @click="setSeriesTagMode('tags', 'append')"
                    >{{ t('bulkModeAppend') }}</button>
                    <button
                      type="button"
                      :aria-pressed="seriesDraft.tagsMode === 'replace'"
                      @click="setSeriesTagMode('tags', 'replace')"
                    >{{ t('bulkModeReplace') }}</button>
                  </div>
                </div>
                <div class="ed-f" :class="{ changed: seriesDraft.tagsTouched }">
                  <label for="bed-s-tags">{{ t('editFieldTags') }}</label>
                  <div class="ed-f-ctrl">
                    <TagChipInput
                      input-id="bed-s-tags"
                      :model-value="seriesDraft.tags"
                      :suggestions="availableTags"
                      @update:model-value="onSeriesTagUpdate('tags', $event)"
                    />
                  </div>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: seriesDraft.tagsLock }"
                    :aria-pressed="seriesDraft.tagsLock"
                    :aria-label="t('editLockAria', { label: t('editFieldTags') })"
                    :title="seriesDraft.tagsLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                    @click="seriesDraft.tagsLock = !seriesDraft.tagsLock; seriesDraft.tagsTouched = true"
                  >{{ seriesDraft.tagsLock ? '🔒' : '🔓' }}</button>
                </div>
              </template>

              <template v-else-if="activeTab === 'sharing'">
                <div class="ed-mode-bar">
                  <span>{{ t('editFieldSharingLabels') }} · {{ t('bulkModeLabel') }}</span>
                  <div class="g1b-seg" role="group" :aria-label="`${t('editFieldSharingLabels')} ${t('bulkModeLabel')}`">
                    <button
                      type="button"
                      :aria-pressed="seriesDraft.sharingLabelsMode === 'append'"
                      @click="setSeriesTagMode('sharingLabels', 'append')"
                    >{{ t('bulkModeAppend') }}</button>
                    <button
                      type="button"
                      :aria-pressed="seriesDraft.sharingLabelsMode === 'replace'"
                      @click="setSeriesTagMode('sharingLabels', 'replace')"
                    >{{ t('bulkModeReplace') }}</button>
                  </div>
                </div>
                <div class="ed-f" :class="{ changed: seriesDraft.sharingLabelsTouched }">
                  <label for="bed-s-sharing">{{ t('editFieldSharingLabels') }}</label>
                  <div class="ed-f-ctrl">
                    <TagChipInput
                      input-id="bed-s-sharing"
                      :model-value="seriesDraft.sharingLabels"
                      :suggestions="availableSharingLabels"
                      @update:model-value="onSeriesTagUpdate('sharingLabels', $event)"
                    />
                  </div>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: seriesDraft.sharingLabelsLock }"
                    :aria-pressed="seriesDraft.sharingLabelsLock"
                    :aria-label="t('editLockAria', { label: t('editFieldSharingLabels') })"
                    :title="seriesDraft.sharingLabelsLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                    @click="seriesDraft.sharingLabelsLock = !seriesDraft.sharingLabelsLock; seriesDraft.sharingLabelsTouched = true"
                  >{{ seriesDraft.sharingLabelsLock ? '🔒' : '🔓' }}</button>
                </div>
              </template>
            </template>

            <!-- BOOK TABS -->
            <template v-else>
              <template v-if="activeTab === 'authors'">
                <div class="ed-mode-bar">
                  <span>{{ t('editFieldAuthors') }} · {{ t('bulkModeLabel') }}</span>
                  <div class="g1b-seg" role="group" :aria-label="`${t('editFieldAuthors')} ${t('bulkModeLabel')}`">
                    <button
                      type="button"
                      :aria-pressed="bookDraft.authorsMode === 'append'"
                      @click="setBookAuthorsMode('append')"
                    >{{ t('bulkModeAppend') }}</button>
                    <button
                      type="button"
                      :aria-pressed="bookDraft.authorsMode === 'replace'"
                      @click="setBookAuthorsMode('replace')"
                    >{{ t('bulkModeReplace') }}</button>
                  </div>
                </div>
                <div class="ed-section-bar">
                  <span class="ed-f-label">{{ t('editFieldAuthors') }}</span>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: bookDraft.authorsLock }"
                    :aria-pressed="bookDraft.authorsLock"
                    :aria-label="t('editLockAria', { label: t('editFieldAuthors') })"
                    :title="bookDraft.authorsLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                    @click="bookDraft.authorsLock = !bookDraft.authorsLock; bookDraft.authorsTouched = true"
                  >{{ bookDraft.authorsLock ? '🔒' : '🔓' }}</button>
                </div>
                <div class="ed-pair-list" :class="{ changed: bookDraft.authorsTouched }">
                  <div
                    v-for="(row, idx) in bookDraft.authors"
                    :key="idx"
                    class="ed-pair-row"
                    :class="{ invalid: validationErrors[`authors.${idx}`] }"
                  >
                    <select
                      v-model="row.role"
                      :aria-label="t('editAuthorRole')"
                      @change="bookDraft.authorsTouched = true; bookDraft.authorsLock = true"
                    >
                      <option v-for="role in allAuthorRoles" :key="role" :value="role">{{ roleLabels[role] ?? role }}</option>
                    </select>
                    <input
                      v-model="row.name"
                      :aria-label="t('editAuthorName')"
                      :list="availableAuthors.length ? 'bed-author-names' : undefined"
                      :placeholder="t('editAuthorName')"
                      @input="bookDraft.authorsTouched = true; bookDraft.authorsLock = true"
                    >
                    <button type="button" class="ed-pair-del" :aria-label="t('editRemoveAuthor')" @click="removeBookAuthor(idx)">×</button>
                    <p v-if="validationErrors[`authors.${idx}`]" class="ed-err" style="grid-column: 1 / -1">
                      {{ validationErrors[`authors.${idx}`] }}
                    </p>
                  </div>
                  <datalist v-if="availableAuthors.length" id="bed-author-names">
                    <option v-for="name in availableAuthors" :key="name" :value="name" />
                  </datalist>
                  <button type="button" class="ed-chip" style="justify-self: start" @click="addBookAuthor">{{ t('editAddRow') }}</button>
                </div>
              </template>

              <template v-else-if="activeTab === 'tags'">
                <div class="ed-mode-bar">
                  <span>{{ t('editFieldTags') }} · {{ t('bulkModeLabel') }}</span>
                  <div class="g1b-seg" role="group" :aria-label="`${t('editFieldTags')} ${t('bulkModeLabel')}`">
                    <button
                      type="button"
                      :aria-pressed="bookDraft.tagsMode === 'append'"
                      @click="setBookTagsMode('append')"
                    >{{ t('bulkModeAppend') }}</button>
                    <button
                      type="button"
                      :aria-pressed="bookDraft.tagsMode === 'replace'"
                      @click="setBookTagsMode('replace')"
                    >{{ t('bulkModeReplace') }}</button>
                  </div>
                </div>
                <div class="ed-f" :class="{ changed: bookDraft.tagsTouched }">
                  <label for="bed-b-tags">{{ t('editFieldTags') }}</label>
                  <div class="ed-f-ctrl">
                    <TagChipInput
                      input-id="bed-b-tags"
                      :model-value="bookDraft.tags"
                      :suggestions="availableTags"
                      @update:model-value="onBookTagsUpdate"
                    />
                  </div>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: bookDraft.tagsLock }"
                    :aria-pressed="bookDraft.tagsLock"
                    :aria-label="t('editLockAria', { label: t('editFieldTags') })"
                    :title="bookDraft.tagsLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                    @click="bookDraft.tagsLock = !bookDraft.tagsLock; bookDraft.tagsTouched = true"
                  >{{ bookDraft.tagsLock ? '🔒' : '🔓' }}</button>
                </div>
              </template>

              <template v-else-if="activeTab === 'basic'">
                <div v-for="row in orderedBookRows" :key="row.id" class="ed-book-card">
                  <h4>{{ row.label }}</h4>

                  <div class="ed-f" :class="{ changed: isRowFieldChanged(row, 'title'), invalid: validationErrors[`${row.id}.title`] }">
                    <label :for="`bed-b-${row.id}-title`">{{ t('editFieldTitle') }}</label>
                    <div class="ed-f-ctrl">
                      <input :id="`bed-b-${row.id}-title`" v-model="row.title" @input="row.titleLock = true">
                      <p v-if="validationErrors[`${row.id}.title`]" class="ed-err">{{ validationErrors[`${row.id}.title`] }}</p>
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: row.titleLock }"
                      :aria-pressed="row.titleLock"
                      :aria-label="t('editLockAria', { label: `${row.label} ${t('editFieldTitle')}` })"
                      :title="row.titleLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                      @click="row.titleLock = !row.titleLock"
                    >{{ row.titleLock ? '🔒' : '🔓' }}</button>
                  </div>

                  <div class="ed-row2">
                    <div class="ed-f" :class="{ changed: isRowFieldChanged(row, 'number'), invalid: validationErrors[`${row.id}.number`] }">
                      <label :for="`bed-b-${row.id}-number`">{{ t('editFieldNumber') }}</label>
                      <div class="ed-f-ctrl">
                        <input :id="`bed-b-${row.id}-number`" v-model="row.number" @input="row.numberLock = true">
                        <p v-if="validationErrors[`${row.id}.number`]" class="ed-err">{{ validationErrors[`${row.id}.number`] }}</p>
                      </div>
                      <button
                        type="button"
                        class="ed-lock"
                        :class="{ on: row.numberLock }"
                        :aria-pressed="row.numberLock"
                        :aria-label="t('editLockAria', { label: `${row.label} ${t('editFieldNumber')}` })"
                        :title="row.numberLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                        @click="row.numberLock = !row.numberLock"
                      >{{ row.numberLock ? '🔒' : '🔓' }}</button>
                    </div>

                    <div class="ed-f" :class="{ changed: isRowFieldChanged(row, 'numberSort'), invalid: validationErrors[`${row.id}.numberSort`] }">
                      <label :for="`bed-b-${row.id}-numbersort`">{{ t('editFieldNumberSort') }}</label>
                      <div class="ed-f-ctrl">
                        <input
                          :id="`bed-b-${row.id}-numbersort`"
                          v-model="row.numberSort"
                          type="text"
                          inputmode="decimal"
                          @input="row.numberSortLock = true"
                        >
                        <p v-if="validationErrors[`${row.id}.numberSort`]" class="ed-err">{{ validationErrors[`${row.id}.numberSort`] }}</p>
                      </div>
                      <button
                        type="button"
                        class="ed-lock"
                        :class="{ on: row.numberSortLock }"
                        :aria-pressed="row.numberSortLock"
                        :aria-label="t('editLockAria', { label: `${row.label} ${t('editFieldNumberSort')}` })"
                        :title="row.numberSortLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                        @click="row.numberSortLock = !row.numberSortLock"
                      >{{ row.numberSortLock ? '🔒' : '🔓' }}</button>
                    </div>

                    <div class="ed-f" :class="{ changed: isRowFieldChanged(row, 'releaseDate'), invalid: validationErrors[`${row.id}.releaseDate`] }">
                      <label :for="`bed-b-${row.id}-releasedate`">{{ t('editFieldReleaseDate') }}</label>
                      <div class="ed-f-ctrl">
                        <input
                          :id="`bed-b-${row.id}-releasedate`"
                          v-model="row.releaseDate"
                          type="text"
                          placeholder="YYYY-MM-DD"
                          @input="row.releaseDateLock = true"
                        >
                        <p v-if="validationErrors[`${row.id}.releaseDate`]" class="ed-err">{{ validationErrors[`${row.id}.releaseDate`] }}</p>
                      </div>
                      <button
                        type="button"
                        class="ed-lock"
                        :class="{ on: row.releaseDateLock }"
                        :aria-pressed="row.releaseDateLock"
                        :aria-label="t('editLockAria', { label: `${row.label} ${t('editFieldReleaseDate')}` })"
                        :title="row.releaseDateLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                        @click="row.releaseDateLock = !row.releaseDateLock"
                      >{{ row.releaseDateLock ? '🔒' : '🔓' }}</button>
                    </div>

                    <div class="ed-f" :class="{ changed: isRowFieldChanged(row, 'isbn'), invalid: validationErrors[`${row.id}.isbn`] }">
                      <label :for="`bed-b-${row.id}-isbn`">{{ t('editFieldIsbn') }}</label>
                      <div class="ed-f-ctrl">
                        <input
                          :id="`bed-b-${row.id}-isbn`"
                          v-model="row.isbn"
                          type="text"
                          placeholder="978-2-20-504375-4"
                          @input="row.isbnLock = true"
                        >
                        <p v-if="validationErrors[`${row.id}.isbn`]" class="ed-err">{{ validationErrors[`${row.id}.isbn`] }}</p>
                      </div>
                      <button
                        type="button"
                        class="ed-lock"
                        :class="{ on: row.isbnLock }"
                        :aria-pressed="row.isbnLock"
                        :aria-label="t('editLockAria', { label: `${row.label} ${t('editFieldIsbn')}` })"
                        :title="row.isbnLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                        @click="row.isbnLock = !row.isbnLock"
                      >{{ row.isbnLock ? '🔒' : '🔓' }}</button>
                    </div>
                  </div>
                </div>
              </template>
            </template>

            <p v-if="saveError" class="ed-err" role="alert">{{ saveError }}</p>
          </div>
        </div>

        <footer class="ed-foot">
          <div v-if="confirmDiscard" class="ed-confirm" role="alertdialog" :aria-label="t('editUnsavedPrompt')">
            <span>{{ t('editUnsavedPrompt') }}</span>
            <div class="ed-confirm-actions">
              <button type="button" class="ed-btn ghost" @click="confirmDiscard = false">{{ t('editKeepEditing') }}</button>
              <button type="button" class="ed-btn primary" @click="forceDiscard">{{ t('editDiscardChanges') }}</button>
            </div>
          </div>

          <span class="meta">
            <template v-if="totalChangeCount > 0">
              {{ t('editFooterChanged', { count: totalChangeCount }) }}
            </template>
            <template v-else>
              {{ t('editFooterClean') }}
            </template>
          </span>
          <button type="button" class="ed-btn ghost" :disabled="saving" @click="requestClose">{{ t('cancel') }}</button>
          <button type="button" class="ed-btn primary" :disabled="saving" @click="save">
            {{ saving ? t('editSaving') : t('save') }}
          </button>
        </footer>
      </aside>
    </template>
  </Teleport>
</template>
