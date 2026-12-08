<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from 'vue'
import { listSeriesBooks, pageThumbnail, type Book } from '../../api/books'
import { canStream } from '../../api/users'
import { currentUser } from '../../router'
import { seriesThumbnail, type Series } from '../../api/series'
import { seriesRoute } from '../../lib/catalog'
import { useCoverPress } from '../../lib/cover-press'
import { seriesArrival } from '../../lib/wall-arrivals'
import { t } from '../../i18n'
import CoverImage from './CoverImage.vue'
import CatalogBadges from './CatalogBadges.vue'
import CatalogDirectRead from './CatalogDirectRead.vue'

const props = defineProps<{
  series: Series; title: string; favorite?: boolean; editable?: boolean; editing?: boolean
  list?: boolean; libraryLabel?: string
}>()
const authorNames = computed(() => [...new Set(props.series.booksMetadata.authors.map(author => author.name))].join(' · '))
const emit = defineEmits<{ edit: [] }>()
const press = useCoverPress(() => { cancelHover(); emit('edit') })

function startPress(event: PointerEvent) {
  if (props.editable && !props.editing) {
    cancelHover()
    press.start(event)
  }
}

function openEdit(event: MouseEvent) {
  if (!props.editable) return
  event.preventDefault()
  press.cancel()
  cancelHover()
  emit('edit')
}
const preview = ref('')
const directBook = ref<Book>()
let requested = false
let timer: number | undefined
const controller = new AbortController()

function loadCardActions(event?: PointerEvent) {
  if (props.editing || props.series.deleted || requested || (event && event.pointerType !== 'mouse')
      || !matchMedia('(hover: hover) and (pointer: fine)').matches) return
  cancelHover()
  timer = window.setTimeout(async () => {
    requested = true
    const query = new URLSearchParams({
      size: '1', sort: 'metadata.numberSort,asc', media_status: 'READY', deleted: 'false',
    })
    const signal = controller.signal
    try {
      const first = (await listSeriesBooks(props.series.id, query, signal)).content[0]
      if (signal.aborted) return
      if (first?.media.pagesCount && !matchMedia('(prefers-reduced-motion: reduce)').matches) {
        preview.value = pageThumbnail(first.id, 1)
      }
      if (!first || !canStream(currentUser.value)) return
      if (props.series.booksInProgressCount > 0) {
        query.set('read_status', 'IN_PROGRESS')
        query.set('sort', 'readProgress.readDate,desc')
        const active = (await listSeriesBooks(props.series.id, query, signal)).content[0]
        if (signal.aborted) return
        if (active) { directBook.value = active; return }
      }
      if (first.readProgress?.completed && props.series.booksUnreadCount > 0) {
        query.set('read_status', 'UNREAD')
        query.set('sort', 'metadata.numberSort,asc')
        const unread = (await listSeriesBooks(props.series.id, query, signal)).content[0]
        if (signal.aborted) return
        directBook.value = unread ?? first
      } else {
        directBook.value = first
      }
    } catch {
      if (!signal.aborted) requested = false
    }
  }, 180)
}

function cancelHover() {
  window.clearTimeout(timer)
}
onBeforeUnmount(() => {
  cancelHover()
  controller.abort()
})
</script>

<template>
  <div class="series-card-area catalog-card-actions" @pointerenter="loadCardActions($event)"
    @pointerleave="cancelHover" @focusin="loadCardActions()">
    <RouterLink :to="seriesRoute(series.id)" class="series-card" :class="{ 'wall-list-row': list }" :tabindex="editing ? -1 : undefined"
      @click.capture="event => { if (editing) { event.preventDefault(); event.stopImmediatePropagation() } }">
      <span class="frame" :class="{ 'has-preview': preview && !editing, 'is-editing': editing, 'is-editable': editable }"
        @pointerdown="startPress" @pointermove="press.move" @pointerup="press.cancel" @pointercancel="press.cancel"
        @pointerleave="press.cancel" @contextmenu="openEdit" @dragstart="event => { if (editable) event.preventDefault() }">
        <CoverImage v-if="preview" class="peek" :src="preview" />
        <CoverImage class="front" :src="series.booksCount ? seriesThumbnail(series.id) : undefined"
          :new-since="seriesArrival(series)" :small-ribbon="list" :library-label="list ? undefined : libraryLabel" />
        <CatalogBadges :read="series.booksCount > 0 && series.booksReadCount === series.booksCount"
          :unread="series.booksUnreadCount" :favorite="favorite" />
        <span v-if="!list && series.booksInProgressCount > 0" class="bubble">{{ t('reading') }}</span>
      </span>
      <template v-if="list">
        <span class="wall-row-title"><strong>{{ title }}</strong><small v-if="libraryLabel" class="meta">{{ libraryLabel }}</small></span>
        <span class="wall-row-author">{{ authorNames }}</span>
        <span class="meta">{{ t('wallVolumeCount', { count: series.booksCount }) }}</span>
        <span class="meta">{{ series.booksInProgressCount ? t('reading') : t('seriesReadStat', { read: series.booksReadCount, total: series.booksCount }) }}</span>
      </template>
      <template v-else>
        <strong>{{ title }}</strong>
        <span class="meta">{{ t('bookCount', { count: series.booksCount }) }}</span>
      </template>
    </RouterLink>
    <CatalogDirectRead v-if="directBook && !editing" :book="directBook" />
  </div>
</template>

<style scoped>
.series-card-area { position: relative; min-width: 0; }
.series-card { display: grid; align-content: start; gap: 4px; min-width: 0; }
.wall-list-row .front { border-width: 1px; box-shadow: none; }
.wall-list-row .peek, .wall-list-row .catalog-badges { display: none; }
.frame { position: relative; display: block; isolation: isolate; }
.front { position: relative; border: 2px solid var(--ink); box-shadow: var(--shadow-sm); transition: transform 260ms var(--snap); }
.peek { position: absolute; inset: 0; border: 2px solid var(--ink); }
strong { overflow-wrap: anywhere; font: 600 14px/1.35 var(--serif); margin-top: 5px; }
.series-card:hover strong { color: var(--hanko); }
.bubble { position: absolute; bottom: 8px; right: 5px; padding: 2px 6px; border: 1px solid var(--ink); border-radius: 100%; background: var(--raised); font-size: 10px; }
.is-editable { user-select: none; -webkit-touch-callout: none; }
@media (prefers-reduced-motion: no-preference) {
  .is-editing .front { animation: edit-wobble 320ms ease-in-out infinite alternate; }
  @keyframes edit-wobble { from { rotate: -1deg; } to { rotate: 1deg; } }
}
@media (hover: hover) and (prefers-reduced-motion: no-preference) {
  .series-card:not(.wall-list-row) .has-preview:hover .front { transform: translateX(-10%) rotate(-5deg); }
}
@media (prefers-reduced-motion: reduce) {
  .front { transition: none; }
}
</style>
