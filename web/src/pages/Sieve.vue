<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
import { bookThumbnail, getBook, pageThumbnail, type Book } from '../api/books'
import { describeApiError } from '../api/client'
import { updateBookState } from '../api/personal'
import type { SearchHit } from '../api/search'
import { sieveCandidates, type SieveSource } from '../api/triage'
import CoverImage from '../components/catalog/CoverImage.vue'
import TriageNav from '../components/triage/TriageNav.vue'
import { sieveSwipe } from '../lib/sieve-gesture'
import { localDay, sieveToday, type SieveAction } from '../lib/sieve-today'
import { currentUser } from '../router'
import { t } from '../i18n'

const route = useRoute()
const library = computed(() => typeof route.query.library === 'string' ? route.query.library : 'all')
const ownPath = route.path
const user = currentUser.value!.id
const sources = { new: 'newArrivals', unread: 'triageUnread', all: 'triageAll' } as const
const source = ref<SieveSource>('new')
const deck = ref<SearchHit[]>([])
const card = computed(() => deck.value[0])
const loading = ref(false)
const saving = ref(false)
const error = ref('')
const loadFailed = ref(false)
const later = { new: new Set<string>(), unread: new Set<string>(), all: new Set<string>() }
const deferredCount = ref(0)
const hasNextGroup = ref(false)
const history = ref<{ hit: SearchHit; action: SieveAction; source: SieveSource; day: string }[]>([])
let request: AbortController | undefined

const book = ref<Book>()
const leaf = ref(0)
const authors = computed(() => [...new Set(book.value?.metadata.authors.map(author => author.name))].join(' · '))
const pages = computed(() => book.value?.media.status === 'READY' &&
  (['DIVINA', 'PDF'].includes(book.value.media.mediaProfile) || book.value.media.epubDivinaCompatible)
  ? book.value.media.pagesCount : 0)

watch(() => card.value?.id, async (id, _, onCleanup) => {
  book.value = undefined
  leaf.value = 0
  if (!id) return
  const details = new AbortController()
  onCleanup(() => details.abort())
  try {
    const result = await getBook(id, details.signal)
    if (!details.signal.aborted) book.value = result
  } catch {
    // Cover and triage actions remain usable when page metadata is unavailable.
  }
})

const day = ref(localDay())
const totals = ref(sieveToday(user, day.value))

function syncDay() {
  const now = localDay()
  if (now !== day.value) {
    day.value = now
    totals.value = sieveToday(user, now)
  }
}

function count(action: SieveAction, delta: 1 | -1) {
  syncDay()
  totals.value = sieveToday(user, day.value, { action, delta, fallback: totals.value })
}

function syncStorage() {
  syncDay()
  totals.value = sieveToday(user, day.value)
}

async function loadDeck(first?: SearchHit) {
  request?.abort()
  const controller = new AbortController()
  request = controller
  const { signal } = controller
  loading.value = true
  error.value = ''
  loadFailed.value = false
  deck.value = first ? [first] : []
  hasNextGroup.value = false
  deferredCount.value = later[source.value].size
  try {
    const { candidates, hasMore } = await sieveCandidates(source.value, library.value, later[source.value], signal)
    if (!signal.aborted) {
      deck.value = first ? [first, ...candidates.filter(hit => hit.id !== first.id)] : candidates
      hasNextGroup.value = hasMore && candidates.length > 0
    }
  } catch (cause) {
    if (!signal.aborted) {
      loadFailed.value = true
      error.value = describeApiError(cause)
    }
  } finally {
    if (!signal.aborted) loading.value = false
  }
}

watch(library, () => {
  if (route.path !== ownPath) return
  for (const key of Object.keys(later) as SieveSource[]) later[key].clear()
  history.value = []
  void loadDeck()
}, { immediate: true })

function choose(next: SieveSource) {
  if (next === source.value || saving.value) return
  source.value = next
  void loadDeck()
}

async function decide(action: SieveAction) {
  const hit = card.value
  if (!hit || saving.value || loading.value) return
  const currentSource = source.value
  const currentLibrary = library.value
  saving.value = true
  error.value = ''
  syncDay()
  try {
    if (action !== 'later') await updateBookState(hit.id, { [action]: true })
    count(action, 1)
    if (route.path !== ownPath || currentLibrary !== library.value) return
    if (action === 'later') {
      later[currentSource].add(hit.id)
      deferredCount.value = later[currentSource].size
    }
    history.value.push({ hit, action, source: currentSource, day: day.value })
    deck.value = deck.value.slice(1)
    // Re-read from the front once the buffer is spent. Changed rows disappear
    // from the query, so taking the next offset could jump over undecided books.
    if (!deck.value.length && currentSource !== 'new') void loadDeck()
  } catch (cause) {
    if (route.path === ownPath) error.value = describeApiError(cause)
  } finally {
    saving.value = false
  }
}

