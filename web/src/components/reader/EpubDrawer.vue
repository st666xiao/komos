<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { bookThumbnail, type Book } from '../../api/books'
import { t } from '../../i18n'
import {
  ANNOTATION_LIMIT,
  type EpubAnnotation,
  type EpubPosition,
  type EpubReaderSettings,
  type EpubSearchHit,
  type RawWebPubLink,
} from '../../lib/epub'
import EpubTocTree from './EpubTocTree.vue'
import EpubTypographyPane from './EpubTypographyPane.vue'

export type DrawerTab = 'toc' | 'landmarks' | 'page-list' | 'vols' | 'bm' | 'sr' | 'type'

const props = defineProps<{
  open: boolean
  tab: DrawerTab
  toc: RawWebPubLink[]
  landmarks: RawWebPubLink[]
  pageList: RawWebPubLink[]
  positions: EpubPosition[]
  currentHref: string
  currentPosition: number
  currentPercent: number
  currentBookId: string
  seriesTitle: string
  seriesBooks: Book[]
  prevVolume?: Book
  nextVolume?: Book
  readlist?: { id: string; name: string; total: number; index: number }
  readlistPrev?: Book
  readlistNext?: Book
  annotations: EpubAnnotation[]
  searchQuery: string
  searching: boolean
  searchProgress: { done: number; total: number }
  searchResults: EpubSearchHit[]
  searchDone: boolean
  settings: EpubReaderSettings
  verticalActive: boolean
  cjkBook: boolean
  fontFamilies: string[]
}>()

const emit = defineEmits<{
  close: []
  tab: [DrawerTab]
  jumpHref: [href: string]
  jumpBook: [book: Book]
  addBookmark: []
  jumpAnnotation: [EpubAnnotation]
  deleteAnnotation: [id: string]
  updateNote: [id: string, note: string]
  search: [query: string]
  cancelSearch: []
  jumpSearch: [EpubSearchHit]
  updateSetting: [patch: Partial<EpubReaderSettings>]
  toggleVertical: []
}>()

const seriesIndex = computed(() => props.seriesBooks.findIndex(b => b.id === props.currentBookId))

function volLabel(book: Book) {
  return book.metadata.title || book.name
}

function volProgress(book: Book) {
  if (book.readProgress?.completed) return t('epubVolumeRead')
  if (!book.readProgress) return t('epubVolumeUnread')
  const total = Math.max(1, book.media.pagesCount || 1)
  const p = Math.max(0, Math.min(100, Math.round((book.readProgress.page / total) * 100)))
  return t('epubVolumeReading', { percent: p })
}

const queryInput = ref(props.searchQuery)
watch(() => props.searchQuery, value => { queryInput.value = value })

const tocMounted = ref(props.open && props.tab === 'toc')
watch(
  () => [props.open, props.tab] as const,
  ([open, tab]) => {
    if (open && tab === 'toc') tocMounted.value = true
  },
  { immediate: true },
)

const editingId = ref<string>()
const noteDraft = ref('')

function startEdit(item: EpubAnnotation) {
  editingId.value = item.id
  noteDraft.value = item.note
}

function saveEdit(id: string) {
  emit('updateNote', id, noteDraft.value.trim())
  editingId.value = undefined
}

function submitSearch() {
  emit('search', queryInput.value)
}

function formatTime(iso: string) {
  if (!iso) return ''
  return iso.slice(0, 16).replace('T', ' ')
}
</script>

