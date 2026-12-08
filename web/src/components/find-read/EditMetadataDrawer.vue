<script setup lang="ts">
import { computed, nextTick, onUnmounted, reactive, ref, watch } from 'vue'
import { bookThumbnail, type Book } from '../../api/books'
import {
  deleteThumbnail,
  editMetadata,
  fetchPageAsCoverFile,
  listAuthorNames,
  listReferential,
  listThumbnails,
  selectThumbnail,
  uploadThumbnail,
  type CatalogThumbnail,
} from '../../api/catalogManagement'
import { describeApiError } from '../../api/client'
import { seriesThumbnail, type Series } from '../../api/series'
import { t } from '../../i18n'
import {
  AUTHOR_ROLES,
  READING_DIRECTIONS,
  SERIES_STATUSES,
  createBookDraft,
  createSeriesDraft,
  getBookChanges,
  getSeriesChanges,
  validateBookDraft,
  validateSeriesDraft,
  type BookDraft,
  type BookTabId,
  type SeriesDraft,
  type SeriesTabId,
} from '../../lib/metadata-editor'
import CoverImage from '../catalog/CoverImage.vue'
import PosterEditorTab, { type PosterDraft } from './PosterEditorTab.vue'
import TagChipInput from './TagChipInput.vue'

const props = defineProps<{
  open: boolean
  entity: 'series' | 'books'
  series?: Series
  book?: Book
  firstBook?: Book
  initialTab?: AnyTab
  focusTotalBookCount?: boolean
}>()

const emit = defineEmits<{
  close: []
  saved: [result: { metadataChanged: boolean; coverChanged: boolean }]
}>()

type AnyTab = SeriesTabId | BookTabId

const activeTab = ref<AnyTab>('basic')
const triedSave = ref(false)
const saving = ref(false)
const saveError = ref('')
const confirmDiscard = ref(false)
const totalBookCountInput = ref<HTMLInputElement>()

const seriesInitial = ref<SeriesDraft | null>(null)
const seriesDraft = reactive<SeriesDraft>(createSeriesDraft({
  status: 'ONGOING',
  title: '',
  titleSort: '',
  summary: '',
  readingDirection: '',
  publisher: '',
  ageRating: null,
  language: '',
  totalBookCount: null,
  genres: [],
  tags: [],
  sharingLabels: [],
  links: [],
  alternateTitles: [],
  statusLock: false,
  titleLock: false,
  titleSortLock: false,
  summaryLock: false,
  readingDirectionLock: false,
  publisherLock: false,
  ageRatingLock: false,
  languageLock: false,
  totalBookCountLock: false,
  genresLock: false,
  tagsLock: false,
  sharingLabelsLock: false,
  linksLock: false,
  alternateTitlesLock: false,
}))

const bookInitial = ref<BookDraft | null>(null)
const bookDraft = reactive<BookDraft>(createBookDraft({
  title: '',
  summary: '',
  number: '',
  numberSort: 0,
  releaseDate: null,
  isbn: '',
  authors: [],
  tags: [],
  links: [],
  titleLock: false,
  summaryLock: false,
  numberLock: false,
  numberSortLock: false,
  releaseDateLock: false,
  authorsLock: false,
  tagsLock: false,
  isbnLock: false,
  linksLock: false,
}))

const thumbnails = ref<CatalogThumbnail[]>([])
const thumbsLoading = ref(false)
const thumbsError = ref('')
const originalPosterKey = ref('')
const posterError = ref('')
const posterDraft = ref<PosterDraft>({
  selectedKey: '',
  uploadQueue: [],
  deleteIds: [],
  pickedPage: null,
})

const availableTags = ref<string[]>([])
const availableGenres = ref<string[]>([])
const availableSharingLabels = ref<string[]>([])
const availableAuthors = ref<string[]>([])

let loadAbort: AbortController | undefined
let prevBodyOverflow = ''

const entityId = computed(() => (props.entity === 'series' ? props.series?.id : props.book?.id) ?? '')
const sourceBook = computed(() => (props.entity === 'series' ? props.firstBook : props.book))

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

const allAuthorRoles = computed(() => {
  const known = new Set<string>(AUTHOR_ROLES)
  for (const author of bookDraft.authors) {
    if (author.role && !known.has(author.role)) known.add(author.role)
  }
  return Array.from(known)
})

