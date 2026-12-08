<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { bookThumbnail, listSeriesBooks } from '../api/books'
import { describeApiError } from '../api/client'
import { updateBookState, updateSeriesState } from '../api/personal'
import { seriesThumbnail } from '../api/series'
import { personalEntries, type PersonalTab, type TriageEntry } from '../api/triage'
import { canStream } from '../api/users'
import CoverImage from '../components/catalog/CoverImage.vue'
import EditBar from '../components/triage/EditBar.vue'
import EditMark from '../components/triage/EditMark.vue'
import TriageNav from '../components/triage/TriageNav.vue'
import { bookRoute, readerRoute, resumeBook, seriesRoute } from '../lib/catalog'
import { useCoverPress } from '../lib/cover-press'
import { t } from '../i18n'
import { currentUser } from '../router'

const route = useRoute()
const router = useRouter()
const library = computed(() => typeof route.query.library === 'string' ? route.query.library : 'all')
const tabs = ['hidden', 'want', 'favorite'] as const
const copy = {
  hidden: { count: 'triageHiddenCount', edit: 'triageHiddenEdit', empty: 'triageHiddenEmpty', remove: 'triageRestore' },
  want: { count: 'triageWantCount', edit: 'triageWantEdit', empty: 'triageWantEmpty', remove: 'triageRemoveWant' },
  favorite: { count: 'triageFavoriteCount', edit: 'triageFavoriteEdit', empty: 'triageFavoriteEmpty', remove: 'triageRemoveFavorite' },
} as const
const tab = ref<PersonalTab>('hidden')
const lists = ref<Record<PersonalTab, TriageEntry[]>>({ hidden: [], want: [], favorite: [] })
const rows = computed(() => lists.value[tab.value])
const loading = ref(true)
const editing = ref(false)
const mutating = ref(false)
const error = ref('')
const revision = ref(0)
const press = useCoverPress(() => { editing.value = true })
const reading = new AbortController()
const directRead = computed(() => tab.value === 'want' && canStream(currentUser.value))
let openingSeries = false
onBeforeUnmount(() => reading.abort())

watch([library, revision], async ([id], _, onCleanup) => {
  if (route.name !== 'hidden') return
  const request = new AbortController()
  onCleanup(() => request.abort())
  editing.value = false
  loading.value = true
  error.value = ''
  try {
    const [hidden, want, favorite] = await Promise.all(tabs.map(key => personalEntries(key, id, request.signal)))
    if (!request.signal.aborted) lists.value = { hidden, want, favorite }
  } catch (cause) {
    if (!request.signal.aborted) error.value = describeApiError(cause)
  } finally {
    if (!request.signal.aborted) loading.value = false
  }
}, { immediate: true })

async function remove(item: TriageEntry) {
  if (mutating.value) return
  const key = tab.value
  const id = library.value
  const update = item.kind === 'series' ? updateSeriesState : updateBookState
  mutating.value = true
  error.value = ''
  try {
    await update(item.id, { [key]: false })
    if (id === library.value) {
      lists.value[key] = lists.value[key].filter(row => row.kind !== item.kind || row.id !== item.id)
      if (!lists.value[key].length) editing.value = false
    }
  } catch (cause) {
    if (id === library.value) error.value = describeApiError(cause)
  } finally {
    mutating.value = false
  }
}

function entryLink(item: TriageEntry) {
  if (item.kind === 'series') return seriesRoute(item.id)
  return directRead.value ? readerRoute(item.id, undefined) : bookRoute(item.id)
}

