<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue'
import { RouterLink } from 'vue-router'
import { bookPageAnalysis, pageThumbnail, type Book, type PageAnalysis } from '../../api/books'
import { describeApiError } from '../../api/client'
import { bookPins, setPin } from '../../api/personal'
import { t } from '../../i18n'
import { previewPages, readerRoute, readPage } from '../../lib/catalog'
import CoverImage from '../catalog/CoverImage.vue'

const props = defineProps<{ book: Book; pages: number; readingContext?: unknown }>()
const controller = new AbortController()
const { signal } = controller
onUnmounted(() => controller.abort())
const id = computed(() => props.book.id)
const imagePages = computed(() => props.pages)
const current = computed(() => readPage(props.book))
const pins = ref<Set<number>>()
const analysis = ref(new Map<number, PageAnalysis>())
const pinning = ref(new Set<number>())
const actionError = ref('')
const showCount = ref(0)
const initialPages = computed(() => previewPages(imagePages.value, current.value))
const shownPages = computed(() => {
  const leading = Array.from({ length: Math.min(showCount.value, imagePages.value) }, (_, i) => i + 1)
  return [...new Set([...leading, ...initialPages.value])].sort((a, b) => a - b)
})

function showMore() {
  showCount.value += 24
}

void bookPins(props.book.id, signal).then(data => {
  if (!signal.aborted) pins.value = new Set(data.map(pin => pin.page))
}).catch(() => {})

void bookPageAnalysis(props.book.id, signal).then(data => {
  if (!signal.aborted) analysis.value = new Map(data.map(item => [item.number, item]))
}).catch(() => {})

async function togglePin(page: number) {
  if (!pins.value || pinning.value.has(page)) return
  pinning.value.add(page)
  actionError.value = ''
  try {
    const wasPinned = pins.value.has(page)
    await setPin(props.book.id, page, !wasPinned)
    if (wasPinned) pins.value.delete(page)
    else pins.value.add(page)
  } catch (cause) {
    if (!signal.aborted) actionError.value = describeApiError(cause)
  } finally {
    pinning.value.delete(page)
  }
}
</script>

<template>
  <section v-if="imagePages" class="fr-section">
    <header class="fr-section-head"><h2>{{ t('previewPages') }}</h2><span class="meta">{{ t('pagesCount', { count: imagePages }) }}</span></header>
    <div class="page-grid">
      <div v-for="page in shownPages" :key="page" class="page-card"
        :class="{ current: page === current && book.readProgress, color: analysis.get(page)?.isColor }">
        <RouterLink :to="readerRoute(id, page, readingContext)" :aria-label="t('pageLabel', { page })">
          <CoverImage :src="pageThumbnail(id, page)" :poster="false" eager />
          <span class="page-no">P{{ page }}</span>
        </RouterLink>
        <span v-if="analysis.get(page)?.isAdSuspect" class="page-analysis">{{ t('previewSuspectedAd') }}</span>
        <button v-if="pins" type="button" class="page-pin" :class="{ pinned: pins.has(page) }" :disabled="pinning.has(page)"
          :aria-label="t(pins.has(page) ? 'unpinPage' : 'pinPage', { page })" :aria-pressed="pins.has(page)" @click="togglePin(page)">
          <span aria-hidden="true">{{ pins.has(page) ? '藏' : '＋' }}</span>
        </button>
      </div>
      <button v-if="shownPages.length < imagePages" type="button" class="more-pages" @click="showMore">
        {{ t('morePages', { count: imagePages - shownPages.length }) }} →
      </button>
    </div>
    <p v-if="actionError" class="fr-message" role="alert">{{ actionError }}</p>
  </section>
</template>

<style scoped>
.page-grid { display: grid; grid-template-columns: repeat(8, minmax(0, 1fr)); gap: 8px; }
.page-card { position: relative; }
.page-card a { display: block; padding: 1px; border: 1px solid var(--line); }
.page-card.current a { border-color: var(--hanko); box-shadow: 0 0 0 1px var(--hanko); }
.page-card.color a { border-color: var(--gold); }
.page-analysis { position: absolute; inset-inline-end: 4px; bottom: 4px; padding: 1px 4px; background: var(--paper); color: var(--ink); font: 10px var(--mono); }
.page-no, .page-pin { position: absolute; background: var(--paper); color: var(--ink); }
.page-no { left: 4px; bottom: 4px; padding: 1px 4px; font: 10px var(--mono); }
.page-pin { top: 4px; right: 4px; padding: 0; width: 28px; height: 28px; border: 1px solid var(--line); border-radius: var(--btn-radius); }
.page-pin.pinned { color: var(--on-hanko); background: var(--hanko); transform: rotate(-6deg); font-family: var(--serif); }
.more-pages { padding: 4px; min-height: 68px; border: 1px dashed var(--line); border-radius: var(--btn-radius); color: var(--dim); background: var(--raised); }
.more-pages:hover { color: var(--hanko); border-color: var(--hanko); }
@container room (max-width: 720px) {
  .page-grid { grid-template-columns: repeat(4, minmax(0, 1fr)); }
}
</style>