async function undo() {
  const last = history.value.at(-1)
  if (!last || saving.value) return
  const currentLibrary = library.value
  const { hit, action } = last
  saving.value = true
  error.value = ''
  try {
    if (action !== 'later') await updateBookState(hit.id, { [action]: false })
    if (last.day === localDay()) count(action, -1)
    if (route.path !== ownPath || currentLibrary !== library.value) return
    if (action === 'later') later[last.source].delete(hit.id)
    history.value.pop()
    if (last.source !== source.value || loading.value || loadFailed.value) {
      source.value = last.source
      void loadDeck(hit)
    } else {
      deferredCount.value = later[source.value].size
      deck.value = [hit, ...deck.value.filter(row => row.id !== hit.id)]
      leaf.value = 0
    }
  } catch (cause) {
    if (route.path === ownPath) error.value = describeApiError(cause)
  } finally {
    saving.value = false
  }
}

const drag = ref({ x: 0, y: 0 })
let pointer: { id: number; x: number; y: number; lastX: number; lastTime: number; velocityX: number } | undefined
let moved = false

function pointerStart(event: PointerEvent) {
  if (!event.isPrimary || event.button !== 0 || saving.value || loading.value) return
  pointer = {
    id: event.pointerId, x: event.clientX, y: event.clientY,
    lastX: event.clientX, lastTime: event.timeStamp, velocityX: 0,
  }
  moved = false
}

function pointerMove(event: PointerEvent) {
  if (pointer?.id !== event.pointerId) return
  const x = event.clientX - pointer.x
  const y = event.clientY - pointer.y
  const elapsed = event.timeStamp - pointer.lastTime
  if (elapsed > 0) pointer.velocityX = (event.clientX - pointer.lastX) / elapsed
  pointer.lastX = event.clientX
  pointer.lastTime = event.timeStamp
  if (!moved && Math.hypot(x, y) < 9) return
  if (!moved) (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId)
  moved = true
  drag.value = { x, y }
}

function resetPointer() {
  pointer = undefined
  drag.value = { x: 0, y: 0 }
}

function pointerEnd(event: PointerEvent) {
  if (pointer?.id !== event.pointerId) return
  const action = moved ? sieveSwipe(drag.value.x, drag.value.y, pointer.velocityX, event.timeStamp - pointer.lastTime) : undefined
  resetPointer()
  if (action) void decide(action)
}

function suppressDraggedClick(event: MouseEvent) {
  if (moved && event.detail !== 0) {
    event.preventDefault()
    event.stopImmediatePropagation()
  }
}

function keyboard(event: KeyboardEvent) {
  const target = event.target as HTMLElement | null
  if (route.path !== ownPath || event.defaultPrevented || event.repeat ||
      target?.closest('input, select, textarea, [contenteditable], [role="dialog"]')) return
  const action = event.key === 'ArrowLeft' ? 'hidden' : event.key === 'ArrowRight' ? 'want' :
    event.key === 'ArrowUp' ? 'later' : undefined
  const shortcut = !event.altKey && ((event.key === 'Backspace' && !event.metaKey && !event.ctrlKey) ||
    (event.key.toLowerCase() === 'z' && (event.metaKey || event.ctrlKey) && !event.shiftKey))
  if (shortcut) {
    event.preventDefault()
    void undo()
  } else if (action && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) {
    event.preventDefault()
    void decide(action)
  }
}

let dayCheck: number
onMounted(() => {
  window.addEventListener('keydown', keyboard)
  window.addEventListener('storage', syncStorage)
  dayCheck = window.setInterval(syncDay, 15_000)
})
onBeforeUnmount(() => {
  request?.abort()
  window.removeEventListener('keydown', keyboard)
  window.removeEventListener('storage', syncStorage)
  window.clearInterval(dayCheck)
})

const direction = computed(() => {
  const { x, y } = drag.value
  if (y < -24 && -y > Math.abs(x)) return 'later'
  if (Math.abs(x) > 24 && Math.abs(x) >= Math.abs(y)) return x < 0 ? 'hidden' : 'want'
})
</script>