<template>
  <aside class="epub-chrome epub-drawer" :class="{ open }" :aria-hidden="!open" :inert="!open">
    <nav class="epub-dtabs" :aria-label="t('epubToc')">
      <button type="button" :aria-pressed="['toc', 'landmarks', 'page-list'].includes(tab)" @click="emit('tab', 'toc')">{{ t('epubToc') }}</button>
      <button type="button" :aria-pressed="tab === 'vols'" @click="emit('tab', 'vols')">{{ t('epubVolumes') }}</button>
      <button type="button" :aria-pressed="tab === 'bm'" @click="emit('tab', 'bm')">{{ t('epubBookmarks') }}</button>
      <button type="button" :aria-pressed="tab === 'sr'" @click="emit('tab', 'sr')">{{ t('epubSearch') }}</button>
      <button type="button" :aria-pressed="tab === 'type'" @click="emit('tab', 'type')">{{ t('epubTypography') }}</button>
      <button type="button" class="epub-drawer-x" :aria-label="t('readerClose')" @click="emit('close')">×</button>
    </nav>

    <div class="epub-dbody">
      <div v-show="['toc', 'landmarks', 'page-list'].includes(tab)">
        <div v-if="landmarks.length || pageList.length" class="epub-nav-modes">
          <button v-if="landmarks.length" type="button" :aria-pressed="tab === 'landmarks'" @click="emit('tab', 'landmarks')">{{ t('epubLandmarks') }}</button>
          <button v-if="pageList.length" type="button" :aria-pressed="tab === 'page-list'" @click="emit('tab', 'page-list')">{{ t('epubPageList') }}</button>
        </div>
        <EpubTocTree
          v-if="tocMounted && toc.length"
          v-show="tab === 'toc'"
          :items="toc"
          :positions="positions"
          :current-href="currentHref"
          :current-position="currentPosition"
          @select="emit('jumpHref', $event)"
        />
        <EpubTocTree
          v-if="tab === 'landmarks' || tab === 'page-list'"
          :items="tab === 'landmarks' ? landmarks : pageList"
          :positions="positions"
          :current-href="currentHref"
          :current-position="currentPosition"
          :show-position="false"
          @select="emit('jumpHref', $event)"
        />
        <p v-if="tab === 'toc'" class="epub-dnote">{{ t('epubTocNote') }}</p>
      </div>

      <div v-show="tab === 'vols'" class="epub-vols-pane">
        <div v-if="readlist" class="epub-vol-ctx">
          <div class="epub-vol-kicker">
            <span>{{ t('epubFromReadlist') }}</span>
            <span v-if="readlist.index >= 0">{{ readlist.index + 1 }} / {{ readlist.total }}</span>
          </div>
          <h4>{{ readlist.name }}</h4>
          <div class="epub-vol-nav">
            <button
              type="button"
              :class="{ off: !readlistPrev }"
              :disabled="!readlistPrev"
              @click="readlistPrev && emit('jumpBook', readlistPrev)"
            >
              <span>{{ t('epubListPrevBook') }}</span>
              <b>{{ readlistPrev ? volLabel(readlistPrev) : t('epubNoPrev') }}</b>
            </button>
            <button
              type="button"
              :class="{ off: !readlistNext }"
              :disabled="!readlistNext"
              @click="readlistNext && emit('jumpBook', readlistNext)"
            >
              <span>{{ t('epubListNextBook') }}</span>
              <b>{{ readlistNext ? volLabel(readlistNext) : t('epubNoNext') }}</b>
            </button>
          </div>
        </div>

        <div class="epub-vol-ctx">
          <div class="epub-vol-kicker">
            <span>{{ t('epubFromSeries') }}</span>
            <span v-if="seriesIndex >= 0">{{ seriesIndex + 1 }} / {{ seriesBooks.length }}</span>
          </div>
          <h4>{{ seriesTitle }}</h4>
          <div class="epub-vol-nav">
            <button
              type="button"
              :class="{ off: !prevVolume }"
              :disabled="!prevVolume"
              @click="prevVolume && emit('jumpBook', prevVolume)"
            >
              <span>{{ t('epubPrevVolume') }}</span>
              <b>{{ prevVolume ? volLabel(prevVolume) : t('epubNoPrev') }}</b>
            </button>
            <button
              type="button"
              :class="{ off: !nextVolume }"
              :disabled="!nextVolume"
              @click="nextVolume && emit('jumpBook', nextVolume)"
            >
              <span>{{ t('epubNextVolume') }}</span>
              <b>{{ nextVolume ? volLabel(nextVolume) : t('epubNoNext') }}</b>
            </button>
          </div>
        </div>

        <div class="epub-vols">
          <button
            v-for="vol in seriesBooks"
            :key="vol.id"
            type="button"
            class="epub-vol-row"
            :class="{ on: vol.id === currentBookId }"
            @click="vol.id !== currentBookId && emit('jumpBook', vol)"
          >
            <span class="epub-vol-cov" :class="{ read: vol.readProgress?.completed }">
              <img :src="bookThumbnail(vol.id)" alt="" loading="lazy">
            </span>
            <span class="epub-vol-title">{{ volLabel(vol) }}</span>
            <span class="epub-vol-meta">{{ vol.id === currentBookId ? `${currentPercent}%` : volProgress(vol) }}</span>
          </button>
        </div>
      </div>

      <div v-show="tab === 'bm'">
        <div class="epub-bm-head">
          <button type="button" class="epub-btn-outline" @click="emit('addBookmark')">{{ t('epubAddBookmark') }}</button>
          <span class="epub-bm-count">{{ t('epubAnnotationsLimit', { count: annotations.length, max: ANNOTATION_LIMIT }) }}</span>
        </div>
        <div class="epub-bml">
          <p v-if="!annotations.length" class="epub-dnote">{{ t('epubAnnotationsEmpty') }}</p>
          <article v-for="item in annotations" :key="item.id" class="epub-bm-item">
            <a href="#" @click.prevent="emit('jumpAnnotation', item)">
              <q v-if="item.quote">{{ item.quote }}</q>
              <p v-if="item.note && editingId !== item.id" class="epub-bm-note">{{ item.note }}</p>
              <span class="epub-bm-meta">
                <b :data-color="item.kind === 'highlight' ? item.color : undefined">
                  {{ t(item.kind === 'highlight' ? 'epubHighlightKind' : 'epubBookmarkKind') }}
                </b>
                <template v-if="item.chapterTitle"> · {{ item.chapterTitle }}</template>
                · {{ t('epubPositionAt', { position: item.locator.locations.position ?? 1 }) }}
                <template v-if="item.createdAt"> · {{ formatTime(item.createdAt) }}</template>
              </span>
            </a>
            <form v-if="editingId === item.id" class="epub-note-form" @submit.prevent="saveEdit(item.id)">
              <input v-model="noteDraft" type="text" maxlength="600" :placeholder="t('epubNotePlaceholder')" :aria-label="t('epubEditNote')">
              <button type="submit">{{ t('save') }}</button>
              <button type="button" @click="editingId = undefined">{{ t('cancel') }}</button>
            </form>
            <div class="epub-bm-actions">
              <button type="button" @click="startEdit(item)">{{ t('epubEditNote') }}</button>
              <button type="button" @click="emit('deleteAnnotation', item.id)">{{ t('epubDelete') }}</button>
            </div>
          </article>
        </div>
        <p class="epub-dnote">{{ t('epubAnnotationsNote') }}</p>
      </div>

      <div v-show="tab === 'sr'">
        <div class="epub-sr">
          <form class="epub-sr-form" @submit.prevent="submitSearch">
            <input v-model="queryInput" type="search" :placeholder="t('epubSearchPlaceholder')" :aria-label="t('epubSearch')">
            <button v-if="searching" type="button" @click="emit('cancelSearch')">{{ t('cancel') }}</button>
            <button v-else type="submit">{{ t('epubSearch') }}</button>
          </form>
          <p v-if="searching" class="epub-dnote">{{ t('epubSearchProgress', searchProgress) }}</p>
          <p v-else-if="searchDone" class="epub-dnote">
            {{ searchResults.length ? t('epubSearchSummary', { count: searchResults.length }) : t('epubSearchEmpty') }}
          </p>
          <div class="epub-sr-res">
            <a v-for="hit in searchResults" :key="hit.id" href="#" @click.prevent="emit('jumpSearch', hit)">
              <span>{{ hit.chapterTitle }} · {{ t('epubPositionAt', { position: hit.position }) }}</span>
              {{ hit.before }}<mark>{{ hit.match }}</mark>{{ hit.after }}
            </a>
          </div>
        </div>
        <p class="epub-dnote">{{ t('epubSearchNote') }}</p>
      </div>

      <div v-show="tab === 'type'">
        <EpubTypographyPane
          :settings="settings"
          :vertical-active="verticalActive"
          :cjk-book="cjkBook"
          :font-families="fontFamilies"
          @update-setting="emit('updateSetting', $event)"
          @toggle-vertical="emit('toggleVertical')"
        />
      </div>
    </div>
  </aside>
</template>