const tabs = computed<{ id: AnyTab; label: string }[]>(() => {
  if (props.entity === 'series') {
    return [
      { id: 'basic', label: t('editTabBasic') },
      { id: 'alternateTitles', label: t('editTabAltTitles') },
      { id: 'tags', label: t('editTabTagsGenres') },
      { id: 'links', label: t('editTabLinks') },
      { id: 'sharing', label: t('editTabSharing') },
      { id: 'poster', label: t('editTabPoster') },
    ]
  }
  return [
    { id: 'basic', label: t('editTabBasic') },
    { id: 'authors', label: t('editTabAuthors') },
    { id: 'tags', label: t('editTabTags') },
    { id: 'links', label: t('editTabLinks') },
    { id: 'poster', label: t('editTabPoster') },
  ]
})

const validationErrors = computed<Record<string, string>>(() => {
  if (!triedSave.value) return {}
  return props.entity === 'series' ? validateSeriesDraft(seriesDraft) : validateBookDraft(bookDraft)
})

const metadataChanges = computed(() => {
  if (props.entity === 'series') {
    if (!seriesInitial.value) {
      return { patch: {}, changedFields: new Set<string>(), tabCounts: {} as Record<string, number>, totalCount: 0 }
    }
    return getSeriesChanges(seriesInitial.value, seriesDraft)
  }
  if (!bookInitial.value) {
    return { patch: {}, changedFields: new Set<string>(), tabCounts: {} as Record<string, number>, totalCount: 0 }
  }
  return getBookChanges(bookInitial.value, bookDraft)
})

const posterChanged = computed(() => {
  const p = posterDraft.value
  return (
    p.uploadQueue.length > 0
    || p.pickedPage !== null
    || p.deleteIds.length > 0
    || (p.selectedKey !== '' && p.selectedKey !== originalPosterKey.value)
  )
})

const hasUnsavedChanges = computed(() => metadataChanges.value.totalCount > 0 || posterChanged.value)

function tabBadge(tabId: AnyTab): string {
  if (tabId === 'poster') return posterChanged.value ? t('editChangedBadge') : ''
  const count = (metadataChanges.value.tabCounts as Record<string, number>)[tabId] ?? 0
  return count > 0 ? String(count) : ''
}

function revokeQueuedUrls() {
  for (const item of posterDraft.value.uploadQueue) {
    URL.revokeObjectURL(item.previewUrl)
  }
}

function resetState() {
  loadAbort?.abort()
  revokeQueuedUrls()
  activeTab.value = props.initialTab ?? 'basic'
  triedSave.value = false
  saving.value = false
  saveError.value = ''
  posterError.value = ''
  confirmDiscard.value = false
  thumbnails.value = []
  thumbsError.value = ''
  originalPosterKey.value = ''
  posterDraft.value = {
    selectedKey: '',
    uploadQueue: [],
    deleteIds: [],
    pickedPage: null,
  }

  if (props.entity === 'series' && props.series) {
    const initial = createSeriesDraft(props.series.metadata)
    seriesInitial.value = initial
    Object.assign(seriesDraft, createSeriesDraft(props.series.metadata))
  } else if (props.entity === 'books' && props.book) {
    const initial = createBookDraft(props.book.metadata)
    bookInitial.value = initial
    Object.assign(bookDraft, createBookDraft(props.book.metadata))
  }
}

async function loadAuxiliary() {
  loadAbort?.abort()
  loadAbort = new AbortController()
  const { signal } = loadAbort
  const id = entityId.value
  if (!id) return

  thumbsLoading.value = true
  thumbsError.value = ''
  void listThumbnails(props.entity, id, signal)
    .then(rows => {
      if (signal.aborted) return
      thumbnails.value = rows
      const selected = rows.find(item => item.selected)
      const key = selected ? `existing:${selected.id}` : ''
      originalPosterKey.value = key
      if (!posterDraft.value.selectedKey) {
        posterDraft.value = { ...posterDraft.value, selectedKey: key }
      }
    })
    .catch(err => {
      if (!signal.aborted) thumbsError.value = describeApiError(err)
    })
    .finally(() => {
      if (!signal.aborted) thumbsLoading.value = false
    })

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
  if (props.entity === 'series') {
    if (keys.some(k => !k.includes('.'))) return 'basic'
    if (keys.some(k => k.startsWith('alternateTitles.'))) return 'alternateTitles'
    if (keys.some(k => k.startsWith('links.'))) return 'links'
  } else {
    if (keys.some(k => !k.includes('.'))) return 'basic'
    if (keys.some(k => k.startsWith('authors.'))) return 'authors'
    if (keys.some(k => k.startsWith('links.'))) return 'links'
  }
  return undefined
}

