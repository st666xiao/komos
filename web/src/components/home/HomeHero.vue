<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { bookThumbnail, pageThumbnail } from '../../api/books'
import type { DisplayTitles } from '../../api/ext'
import { t } from '../../i18n'
import { bookRoute, bookTitle, readerRoute } from '../../lib/catalog'
import { artBadgeKey } from '../../lib/home-art'
import type { HeroSlide } from '../../lib/home-today'
import { bookArrival } from '../../lib/wall-arrivals'
import CoverImage from '../catalog/CoverImage.vue'

const props = defineProps<{
  slides: HeroSlide[]
  titles: DisplayTitles
  loading?: boolean
}>()

const index = ref(0)
const paused = ref(false)
const hidden = ref(false)
const reduced = ref(false)

let rotateTimer: ReturnType<typeof setInterval> | undefined
let mediaQuery: MediaQueryList | undefined
let touchStartX = 0
let touchStartY = 0

const activeSlide = computed(() => props.slides[index.value] ?? props.slides[0])
const count = computed(() => props.slides.length)

const activeBadge = computed(() => {
  const slide = activeSlide.value
  if (!slide) return t('coverArt')
  if (slide.sourceType === 'pin') {
    return t(slide.isColor ? 'pinnedColor' : 'pinnedPage', { page: slide.page ?? 1 })
  }
  if (slide.pairPages) {
    return t('homeHeroSpreadPair', { right: slide.pairPages[1], left: slide.pairPages[0] })
  }
  if (slide.sourceType === 'art') {
    return t(artBadgeKey({ kind: slide.kind, isColor: slide.isColor }), { page: slide.page ?? 1 })
  }
  return t('coverArt')
})

function select(next: number) {
  if (!count.value) return
  index.value = ((next % count.value) + count.value) % count.value
}

function step(delta: number) {
  select(index.value + delta)
}

function checkReduced() {
  const media = Boolean(mediaQuery?.matches)
  const attr = typeof document !== 'undefined' && document.documentElement.hasAttribute('data-no-motion')
  return media || attr
}

function resetTimer() {
  if (rotateTimer) {
    clearInterval(rotateTimer)
    rotateTimer = undefined
  }
  if (paused.value || hidden.value || reduced.value || count.value < 2) return
  rotateTimer = setInterval(() => {
    step(1)
  }, 9000)
}

function onVisibility() {
  hidden.value = typeof document !== 'undefined' && document.hidden
  resetTimer()
}

function onTouchStart(event: TouchEvent) {
  const touch = event.touches[0]
  if (!touch) return
  touchStartX = touch.clientX
  touchStartY = touch.clientY
}

function onTouchEnd(event: TouchEvent) {
  if (count.value < 2) return
  const touch = event.changedTouches[0]
  if (!touch) return
  const dx = touch.clientX - touchStartX
  const dy = touch.clientY - touchStartY
  if (Math.abs(dx) >= 48 && Math.abs(dx) > Math.abs(dy)) {
    step(dx < 0 ? 1 : -1)
  }
}

watch(
  () => props.slides.map(s => s.key).join('|'),
  () => {
    if (index.value >= props.slides.length) index.value = 0
    resetTimer()
  },
)

watch([paused, count], () => resetTimer())

function onReducedMotionChange() {
  reduced.value = checkReduced()
  resetTimer()
}

onMounted(() => {
  hidden.value = typeof document !== 'undefined' && document.hidden
  if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
    mediaQuery = window.matchMedia('(prefers-reduced-motion: reduce)')
    reduced.value = checkReduced()
    mediaQuery.addEventListener?.('change', onReducedMotionChange)
  }
  document.addEventListener('visibilitychange', onVisibility)
  resetTimer()
})

onBeforeUnmount(() => {
  if (rotateTimer) clearInterval(rotateTimer)
  mediaQuery?.removeEventListener?.('change', onReducedMotionChange)
  document.removeEventListener('visibilitychange', onVisibility)
})
</script>