<template>
  <section class="sieve">
    <TriageNav :library="library" />
    <h1>{{ t('triageSieve') }}</h1>
    <div class="sources" role="group" :aria-label="t('triageSource')">
      <button v-for="(label, key) in sources" :key="key" type="button" :aria-pressed="source === key"
        :disabled="saving" @click="choose(key)">{{ t(label) }}</button>
    </div>
    <p class="today" aria-live="polite">{{ t('triageToday', totals) }}</p>
    <p v-if="error" class="error" role="alert">{{ error }}
      <button v-if="loadFailed" type="button" @click="loadDeck(card)">{{ t('triageRetry') }}</button>
    </p>
    <p v-if="loading && !card" role="status">{{ t('loading') }}</p>
    <div v-if="!loading && !card && !loadFailed" class="empty">
      <strong>{{ t('triageFinished') }}</strong>
      <button v-if="source === 'new' && hasNextGroup" type="button" :disabled="saving" @click="loadDeck()">{{ t('triageNextGroup') }}</button>
      <button v-if="deferredCount" type="button" @click="later[source].clear(); loadDeck()">{{ t('triageAgain') }}</button>
    </div>
    <template v-if="card">
      <div class="deck">
        <div v-for="index in Math.min(2, deck.length - 1)" :key="index" class="ghost" :class="'ghost-' + index" aria-hidden="true" />
        <div :key="card.id" class="card" data-testid="sieve-card" :data-book-id="card.id"
          :style="{ transform: 'translate(' + drag.x + 'px,' + drag.y + 'px) rotate(' + drag.x / 13 + 'deg)' }"
          @pointerdown="pointerStart" @pointermove="pointerMove" @pointerup="pointerEnd"
          @pointerleave="event => { if (!(event.currentTarget as HTMLElement).hasPointerCapture(event.pointerId)) resetPointer() }"
          @pointercancel="resetPointer" @lostpointercapture="resetPointer" @dragstart.prevent @click.capture="suppressDraggedClick">
          <CoverImage :key="leaf" class="preview" :class="{ leaf }" eager :alt="card.displayTitle || card.title"
            :src="leaf ? pageThumbnail(card.id, leaf) : bookThumbnail(card.id)" />
          <button v-if="pages" type="button" class="edge previous" :disabled="leaf === 0" :aria-label="t('triagePreviousPreview')" @click="leaf--">
            <span aria-hidden="true">‹</span>
          </button>
          <button v-if="pages" type="button" class="edge next" :disabled="leaf >= pages" :aria-label="t('triageNextPreview')" @click="leaf++">
            <span aria-hidden="true">›</span>
          </button>
          <span v-if="pages" class="leaf-label">{{ leaf ? t('triagePage', { number: leaf, total: pages }) : t('triageCover') }}</span>
          <span v-if="direction" class="stamp" :class="direction">{{ t(direction === 'later' ? 'triageLater' : direction) }}</span>
        </div>
      </div>
      <div class="card-info">
        <strong>{{ card.displayTitle || card.title }}</strong>
        <span>{{ card.seriesDisplayTitle || card.seriesTitle }}</span>
        <span v-if="authors || book?.media.pagesCount">
          {{ authors }}<template v-if="authors && book?.media.pagesCount"> · </template>
          <template v-if="book?.media.pagesCount">{{ t('pagesCount', { count: book.media.pagesCount }) }}</template>
        </span>
      </div>
    </template>
    <div v-if="card || history.length" class="actions">
      <button type="button" class="action" :disabled="!card || saving || loading" @click="decide('hidden')">
        <span class="round no" aria-hidden="true">×</span>{{ t('hidden') }}
      </button>
      <button type="button" class="action" :disabled="!history.length || saving" @click="undo">
        <span class="round" aria-hidden="true">↺</span>{{ t('triageUndo') }}
      </button>
      <button type="button" class="action" :disabled="!card || saving || loading" @click="decide('want')">
        <span class="round yes" aria-hidden="true">♥</span>{{ t('want') }}
      </button>
    </div>
    <div v-if="card" class="instructions">
      <button type="button" :disabled="saving || loading" @click="decide('later')">{{ t('triageLater') }}</button>
      <p>{{ t('triageGestures') }}</p>
      <p class="keys">{{ t('triageKeys') }}</p>
    </div>
  </section>
</template>