async function save() {
  if (saving.value) return
  triedSave.value = true
  saveError.value = ''
  const errors = props.entity === 'series' ? validateSeriesDraft(seriesDraft) : validateBookDraft(bookDraft)
  if (Object.keys(errors).length > 0) {
    const firstTab = findFirstErrorTab(errors)
    if (firstTab) activeTab.value = firstTab
    return
  }

  const metaChanged = metadataChanges.value.totalCount > 0
  const coverChanged = posterChanged.value
  if (!metaChanged && !coverChanged) {
    emit('close')
    return
  }

  saving.value = true
  const id = entityId.value
  try {
    if (metaChanged) {
      await editMetadata(props.entity, id, metadataChanges.value.patch)
    }

    if (coverChanged) {
      const p = posterDraft.value
      if (p.pickedPage !== null && p.selectedKey === `page:${p.pickedPage}` && sourceBook.value) {
        const file = await fetchPageAsCoverFile(sourceBook.value.id, p.pickedPage)
        await uploadThumbnail(props.entity, id, file, true)
      }
      for (const item of p.uploadQueue) {
        await uploadThumbnail(props.entity, id, item.file, p.selectedKey === item.key)
      }
      if (p.selectedKey.startsWith('existing:')) {
        const selectedId = p.selectedKey.slice('existing:'.length)
        if (`existing:${selectedId}` !== originalPosterKey.value && !p.deleteIds.includes(selectedId)) {
          await selectThumbnail(props.entity, id, selectedId)
        }
      }
      for (const delId of p.deleteIds) {
        await deleteThumbnail(props.entity, id, delId)
      }
    }

    emit('saved', { metadataChanged: metaChanged, coverChanged })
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
      if (props.focusTotalBookCount) {
        activeTab.value = 'basic'
        void nextTick(() => totalBookCountInput.value?.focus())
      }
      void loadAuxiliary()
    } else {
      window.removeEventListener('keydown', onKeydown)
      document.body.style.overflow = prevBodyOverflow
      loadAbort?.abort()
      revokeQueuedUrls()
    }
  },
  { immediate: true },
)

onUnmounted(() => {
  window.removeEventListener('keydown', onKeydown)
  if (props.open) document.body.style.overflow = prevBodyOverflow
  loadAbort?.abort()
  revokeQueuedUrls()
})

function addAltTitle() {
  seriesDraft.alternateTitles.push({ label: '', title: '' })
  seriesDraft.alternateTitlesLock = true
}
function removeAltTitle(idx: number) {
  seriesDraft.alternateTitles.splice(idx, 1)
  seriesDraft.alternateTitlesLock = true
}

function addSeriesLink() {
  seriesDraft.links.push({ label: '', url: '' })
  seriesDraft.linksLock = true
}
function removeSeriesLink(idx: number) {
  seriesDraft.links.splice(idx, 1)
  seriesDraft.linksLock = true
}

function addBookAuthor() {
  bookDraft.authors.push({ role: 'writer', name: '' })
  bookDraft.authorsLock = true
}
function removeBookAuthor(idx: number) {
  bookDraft.authors.splice(idx, 1)
  bookDraft.authorsLock = true
}