<template>
  <article
    class="lead"
    @mouseenter="paused = true"
    @mouseleave="paused = false"
    @touchstart.passive="onTouchStart"
    @touchend.passive="onTouchEnd"
  >
    <div v-if="activeSlide" class="lead-stage" :class="{ 'with-collage': activeSlide.companionPages.length > 0 }">
      <RouterLink
        class="lead-art"
        :class="{ 'cover-lead': activeSlide.isCover && !activeSlide.pairPages }"
        :to="bookRoute(activeSlide.bookId, activeSlide.pairPages ? activeSlide.pairPages[1] : activeSlide.page)"
        :aria-label="bookTitle(activeSlide.book, titles)"
      >
        <span v-if="activeSlide.pairPages" class="lead-pair">
          <img
            :src="pageThumbnail(activeSlide.bookId, activeSlide.pairPages[0])"
            :alt="bookTitle(activeSlide.book, titles)"
            decoding="async"
          >
          <img
            :src="pageThumbnail(activeSlide.bookId, activeSlide.pairPages[1])"
            :alt="bookTitle(activeSlide.book, titles)"
            decoding="async"
          >
        </span>
        <CoverImage
          v-else
          :src="activeSlide.src"
          :poster="activeSlide.isCover"
          :new-since="activeSlide.isCover ? bookArrival(activeSlide.book) : undefined"
          :width="activeSlide.width"
          :height="activeSlide.height"
          eager
        />
        <span class="source">{{ activeBadge }}</span>
      </RouterLink>

      <div v-if="activeSlide.companionPages.length" class="lead-collage" aria-hidden="true">
        <RouterLink
          v-for="p in activeSlide.companionPages"
          :key="`${activeSlide.bookId}:${p}`"
          class="lead-tile"
          tabindex="-1"
          :to="bookRoute(activeSlide.bookId, p)"
        >
          <img
            :src="p === 1 ? bookThumbnail(activeSlide.bookId) : pageThumbnail(activeSlide.bookId, p)"
            alt=""
            loading="lazy"
            decoding="async"
          >
          <small>P{{ p }}</small>
        </RouterLink>
      </div>
    </div>
    <CoverImage v-else class="lead-art" :width="960" :height="640" />

    <div class="lead-caption">
      <div class="lead-head-row">
        <h2>{{ t('lead') }}</h2>
        <div v-if="count > 1" class="lead-pager">
          <button
            v-for="(slide, i) in slides"
            :key="slide.key"
            type="button"
            class="lead-page-btn"
            :aria-pressed="i === index"
            :aria-label="`切换到第 ${i + 1} 条头条`"
            @click="select(i)"
          >
            {{ String(i + 1).padStart(2, '0') }}
          </button>
          <span class="lead-counter">{{ String(index + 1).padStart(2, '0') }} / {{ String(count).padStart(2, '0') }}</span>
          <span v-if="paused" class="lead-paused">{{ t('homeHeroPaused') }}</span>
        </div>
      </div>

      <template v-if="activeSlide">
        <RouterLink class="lead-title" :to="bookRoute(activeSlide.bookId, activeSlide.pairPages ? activeSlide.pairPages[1] : activeSlide.page)">
          {{ bookTitle(activeSlide.book, titles) }}
        </RouterLink>
        <div class="lead-actions">
          <RouterLink
            class="hero-btn primary"
            :to="readerRoute(activeSlide.bookId, activeSlide.pairPages ? activeSlide.pairPages[1] : (activeSlide.page ?? 1))"
          >
            {{ t('homeHeroStartRead') }}
          </RouterLink>
          <RouterLink
            class="hero-btn"
            :to="bookRoute(activeSlide.bookId, activeSlide.pairPages ? activeSlide.pairPages[1] : activeSlide.page)"
          >
            {{ t('homeHeroDetails') }}
          </RouterLink>
        </div>
      </template>
      <p v-else class="notice">{{ t(loading ? 'loading' : 'emptyBooks') }}</p>
    </div>
  </article>