<style scoped>
.sieve { overflow-x: clip; --card-width: clamp(184px, calc((100svh - 420px) / 1.5), 282px); }
h1 { font: clamp(28px, 4vw, 44px)/1.15 var(--serif); margin-bottom: 14px; }
.sources { display: flex; flex-wrap: wrap; gap: 8px; }
.sources button, .empty button, .instructions button, .error button { min-height: 44px; padding-inline: 13px; border: 1px solid var(--ink); border-radius: var(--btn-radius); background: var(--raised); }
.sources [aria-pressed=true] { background: var(--ink); color: var(--paper); }
.today { margin: 10px 0 14px; color: var(--dim); font-size: 13px; font-variant-numeric: tabular-nums; }
.deck { width: min(var(--card-width), 90%); margin-inline: auto; position: relative; padding-bottom: 24px; isolation: isolate; }
.card, .ghost { border: 2px solid var(--ink); background: var(--raised-2); box-shadow: var(--shadow-sm); }
.card { z-index: 1; position: relative; touch-action: none; user-select: none; -webkit-touch-callout: none; cursor: grab; }
.card:active { cursor: grabbing; }
.ghost { position: absolute; inset: 0 4px 12px; border-color: var(--dim); }
.ghost-2 { inset: 0 9px 2px; border-color: var(--line); }
.preview { pointer-events: none; }
.leaf :deep(img) { object-fit: contain; }
.edge { position: absolute; top: 0; bottom: 0; width: 36%; display: grid; align-items: center; padding-inline: 6px; }
.edge span { width: 26px; background: var(--raised); border: 1px solid var(--ink); border-radius: 50%; font: 22px/24px var(--sans); }
.edge:disabled span { visibility: hidden; }
.previous { left: 0; justify-items: start; }
.next { right: 0; justify-items: end; }
.leaf-label { position: absolute; top: 8px; left: 50%; transform: translateX(-50%); padding: 2px 7px; background: var(--raised); border: 1px solid var(--line); font-size: 11px; pointer-events: none; white-space: nowrap; }
.stamp { position: absolute; inset: 30px auto auto 12px; padding: 3px 10px; background: var(--raised); color: var(--hanko); border: 3px solid currentColor; font: 700 22px var(--serif); rotate: -10deg; pointer-events: none; }
.stamp.want { inset: 30px 12px auto auto; rotate: 10deg; color: var(--gold); }
.stamp.later { inset: 45% auto auto 12px; rotate: 0deg; color: var(--dim); }
.card-info { width: min(var(--card-width), 90%); margin: 0 auto 10px; padding: 6px 10px; border: 2px solid var(--ink); background: var(--raised); box-shadow: var(--shadow-sm); }
.card-info strong, .card-info span { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.card-info strong { font: 600 15px/1.4 var(--serif); }
.card-info span { color: var(--dim); font-size: 11px; }
.actions { display: flex; justify-content: center; gap: 18px; margin-block: 12px 8px; }
.action { display: grid; justify-items: center; gap: 4px; color: var(--dim); font-size: 11px; }
.action:disabled { opacity: .5; }
.round { width: 54px; height: 54px; border-radius: 50%; display: grid; place-items: center; border: var(--btn-w) solid var(--ink); background: var(--raised); box-shadow: var(--shadow-sm); color: var(--text); font-size: 24px; }
.no { background: var(--hanko); color: var(--on-hanko); }
.yes { background: var(--gold); color: var(--paper); }
.instructions { text-align: center; color: var(--dim); font-size: 12px; padding-bottom: 12px; }
.instructions p { margin-top: 4px; }
.instructions button { margin-bottom: 4px; }
.empty { display: grid; justify-items: center; gap: 12px; margin: 0 auto; padding: 24px 12px; width: min(100%, 340px); border: 2px dashed var(--ink); background: var(--raised); }
.empty strong { font: 22px var(--serif); }
.error { color: var(--error-text); }
@media (max-width: 720px) {
  .sieve { --card-width: clamp(132px, calc((100svh - 548px) / 1.5), 238px); }
  .deck { padding-bottom: 18px; }
  .keys { display: none; }
}
@media (max-width: 720px) and (max-height: 700px) {
  .sieve { --card-width: 112px; margin-top: -16px; }
  .sieve :deep(.triage-nav) { margin-block: 0 8px; }
  h1 { margin-bottom: 8px; }
  .today { margin-block: 6px 8px; }
  .deck { padding-bottom: 10px; }
  .card-info { margin-bottom: 4px; padding-block: 4px; }
  .actions { margin-block: 6px 4px; }
  .round { width: 48px; height: 48px; }
}
</style>