function addBookLink() {
  bookDraft.links.push({ label: '', url: '' })
  bookDraft.linksLock = true
}
function removeBookLink(idx: number) {
  bookDraft.links.splice(idx, 1)
  bookDraft.linksLock = true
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
        :aria-label="entity === 'series' ? t('editSeriesTitle') : t('editBookTitle')"
      >
        <header class="ed-head">
          <div class="ed-head-thumb">
            <CoverImage :src="entity === 'series' && series ? seriesThumbnail(series.id) : book ? bookThumbnail(book.id) : undefined" eager />
          </div>
          <div class="ed-head-info">
            <h2>{{ entity === 'series' ? t('editSeriesTitle') : t('editBookTitle') }}</h2>
            <span v-if="entity === 'series' && series" class="meta">
              {{ series.metadata.title }} · {{ t('bookCount', { count: series.booksCount }) }}
            </span>
            <span v-else-if="book" class="meta">
              {{ book.seriesTitle }} · {{ book.metadata.title }} · {{ t('pagesCount', { count: book.media.pagesCount }) }}
            </span>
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
            <!-- SERIES TABS -->
            <template v-if="entity === 'series'">
              <template v-if="activeTab === 'basic'">
                <p class="ed-hint">{{ t('editLockHint') }}</p>

                <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('title'), invalid: validationErrors.title }">
                  <label for="ed-s-title">{{ t('editFieldTitle') }}</label>
                  <div class="ed-f-ctrl">
                    <input id="ed-s-title" v-model="seriesDraft.title" @input="seriesDraft.titleLock = true">
                    <p v-if="validationErrors.title" class="ed-err">{{ validationErrors.title }}</p>
                  </div>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: seriesDraft.titleLock }"
                    :aria-pressed="seriesDraft.titleLock"
                    :aria-label="t('editLockAria', { label: t('editFieldTitle') })"
                    :title="seriesDraft.titleLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                    @click="seriesDraft.titleLock = !seriesDraft.titleLock"
                  >{{ seriesDraft.titleLock ? '🔒' : '🔓' }}</button>
                </div>

                <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('titleSort'), invalid: validationErrors.titleSort }">
                  <label for="ed-s-titlesort">{{ t('editFieldSortTitle') }}</label>
                  <div class="ed-f-ctrl">
                    <input id="ed-s-titlesort" v-model="seriesDraft.titleSort" @input="seriesDraft.titleSortLock = true">
                    <p v-if="validationErrors.titleSort" class="ed-err">{{ validationErrors.titleSort }}</p>
                  </div>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: seriesDraft.titleSortLock }"
                    :aria-pressed="seriesDraft.titleSortLock"
                    :aria-label="t('editLockAria', { label: t('editFieldSortTitle') })"
                    :title="seriesDraft.titleSortLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                    @click="seriesDraft.titleSortLock = !seriesDraft.titleSortLock"
                  >{{ seriesDraft.titleSortLock ? '🔒' : '🔓' }}</button>
                </div>

                <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('summary') }">
                  <label for="ed-s-summary">{{ t('editFieldSummary') }}</label>
                  <div class="ed-f-ctrl">
                    <textarea id="ed-s-summary" v-model="seriesDraft.summary" @input="seriesDraft.summaryLock = true" />
                  </div>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: seriesDraft.summaryLock }"
                    :aria-pressed="seriesDraft.summaryLock"
                    :aria-label="t('editLockAria', { label: t('editFieldSummary') })"
                    :title="seriesDraft.summaryLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                    @click="seriesDraft.summaryLock = !seriesDraft.summaryLock"
                  >{{ seriesDraft.summaryLock ? '🔒' : '🔓' }}</button>
                </div>

                <div class="ed-row2">
                  <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('status') }">
                    <label for="ed-s-status">{{ t('editFieldStatus') }}</label>
                    <div class="ed-f-ctrl">
                      <select id="ed-s-status" v-model="seriesDraft.status" @change="seriesDraft.statusLock = true">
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
                      @click="seriesDraft.statusLock = !seriesDraft.statusLock"
                    >{{ seriesDraft.statusLock ? '🔒' : '🔓' }}</button>
                  </div>

                  <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('readingDirection') }">
                    <label for="ed-s-direction">{{ t('editFieldDirection') }}</label>
                    <div class="ed-f-ctrl">
                      <select id="ed-s-direction" v-model="seriesDraft.readingDirection" @change="seriesDraft.readingDirectionLock = true">
                        <option value="">{{ t('editFieldDirectionDefault') }}</option>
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
                      @click="seriesDraft.readingDirectionLock = !seriesDraft.readingDirectionLock"
                    >{{ seriesDraft.readingDirectionLock ? '🔒' : '🔓' }}</button>
                  </div>

                  <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('publisher') }">
                    <label for="ed-s-publisher">{{ t('editFieldPublisher') }}</label>
                    <div class="ed-f-ctrl">
                      <input id="ed-s-publisher" v-model="seriesDraft.publisher" @input="seriesDraft.publisherLock = true">
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: seriesDraft.publisherLock }"
                      :aria-pressed="seriesDraft.publisherLock"
                      :aria-label="t('editLockAria', { label: t('editFieldPublisher') })"
                      :title="seriesDraft.publisherLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                      @click="seriesDraft.publisherLock = !seriesDraft.publisherLock"
                    >{{ seriesDraft.publisherLock ? '🔒' : '🔓' }}</button>
                  </div>

                  <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('language'), invalid: validationErrors.language }">
                    <label for="ed-s-language">{{ t('editFieldLanguage') }}</label>
                    <div class="ed-f-ctrl">
                      <input id="ed-s-language" v-model="seriesDraft.language" placeholder="zh-Hans / ja / en" @input="seriesDraft.languageLock = true">
                      <p v-if="validationErrors.language" class="ed-err">{{ validationErrors.language }}</p>
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: seriesDraft.languageLock }"
                      :aria-pressed="seriesDraft.languageLock"
                      :aria-label="t('editLockAria', { label: t('editFieldLanguage') })"
                      :title="seriesDraft.languageLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                      @click="seriesDraft.languageLock = !seriesDraft.languageLock"
                    >{{ seriesDraft.languageLock ? '🔒' : '🔓' }}</button>
                  </div>

                  <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('ageRating'), invalid: validationErrors.ageRating }">
                    <label for="ed-s-agerating">{{ t('editFieldAgeRating') }}</label>
                    <div class="ed-f-ctrl">
                      <input id="ed-s-agerating" v-model="seriesDraft.ageRating" type="text" inputmode="numeric" @input="seriesDraft.ageRatingLock = true">
                      <p v-if="validationErrors.ageRating" class="ed-err">{{ validationErrors.ageRating }}</p>
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: seriesDraft.ageRatingLock }"
                      :aria-pressed="seriesDraft.ageRatingLock"
                      :aria-label="t('editLockAria', { label: t('editFieldAgeRating') })"
                      :title="seriesDraft.ageRatingLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                      @click="seriesDraft.ageRatingLock = !seriesDraft.ageRatingLock"
                    >{{ seriesDraft.ageRatingLock ? '🔒' : '🔓' }}</button>
                  </div>

                  <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('totalBookCount'), invalid: validationErrors.totalBookCount }">
                    <label for="ed-s-totalbooks">{{ t('editFieldTotalBooks') }}</label>
                    <div class="ed-f-ctrl">
                      <input id="ed-s-totalbooks" ref="totalBookCountInput" v-model="seriesDraft.totalBookCount" type="text" inputmode="numeric" @input="seriesDraft.totalBookCountLock = true">
                      <p v-if="validationErrors.totalBookCount" class="ed-err">{{ validationErrors.totalBookCount }}</p>
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: seriesDraft.totalBookCountLock }"
                      :aria-pressed="seriesDraft.totalBookCountLock"
                      :aria-label="t('editLockAria', { label: t('editFieldTotalBooks') })"
                      :title="seriesDraft.totalBookCountLock ? t('editLockedTitle') : t('editUnlockedTitle')"
                      @click="seriesDraft.totalBookCountLock = !seriesDraft.totalBookCountLock"
                    >{{ seriesDraft.totalBookCountLock ? '🔒' : '🔓' }}</button>
                  </div>
                </div>
              </template>

              <template v-else-if="activeTab === 'alternateTitles'">
                <div class="ed-section-bar">
                  <span class="ed-f-label">{{ t('editFieldAltTitles') }}</span>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: seriesDraft.alternateTitlesLock }"
                    :aria-pressed="seriesDraft.alternateTitlesLock"
                    :aria-label="t('editLockAria', { label: t('editFieldAltTitles') })"
                    @click="seriesDraft.alternateTitlesLock = !seriesDraft.alternateTitlesLock"
                  >{{ seriesDraft.alternateTitlesLock ? '🔒' : '🔓' }}</button>
                </div>
                <div class="ed-pair-list" :class="{ changed: metadataChanges.changedFields.has('alternateTitles') }">
                  <div
                    v-for="(row, idx) in seriesDraft.alternateTitles"
                    :key="idx"
                    class="ed-pair-row"
                    :class="{ invalid: validationErrors[`alternateTitles.${idx}`] }"
                  >
                    <input v-model="row.label" :aria-label="t('editAltTitleLabel')" :placeholder="t('editAltTitleLabel')" @input="seriesDraft.alternateTitlesLock = true">
                    <input v-model="row.title" :aria-label="t('editAltTitleValue')" :placeholder="t('editAltTitleValue')" @input="seriesDraft.alternateTitlesLock = true">
                    <button type="button" class="ed-pair-del" :aria-label="t('editRemoveRow')" @click="removeAltTitle(idx)">×</button>
                    <p v-if="validationErrors[`alternateTitles.${idx}`]" class="ed-err" style="grid-column: 1 / -1">
                      {{ validationErrors[`alternateTitles.${idx}`] }}
                    </p>
                  </div>
                  <button type="button" class="ed-chip" style="justify-self: start" @click="addAltTitle">{{ t('editAddRow') }}</button>
                </div>
              </template>

              <template v-else-if="activeTab === 'tags'">
                <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('genres') }">
                  <label for="ed-s-genres">{{ t('editFieldGenres') }}</label>
                  <div class="ed-f-ctrl">
                    <TagChipInput
                      input-id="ed-s-genres"
                      :model-value="seriesDraft.genres"
                      :suggestions="availableGenres"
                      @update:model-value="seriesDraft.genres = $event; seriesDraft.genresLock = true"
                    />
                  </div>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: seriesDraft.genresLock }"
                    :aria-pressed="seriesDraft.genresLock"
                    :aria-label="t('editLockAria', { label: t('editFieldGenres') })"
                    @click="seriesDraft.genresLock = !seriesDraft.genresLock"
                  >{{ seriesDraft.genresLock ? '🔒' : '🔓' }}</button>
                </div>

                <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('tags') }">
                  <label for="ed-s-tags">{{ t('editFieldTags') }}</label>
                  <div class="ed-f-ctrl">
                    <TagChipInput
                      input-id="ed-s-tags"
                      :model-value="seriesDraft.tags"
                      :suggestions="availableTags"
                      @update:model-value="seriesDraft.tags = $event; seriesDraft.tagsLock = true"
                    />
                  </div>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: seriesDraft.tagsLock }"
                    :aria-pressed="seriesDraft.tagsLock"
                    :aria-label="t('editLockAria', { label: t('editFieldTags') })"
                    @click="seriesDraft.tagsLock = !seriesDraft.tagsLock"
                  >{{ seriesDraft.tagsLock ? '🔒' : '🔓' }}</button>
                </div>
              </template>

              <template v-else-if="activeTab === 'links'">
                <div class="ed-section-bar">
                  <span class="ed-f-label">{{ t('editFieldLinks') }}</span>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: seriesDraft.linksLock }"
                    :aria-pressed="seriesDraft.linksLock"
                    :aria-label="t('editLockAria', { label: t('editFieldLinks') })"
                    @click="seriesDraft.linksLock = !seriesDraft.linksLock"
                  >{{ seriesDraft.linksLock ? '🔒' : '🔓' }}</button>
                </div>
                <div class="ed-pair-list" :class="{ changed: metadataChanges.changedFields.has('links') }">
                  <div
                    v-for="(row, idx) in seriesDraft.links"
                    :key="idx"
                    class="ed-pair-row"
                    :class="{ invalid: validationErrors[`links.${idx}`] }"
                  >
                    <input v-model="row.label" :aria-label="t('editLinkLabel')" :placeholder="t('editLinkLabel')" @input="seriesDraft.linksLock = true">
                    <input v-model="row.url" :aria-label="t('editLinkUrl')" placeholder="https://..." @input="seriesDraft.linksLock = true">
                    <button type="button" class="ed-pair-del" :aria-label="t('editRemoveRow')" @click="removeSeriesLink(idx)">×</button>
                    <p v-if="validationErrors[`links.${idx}`]" class="ed-err" style="grid-column: 1 / -1">
                      {{ validationErrors[`links.${idx}`] }}
                    </p>
                  </div>
                  <button type="button" class="ed-chip" style="justify-self: start" @click="addSeriesLink">{{ t('editAddRow') }}</button>
                </div>
              </template>

              <template v-else-if="activeTab === 'sharing'">
                <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('sharingLabels') }">
                  <label for="ed-s-sharing">{{ t('editFieldSharingLabels') }}</label>
                  <div class="ed-f-ctrl">
                    <TagChipInput
                      input-id="ed-s-sharing"
                      :model-value="seriesDraft.sharingLabels"
                      :suggestions="availableSharingLabels"
                      @update:model-value="seriesDraft.sharingLabels = $event; seriesDraft.sharingLabelsLock = true"
                    />
                  </div>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: seriesDraft.sharingLabelsLock }"
                    :aria-pressed="seriesDraft.sharingLabelsLock"
                    :aria-label="t('editLockAria', { label: t('editFieldSharingLabels') })"
                    @click="seriesDraft.sharingLabelsLock = !seriesDraft.sharingLabelsLock"
                  >{{ seriesDraft.sharingLabelsLock ? '🔒' : '🔓' }}</button>
                </div>
              </template>
            </template>

            <!-- BOOK TABS -->
            <template v-else>
              <template v-if="activeTab === 'basic'">
                <p class="ed-hint">{{ t('editLockHint') }}</p>

                <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('title'), invalid: validationErrors.title }">
                  <label for="ed-b-title">{{ t('editFieldTitle') }}</label>
                  <div class="ed-f-ctrl">
                    <input id="ed-b-title" v-model="bookDraft.title" @input="bookDraft.titleLock = true">
                    <p v-if="validationErrors.title" class="ed-err">{{ validationErrors.title }}</p>
                  </div>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: bookDraft.titleLock }"
                    :aria-pressed="bookDraft.titleLock"
                    :aria-label="t('editLockAria', { label: t('editFieldTitle') })"
                    @click="bookDraft.titleLock = !bookDraft.titleLock"
                  >{{ bookDraft.titleLock ? '🔒' : '🔓' }}</button>
                </div>

                <div class="ed-row2">
                  <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('number'), invalid: validationErrors.number }">
                    <label for="ed-b-number">{{ t('editFieldNumber') }}</label>
                    <div class="ed-f-ctrl">
                      <input id="ed-b-number" v-model="bookDraft.number" @input="bookDraft.numberLock = true">
                      <p v-if="validationErrors.number" class="ed-err">{{ validationErrors.number }}</p>
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: bookDraft.numberLock }"
                      :aria-pressed="bookDraft.numberLock"
                      :aria-label="t('editLockAria', { label: t('editFieldNumber') })"
                      @click="bookDraft.numberLock = !bookDraft.numberLock"
                    >{{ bookDraft.numberLock ? '🔒' : '🔓' }}</button>
                  </div>

                  <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('numberSort'), invalid: validationErrors.numberSort }">
                    <label for="ed-b-numbersort">{{ t('editFieldNumberSort') }}</label>
                    <div class="ed-f-ctrl">
                      <input id="ed-b-numbersort" v-model="bookDraft.numberSort" type="text" inputmode="decimal" @input="bookDraft.numberSortLock = true">
                      <p v-if="validationErrors.numberSort" class="ed-err">{{ validationErrors.numberSort }}</p>
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: bookDraft.numberSortLock }"
                      :aria-pressed="bookDraft.numberSortLock"
                      :aria-label="t('editLockAria', { label: t('editFieldNumberSort') })"
                      @click="bookDraft.numberSortLock = !bookDraft.numberSortLock"
                    >{{ bookDraft.numberSortLock ? '🔒' : '🔓' }}</button>
                  </div>
                </div>

                <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('summary') }">
                  <label for="ed-b-summary">{{ t('editFieldSummary') }}</label>
                  <div class="ed-f-ctrl">
                    <textarea id="ed-b-summary" v-model="bookDraft.summary" @input="bookDraft.summaryLock = true" />
                  </div>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: bookDraft.summaryLock }"
                    :aria-pressed="bookDraft.summaryLock"
                    :aria-label="t('editLockAria', { label: t('editFieldSummary') })"
                    @click="bookDraft.summaryLock = !bookDraft.summaryLock"
                  >{{ bookDraft.summaryLock ? '🔒' : '🔓' }}</button>
                </div>

                <div class="ed-row2">
                  <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('releaseDate'), invalid: validationErrors.releaseDate }">
                    <label for="ed-b-releasedate">{{ t('editFieldReleaseDate') }}</label>
                    <div class="ed-f-ctrl">
                      <input id="ed-b-releasedate" v-model="bookDraft.releaseDate" type="text" placeholder="YYYY-MM-DD" @input="bookDraft.releaseDateLock = true">
                      <p v-if="validationErrors.releaseDate" class="ed-err">{{ validationErrors.releaseDate }}</p>
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: bookDraft.releaseDateLock }"
                      :aria-pressed="bookDraft.releaseDateLock"
                      :aria-label="t('editLockAria', { label: t('editFieldReleaseDate') })"
                      @click="bookDraft.releaseDateLock = !bookDraft.releaseDateLock"
                    >{{ bookDraft.releaseDateLock ? '🔒' : '🔓' }}</button>
                  </div>

                  <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('isbn'), invalid: validationErrors.isbn }">
                    <label for="ed-b-isbn">{{ t('editFieldIsbn') }}</label>
                    <div class="ed-f-ctrl">
                      <input id="ed-b-isbn" v-model="bookDraft.isbn" type="text" placeholder="978-2-20-504375-4" @input="bookDraft.isbnLock = true">
                      <p v-if="validationErrors.isbn" class="ed-err">{{ validationErrors.isbn }}</p>
                    </div>
                    <button
                      type="button"
                      class="ed-lock"
                      :class="{ on: bookDraft.isbnLock }"
                      :aria-pressed="bookDraft.isbnLock"
                      :aria-label="t('editLockAria', { label: t('editFieldIsbn') })"
                      @click="bookDraft.isbnLock = !bookDraft.isbnLock"
                    >{{ bookDraft.isbnLock ? '🔒' : '🔓' }}</button>
                  </div>
                </div>
              </template>

              <template v-else-if="activeTab === 'authors'">
                <div class="ed-section-bar">
                  <span class="ed-f-label">{{ t('editFieldAuthors') }}</span>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: bookDraft.authorsLock }"
                    :aria-pressed="bookDraft.authorsLock"
                    :aria-label="t('editLockAria', { label: t('editFieldAuthors') })"
                    @click="bookDraft.authorsLock = !bookDraft.authorsLock"
                  >{{ bookDraft.authorsLock ? '🔒' : '🔓' }}</button>
                </div>
                <div class="ed-pair-list" :class="{ changed: metadataChanges.changedFields.has('authors') }">
                  <div
                    v-for="(row, idx) in bookDraft.authors"
                    :key="idx"
                    class="ed-pair-row"
                    :class="{ invalid: validationErrors[`authors.${idx}`] }"
                  >
                    <select v-model="row.role" :aria-label="t('editAuthorRole')" @change="bookDraft.authorsLock = true">
                      <option v-for="role in allAuthorRoles" :key="role" :value="role">{{ roleLabels[role] ?? role }}</option>
                    </select>
                    <input
                      v-model="row.name"
                      :aria-label="t('editAuthorName')"
                      :list="availableAuthors.length ? 'ed-author-names' : undefined"
                      :placeholder="t('editAuthorName')"
                      @input="bookDraft.authorsLock = true"
                    >
                    <button type="button" class="ed-pair-del" :aria-label="t('editRemoveAuthor')" @click="removeBookAuthor(idx)">×</button>
                    <p v-if="validationErrors[`authors.${idx}`]" class="ed-err" style="grid-column: 1 / -1">
                      {{ validationErrors[`authors.${idx}`] }}
                    </p>
                  </div>
                  <datalist v-if="availableAuthors.length" id="ed-author-names">
                    <option v-for="name in availableAuthors" :key="name" :value="name" />
                  </datalist>
                  <button type="button" class="ed-chip" style="justify-self: start" @click="addBookAuthor">{{ t('editAddRow') }}</button>
                </div>
              </template>

              <template v-else-if="activeTab === 'tags'">
                <div class="ed-f" :class="{ changed: metadataChanges.changedFields.has('tags') }">
                  <label for="ed-b-tags">{{ t('editFieldTags') }}</label>
                  <div class="ed-f-ctrl">
                    <TagChipInput
                      input-id="ed-b-tags"
                      :model-value="bookDraft.tags"
                      :suggestions="availableTags"
                      @update:model-value="bookDraft.tags = $event; bookDraft.tagsLock = true"
                    />
                  </div>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: bookDraft.tagsLock }"
                    :aria-pressed="bookDraft.tagsLock"
                    :aria-label="t('editLockAria', { label: t('editFieldTags') })"
                    @click="bookDraft.tagsLock = !bookDraft.tagsLock"
                  >{{ bookDraft.tagsLock ? '🔒' : '🔓' }}</button>
                </div>
              </template>

              <template v-else-if="activeTab === 'links'">
                <div class="ed-section-bar">
                  <span class="ed-f-label">{{ t('editFieldLinks') }}</span>
                  <button
                    type="button"
                    class="ed-lock"
                    :class="{ on: bookDraft.linksLock }"
                    :aria-pressed="bookDraft.linksLock"
                    :aria-label="t('editLockAria', { label: t('editFieldLinks') })"
                    @click="bookDraft.linksLock = !bookDraft.linksLock"
                  >{{ bookDraft.linksLock ? '🔒' : '🔓' }}</button>
                </div>
                <div class="ed-pair-list" :class="{ changed: metadataChanges.changedFields.has('links') }">
                  <div
                    v-for="(row, idx) in bookDraft.links"
                    :key="idx"
                    class="ed-pair-row"
                    :class="{ invalid: validationErrors[`links.${idx}`] }"
                  >
                    <input v-model="row.label" :aria-label="t('editLinkLabel')" :placeholder="t('editLinkLabel')" @input="bookDraft.linksLock = true">
                    <input v-model="row.url" :aria-label="t('editLinkUrl')" placeholder="https://..." @input="bookDraft.linksLock = true">
                    <button type="button" class="ed-pair-del" :aria-label="t('editRemoveRow')" @click="removeBookLink(idx)">×</button>
                    <p v-if="validationErrors[`links.${idx}`]" class="ed-err" style="grid-column: 1 / -1">
                      {{ validationErrors[`links.${idx}`] }}
                    </p>
                  </div>
                  <button type="button" class="ed-chip" style="justify-self: start" @click="addBookLink">{{ t('editAddRow') }}</button>
                </div>
              </template>
            </template>

            <PosterEditorTab
              v-if="activeTab === 'poster' && entityId"
              :entity="entity"
              :entity-id="entityId"
              :source-book="sourceBook"
              :oneshot="entity === 'series' ? Boolean(series?.oneshot) : false"
              :thumbnails="thumbnails"
              :loading="thumbsLoading"
              :load-error="thumbsError"
              :model-value="posterDraft"
              @update:model-value="posterDraft = $event"
              @error="posterError = $event"
            />
            <p v-if="posterError" class="ed-err" role="alert">{{ posterError }}</p>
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
            <template v-if="metadataChanges.totalCount > 0">
              {{ t('editFooterChanged', { count: metadataChanges.totalCount }) }}
            </template>
            <template v-else-if="posterChanged">
              {{ t('editFooterCoverChanged') }}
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