</template>

<style scoped>
.lead { min-width: 0; }
.lead-stage { display: grid; grid-template-columns: minmax(0, 1fr); }
.lead-stage.with-collage { grid-template-columns: minmax(0, 1fr) 92px; gap: 4px; }
.lead-art { position: relative; display: block; overflow: hidden; background: var(--raised-2); }
.lead-art > span:first-child, .lead-art.picture { width: 100%; aspect-ratio: 2.35 !important; }
.lead-art :deep(img) { object-position: 50% 24%; }
.cover-lead :deep(img) { object-fit: contain; object-position: center; }
.lead-pair { display: flex; width: 100%; height: 100%; aspect-ratio: 2.35; background: var(--paper); }
.lead-pair img { display: block; width: 50%; height: 100%; object-fit: cover; }
.lead-pair img:first-child { object-position: right center; }
.lead-pair img:last-child { object-position: left center; }
.source { position: absolute; top: 10px; right: 10px; z-index: 2; background: var(--src-bg); padding: 3px 8px; font: 11px var(--mono); }
.lead-collage { display: grid; grid-template-rows: repeat(2, minmax(0, 1fr)); gap: 4px; }
.lead-tile { position: relative; display: block; overflow: hidden; background: var(--raised-2); }
.lead-tile img { display: block; width: 100%; height: 100%; object-fit: cover; }
.lead-tile small { position: absolute; right: 4px; bottom: 4px; padding: 1px 4px; background: var(--src-bg); font: 10px var(--mono); color: var(--text); }
.lead-caption { padding: 14px 0 4px; }
.lead-head-row { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; }
.lead-caption h2 { color: var(--hanko); font-size: 13px; margin: 0; }
.lead-pager { display: flex; align-items: center; gap: 4px; font: 11px var(--mono); }
.lead-page-btn {
  min-width: 26px;
  padding: 2px 6px;
  border: 0;
  background: transparent;
  color: var(--faint);
  font: inherit;
}
.lead-page-btn:hover { color: var(--text); }
.lead-page-btn[aria-pressed='true'] {
  color: var(--text);
  box-shadow: inset 0 -2px 0 var(--text);
}
.lead-counter, .lead-paused { color: var(--dim); margin-inline-start: 4px; }
.lead-title { display: block; margin-top: 6px; font: clamp(21px, 3.8cqw, 34px)/1.15 var(--serif); overflow-wrap: anywhere; }
.lead-title:hover { color: var(--hanko); }
.lead-actions { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 12px; }
.hero-btn {
  display: inline-flex;
  align-items: center;
  padding: 6px 12px;
  border: var(--btn-w, 2px) solid var(--ink);
  border-radius: var(--btn-radius, 0px);
  font-size: 12px;
  background: transparent;
}
.hero-btn:not(.primary) { border-color: transparent; padding-inline: 4px; color: var(--dim); text-decoration: underline; text-underline-offset: 4px; text-decoration-color: var(--line); }
.hero-btn:hover { border-color: var(--hanko); color: var(--hanko); }
.hero-btn:not(.primary):hover { border-color: transparent; }
.hero-btn.primary { background: var(--hanko); border-color: var(--hanko); color: var(--on-hanko); }
.hero-btn.primary:hover { filter: brightness(1.08); color: var(--on-hanko); }
.notice { color: var(--dim); padding-block: 6px; }
@container edition (max-width: 860px) {
  .lead-art > span:first-child, .lead-art.picture, .lead-pair { aspect-ratio: 1.8 !important; }
}
@container edition (max-width: 650px) {
  .lead-stage.with-collage { grid-template-columns: minmax(0, 1fr); }
  .lead-collage { display: none; }
  .lead-caption { padding: 10px 0 2px; }
}
</style>