async function openEntry(event: MouseEvent, item: TriageEntry) {
  if (editing.value) {
    event.preventDefault()
    event.stopImmediatePropagation()
    return
  }
  if (!directRead.value || item.kind !== 'series' || item.empty ||
      event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
  event.preventDefault()
  if (openingSeries) return
  openingSeries = true
  const from = route.fullPath
  const fromTab = tab.value
  let target = seriesRoute(item.id)
  try {
    const query = new URLSearchParams({ unpaged: 'true', deleted: 'false', sort: 'metadata.numberSort,asc' })
    const { content } = await listSeriesBooks(item.id, query, reading.signal)
    const book = resumeBook(content)
    if (book) target = readerRoute(book.id, undefined)
  } catch {
    // The detail route remains available when the series cannot supply a readable volume.
  } finally {
    openingSeries = false
  }
  if (!reading.signal.aborted && route.fullPath === from && tab.value === fromTab && !editing.value) await router.push(target)
}
</script>

<template>
  <section class="personal-lists">
    <TriageNav :library="library" />
    <h1>{{ t('triageList') }}</h1>
    <div class="list-controls">
      <div class="tabs" role="group" :aria-label="t('triageList')">
        <button v-for="key in tabs" :key="key" type="button" :aria-pressed="tab === key" :disabled="mutating"
          @click="tab = key; editing = false; press.cancel()">
          {{ loading ? t(key) : t(copy[key].count, { count: lists[key].length }) }}
        </button>
      </div>
      <button v-if="rows.length && !loading && !editing" type="button" class="edit" @click="editing = true">{{ t('triageEdit') }}</button>
    </div>
    <EditBar v-if="editing" :message="t(copy[tab].edit)" @done="editing = false" />
    <p v-if="loading" role="status">{{ t('loading') }}</p>
    <p v-if="error" role="alert">{{ error }} <button class="edit" type="button" @click="revision++">{{ t('triageRetry') }}</button></p>
    <p v-if="!loading && !error && !rows.length" class="empty">{{ t(copy[tab].empty) }}</p>
    <div v-if="!loading && rows.length" class="list-grid" :class="{ editing }">
      <div v-for="item in rows" :key="item.kind + item.id" class="list-cell">
        <RouterLink :to="entryLink(item)" :tabindex="editing ? -1 : undefined" @click.capture="openEntry($event, item)">
          <CoverImage class="list-cover" :src="item.empty ? undefined : item.kind === 'series' ? seriesThumbnail(item.id) : bookThumbnail(item.id)"
            @pointerdown="(event: PointerEvent) => { if (!editing) press.start(event) }" @pointermove="press.move"
            @pointerup="press.cancel" @pointercancel="press.cancel" @pointerleave="press.cancel"
            @dragstart.prevent @contextmenu.prevent="press.cancel(); editing = true" />
          <strong>{{ item.title }}</strong>
        </RouterLink>
        <EditMark v-if="editing" restore :disabled="mutating"
          :label="t(copy[tab].remove, { title: item.title })" @click="remove(item)" />
        <button v-else-if="tab === 'hidden'" type="button" class="list-recover" :disabled="mutating"
          :aria-label="t('triageRestore', { title: item.title })" @click="remove(item)">
          <span>{{ t('triageRecover') }}</span>
        </button>
      </div>
    </div>
  </section>
</template>

<style scoped>
.personal-lists { container: personal-lists / inline-size; }
h1 { font: clamp(28px, 4cqw, 44px)/1.15 var(--serif); margin-block: 0 14px; }
.list-controls, .tabs { display: flex; flex-wrap: wrap; gap: 8px; }
.list-controls { justify-content: space-between; align-items: center; margin-bottom: 16px; }
.tabs button, .edit { min-height: 44px; padding-inline: 12px; border: 1px solid var(--ink); border-radius: var(--btn-radius); background: var(--raised); }
.tabs [aria-pressed=true] { background: var(--ink); color: var(--paper); }
.list-grid { display: grid; grid-template-columns: repeat(8, minmax(0, 1fr)); gap: calc(18px + var(--gap) - 16px) var(--gap); padding: 8px 5px 20px; }
.list-cell { position: relative; min-width: 0; }
.list-recover { position: absolute; inset-block-start: 2px; inset-inline-end: 2px; min-height: 44px; padding: 4px; }
.list-recover span { display: block; padding: 3px 7px; border: 1px solid var(--ink); background: var(--raised); font-size: 12px; }
.list-recover:hover span { color: var(--hanko); border-color: var(--hanko); }
.list-cover { border: 2px solid var(--ink); box-shadow: var(--shadow-sm); user-select: none; -webkit-touch-callout: none; }
strong { display: -webkit-box; margin-top: 6px; -webkit-box-orient: vertical; -webkit-line-clamp: 2; overflow: hidden; overflow-wrap: anywhere; font: 600 13px/1.3 var(--serif); }
.empty { border: 2px dashed var(--ink); background: var(--raised); text-align: center; padding: 40px 12px; font: 22px var(--serif); }
[role=alert] { color: var(--error-text); margin-bottom: 12px; }
@container personal-lists (max-width: 1050px) { .list-grid { grid-template-columns: repeat(7, minmax(0, 1fr)); } }
@container personal-lists (max-width: 850px) { .list-grid { grid-template-columns: repeat(6, minmax(0, 1fr)); } }
@container personal-lists (max-width: 560px) { .list-grid { grid-template-columns: repeat(4, minmax(0, 1fr)); gap: calc(12px + var(--gap) - 16px) calc(10px + var(--gap) - 16px); } }
@media (prefers-reduced-motion: no-preference) {
  .editing .list-cover { animation: wobble 320ms ease-in-out infinite alternate; }
  .editing .list-cell:nth-child(2n) .list-cover { animation-delay: -160ms; }
  @keyframes wobble { from { rotate: -1deg; } to { rotate: 1deg; } }
}
</style>
