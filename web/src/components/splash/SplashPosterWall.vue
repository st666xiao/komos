<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, shallowReactive, watch } from 'vue'
import type { ArtItem } from '../../lib/art-stage'
import { allocateWallTiles, getFixedWallGrid, pickSpotlightCells, posterWallLayoutMode } from '../../lib/wall-layout'
import ArtStage from './ArtStage.vue'

const props = withDefaults(defineProps<{
  hero: ArtItem[]
  tiles: ArtItem[]
  mode?: 'login' | 'splash'
  interval?: number
  motionMs?: number
}>(), { mode: 'login', interval: 12000, motionMs: 0 })

const root = ref<HTMLElement>()
const stageRef = ref<InstanceType<typeof ArtStage>>()
const hidden = ref(false)
const reducedMotion = ref(false)
const initialMode = typeof window === 'undefined' ? 'wide' : posterWallLayoutMode(window.innerWidth, window.innerHeight)
const narrow = ref(initialMode === 'narrow')
const landscape = ref(initialMode === 'landscape')
const litKeys = ref(new Set<string>())
const previousColor = ref<string>()
const media = ref<MediaQueryList>()

let spotTimer: ReturnType<typeof setTimeout> | undefined
let unmounted = false
let colorTimer: ReturnType<typeof setTimeout> | undefined
let copyTimer: ReturnType<typeof setTimeout> | undefined
let panelObserver: ResizeObserver | undefined

const grid = getFixedWallGrid(
  typeof window === 'undefined' ? 1600 : window.innerWidth,
  typeof window === 'undefined' ? 900 : window.innerHeight,
  initialMode === 'narrow',
)
const colIndexes = Array.from({ length: grid.cols }, (_, index) => index)
const rowIndexes = Array.from({ length: grid.rows }, (_, index) => index)
type Slot = { item: ArtItem | undefined; off: boolean }
const slots: Slot[] = Array.from({ length: grid.rows * grid.cols }, () => shallowReactive<Slot>({ item: undefined, off: false }))
const slotAt = (row: number, col: number) => slots[col * grid.rows + row]!
const stableHeroId = props.hero[0]?.src
const heroCell = { row: Math.floor(grid.rows / 2), col: Math.floor(grid.cols / 3) }

function dedupePool(list: readonly ArtItem[]) {
  const seen = new Set<string>()
  return list.filter(item => item?.src && !seen.has(item.src) && !!seen.add(item.src)).slice(0, 120)
}

function sameTileList(a: readonly ArtItem[], b: readonly ArtItem[]) {
  return a.length === b.length && a.every((item, index) => item.src === b[index]?.src)
}

function targetFor(pool: ArtItem[]): Array<ArtItem | undefined> {
  const bySrc = new Map(pool.map(item => [item.src.trim(), item]))
  const matrix = allocateWallTiles(grid.rows, grid.cols, pool.map(item => item.src), stableHeroId, { heroCell, heroRadius: 1 })
  return slots.map((_, index) => {
    const id = matrix[index % grid.rows]?.[Math.floor(index / grid.rows)]
    return id ? bySrc.get(id) : undefined
  })
}

let pool = dedupePool(props.tiles)
{
  const target = targetFor(pool)
  slots.forEach((slot, index) => { slot.item = target[index] })
}

const swapTimers = new Set<ReturnType<typeof setTimeout>>()
function later(fn: () => void, ms: number) {
  const id = setTimeout(() => {
    swapTimers.delete(id)
    if (!unmounted) fn()
  }, ms)
  swapTimers.add(id)
}

function swapSlot(slot: Slot, item: ArtItem | undefined, delay: number) {
  later(() => {
    if (slot.item) {
      slot.off = true
      later(() => {
        slot.item = item
        if (item) later(() => { slot.off = false }, 60)
        else slot.off = false
      }, 300)
    } else {
      slot.off = true
      slot.item = item
      later(() => { slot.off = false }, 60)
    }
  }, delay)
}

function updateTilePool(next: ArtItem[]) {
  const target = dedupePool(next)
  if (sameTileList(pool, target)) return
  pool = target
  swapTimers.forEach(id => clearTimeout(id))
  swapTimers.clear()
  const wanted = targetFor(pool)
  const changed: number[] = []
  for (let row = 0; row < grid.rows; row++) {
    for (let col = 0; col < grid.cols; col++) {
      const index = col * grid.rows + row
      if (slots[index]!.item?.src !== wanted[index]?.src) changed.push(index)
      else slots[index]!.off = false
    }
  }
  const step = Math.min(40, 2300 / Math.max(1, changed.length))
  changed.forEach((index, order) => swapSlot(slots[index]!, wanted[index], order * step))
}

const placeholderHero: ArtItem = { src: '', w: 1, h: 1, color: '#161310' }
const displayedHero = ref<ArtItem>(props.hero[0] || placeholderHero)
const displayedList = ref<ArtItem[]>(props.hero)
const activeHero = computed<ArtItem>(() => displayedHero.value || props.hero[0] || placeholderHero)
const copyHero = ref<ArtItem>(displayedHero.value)
const copyList = ref<ArtItem[]>(displayedList.value)
const copyFading = ref(false)
const copyIndex = computed(() => Math.max(0, copyList.value.findIndex(item => item.src === copyHero.value.src)))
const hasActiveTitle = computed(() => Boolean(copyHero.value?.title || copyHero.value?.original))

function swapCopy(item: ArtItem, list: ArtItem[]) {
  if (copyTimer) { clearTimeout(copyTimer); copyTimer = undefined }
  if (item.src === copyHero.value.src || !copyHero.value.src || reducedMotion.value) {
    copyHero.value = item
    copyList.value = list
    copyFading.value = false
    return
  }
  copyFading.value = true
  copyTimer = setTimeout(() => {
    copyTimer = undefined
    copyHero.value = item
    copyList.value = list
    copyFading.value = false
  }, 400)
}

function onHeroChange(item: ArtItem) {
  const list = props.hero
  if (!list.some(candidate => candidate.src === item.src)) return
  if (item.src !== displayedHero.value.src) {
    previousColor.value = activeHero.value?.color
    if (colorTimer) clearTimeout(colorTimer)
    colorTimer = setTimeout(() => { previousColor.value = undefined; colorTimer = undefined }, 900)
  }
  displayedHero.value = item
  displayedList.value = list
  swapCopy(item, list)
}

function columnStyle(col: number) {
  const sign = col % 2 ? -1 : 1
  return {
    '--speed': `${54 + (col % 3) * 14}s`,
    '--dx': `calc(${sign} * max(${0.7 + (col % 3) * 0.25}cqw, 5px))`,
    '--dy': `calc(${sign} * max(${2.7 + (col % 2) * 0.4}cqw, 16px))`,
  }
}

function measureLoginPanel() {
  if (props.mode !== 'login' || !root.value) return
  const panel = root.value.closest('.login')?.querySelector('.panel')
  if (!panel) return
  const rect = panel.getBoundingClientRect()
  const w = window.innerWidth || 1
  const h = window.innerHeight || 1
  root.value.style.setProperty('--login-panel-left', `${Math.round((rect.left / w) * 1000) / 10}%`)
  root.value.style.setProperty('--login-panel-top', `${Math.round((rect.top / h) * 1000) / 10}dvh`)
}

function scheduleSpotlight() {
  if (spotTimer) clearTimeout(spotTimer)
  spotTimer = undefined
  if (unmounted || hidden.value || reducedMotion.value || narrow.value || !root.value) return
  const host = root.value
  const panel = host.closest('.login')?.querySelector('.panel')
  const regions = [host.querySelector('.poster-wall__hero'), host.querySelector('.poster-wall__copy'), panel]
    .filter((element): element is Element => Boolean(element))
    .map(element => element.getBoundingClientRect())
  const intersects = (a: DOMRect, b: DOMRect) => a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
  const blocked: Array<{ row: number; col: number }> = []
  for (let row = 0; row < grid.rows; row++) {
    for (let col = 0; col < grid.cols; col++) {
      const slot = slotAt(row, col)
      const element = host.querySelector(`[data-wall-cell="${row}:${col}"]`)
      let skip = !element || !slot.item || slot.off || slot.item.src === activeHero.value.src
      if (!skip) {
        const rect = element!.getBoundingClientRect()
        skip = rect.right <= 0 || rect.left >= window.innerWidth || rect.bottom <= 0 || rect.top >= window.innerHeight || regions.some(region => intersects(rect, region))
      }
      if (skip) blocked.push({ row, col })
    }
  }
  const cells = pickSpotlightCells(grid.rows, grid.cols, { count: Math.random() < 0.35 ? 2 : 1, seed: Date.now(), blocked })
  litKeys.value = new Set(cells.filter(cell => !blocked.some(b => b.row === cell.row && b.col === cell.col)).map(cell => `${cell.row}:${cell.col}`))
  spotTimer = setTimeout(() => {
    litKeys.value = new Set()
    spotTimer = setTimeout(scheduleSpotlight, 3500)
  }, 2000)
}

function updateVisibility() {
  hidden.value = typeof document !== 'undefined' && document.hidden
  if (hidden.value) {
    if (spotTimer) clearTimeout(spotTimer)
    spotTimer = undefined
  } else {
    scheduleSpotlight()
  }
}

function updateNarrow() {
  const wasNarrow = narrow.value
  const layout = posterWallLayoutMode(window.innerWidth, window.innerHeight)
  landscape.value = layout === 'landscape'
  narrow.value = layout === 'narrow'
  measureLoginPanel()
  if (narrow.value) {
    litKeys.value = new Set()
    if (spotTimer) clearTimeout(spotTimer)
    spotTimer = undefined
    stageRef.value?.resetPointer()
  } else if (wasNarrow) {
    scheduleSpotlight()
  }
}

function isReduced() {
  return Boolean(media.value?.matches) || (typeof document !== 'undefined' && document.documentElement.hasAttribute('data-no-motion'))
}

function onMotionChange() {
  reducedMotion.value = isReduced()
  if (reducedMotion.value) {
    litKeys.value = new Set()
    if (spotTimer) clearTimeout(spotTimer)
  } else {
    scheduleSpotlight()
  }
}

defineExpose({
  setPointer: (x: number, y: number) => (narrow.value ? stageRef.value?.resetPointer() : stageRef.value?.setPointer(x, y)),
  resetPointer: () => stageRef.value?.resetPointer(),
})

watch(() => props.hero, list => {
  if (!displayedHero.value.src && list.length) {
    displayedHero.value = list[0]!
    displayedList.value = list
    copyHero.value = list[0]!
    copyList.value = list
    return
  }
  if (list.some(item => item.src === displayedHero.value.src)) {
    displayedList.value = list
    if (list.some(item => item.src === copyHero.value.src)) copyList.value = list
  }
}, { deep: false })

watch(() => props.tiles, list => updateTilePool(list), { deep: false })

onMounted(() => {
  hidden.value = document.hidden
  media.value = window.matchMedia('(prefers-reduced-motion: reduce)')
  reducedMotion.value = isReduced()
  updateNarrow()
  const panel = root.value?.closest('.login')?.querySelector('.panel')
  if (panel && typeof ResizeObserver !== 'undefined') {
    panelObserver = new ResizeObserver(measureLoginPanel)
    panelObserver.observe(panel)
  }
  media.value.addEventListener?.('change', onMotionChange)
  document.addEventListener('visibilitychange', updateVisibility)
  window.addEventListener('resize', updateNarrow)
  spotTimer = setTimeout(scheduleSpotlight, 3500)
})

onBeforeUnmount(() => {
  unmounted = true
  if (spotTimer) clearTimeout(spotTimer)
  if (colorTimer) clearTimeout(colorTimer)
  if (copyTimer) clearTimeout(copyTimer)
  swapTimers.forEach(id => clearTimeout(id))
  swapTimers.clear()
  panelObserver?.disconnect()
  media.value?.removeEventListener?.('change', onMotionChange)
  document.removeEventListener('visibilitychange', updateVisibility)
  window.removeEventListener('resize', updateNarrow)
})
</script>

<template>
  <section
    ref="root"
    class="poster-wall"
    :class="[`poster-wall--${mode}`, { 'is-hidden': hidden, 'is-reduced': reducedMotion, 'is-narrow': narrow, 'is-landscape': landscape }]"
    aria-label="海报墙"
  >
    <div class="poster-wall__wall" :style="{ '--cols': grid.cols, '--rows': grid.rows }" aria-hidden="true">
      <div v-for="col in colIndexes" :key="`col-${col}`" class="poster-wall__column" :style="columnStyle(col)">
        <div
          v-for="row in rowIndexes"
          :key="`${row}:${col}`"
          :data-wall-cell="`${row}:${col}`"
          class="poster-wall__tile"
          :class="{ 'is-lit': litKeys.has(`${row}:${col}`), 'is-off': slotAt(row, col).off, 'is-empty': !slotAt(row, col).item }"
        >
          <img
            v-if="slotAt(row, col).item"
            :key="slotAt(row, col).item!.src"
            :src="slotAt(row, col).item!.src"
            :alt="slotAt(row, col).item!.title || slotAt(row, col).item!.original || ''"
            :width="slotAt(row, col).item!.w"
            :height="slotAt(row, col).item!.h"
            loading="lazy"
          >
        </div>
      </div>
    </div>
    <div v-if="previousColor" class="poster-wall__dye poster-wall__dye--previous" :style="{ backgroundColor: previousColor }" aria-hidden="true" />
    <div class="poster-wall__dye" :style="{ backgroundColor: activeHero?.color || '#6f5d52' }" aria-hidden="true" />
    <div class="poster-wall__shade" aria-hidden="true" />
    <div class="poster-wall__hero">
      <ArtStage
        ref="stageRef"
        :items="hero"
        :mode="mode"
        :interval="interval"
        :motion-duration="motionMs > 0 ? motionMs : mode === 'splash' ? 3200 : interval"
        micro-motion
        :start-index="0"
        @change="onHeroChange"
      />
    </div>
    <article v-if="hasActiveTitle" class="poster-wall__copy" :class="{ 'is-fading': copyFading }" aria-live="polite">
      <p class="poster-wall__eyebrow">今日推荐 · {{ String(copyIndex + 1).padStart(2, '0') }} / {{ String(Math.max(1, copyList.length)).padStart(2, '0') }}</p>
      <h2>{{ copyHero.title || copyHero.original || '' }}</h2>
      <p v-if="copyHero.original && copyHero.original !== copyHero.title" class="poster-wall__original">{{ copyHero.original }}</p>
      <div v-if="copyHero.author || Number.isFinite(copyHero.rating)" class="poster-wall__meta">
        <span v-if="copyHero.author"><b>作者</b>{{ copyHero.author }}</span>
        <span v-if="Number.isFinite(copyHero.rating)"><b>评分</b>{{ Number(copyHero.rating).toFixed(1) }}</span>
      </div>
      <div class="poster-wall__progress" aria-hidden="true"><i :style="{ width: `${35 + (copyIndex % 6) * 9}%` }" /></div>
    </article>
  </section>
</template>

<style scoped>
.poster-wall {
  position: relative;
  isolation: isolate;
  container-type: size;
  width: 100%;
  height: 100%;
  overflow: hidden;
  background: var(--paper, #161310);
  color: #eee6d6;
  --wall-opacity: .5;
}
.poster-wall__wall {
  position: absolute;
  inset: -25% -16%;
  z-index: 0;
  display: grid;
  grid-template-columns: repeat(var(--cols), minmax(0, 1fr));
  grid-auto-rows: minmax(82px, 1fr);
  gap: 1.05cqw;
  transform: rotate(-8deg);
  opacity: 1;
}
.poster-wall__column {
  display: grid;
  grid-template-rows: repeat(var(--rows), minmax(0, 1fr));
  gap: 1.05cqw;
  will-change: transform;
  animation: poster-wall-drift var(--speed) ease-in-out infinite alternate;
}
.poster-wall__tile {
  display: grid;
  place-items: center;
  min-width: 0;
  min-height: 0;
  overflow: hidden;
  opacity: var(--wall-opacity);
  filter: saturate(.6) brightness(.76);
  transition: opacity .8s ease;
}
.poster-wall__tile img {
  display: block;
  width: auto;
  height: auto;
  max-width: 100%;
  max-height: 100%;
  object-fit: contain;
  border-radius: var(--poster-radius, 3px);
  box-shadow: 5px 8px 13px rgba(0, 0, 0, .38);
  opacity: 1;
  transition: opacity .3s ease;
}
.poster-wall__tile.is-off img { opacity: 0; }
.poster-wall__tile.is-lit { filter: none; opacity: 1; }
.poster-wall__dye {
  position: absolute;
  inset: 0;
  z-index: 1;
  opacity: .15;
  mix-blend-mode: color;
  pointer-events: none;
  transition: opacity .9s ease;
}
.poster-wall__dye--previous { z-index: 2; opacity: .15; animation: poster-wall-dye-out .9s ease forwards; }
.poster-wall__shade {
  position: absolute;
  inset: 0;
  z-index: 2;
  pointer-events: none;
  background: linear-gradient(90deg, rgba(13, 11, 10, .2), rgba(13, 11, 10, .38) 44%, color-mix(in srgb, var(--paper, #161310) 86%, transparent) 74%, var(--paper, #161310));
}
.poster-wall--splash .poster-wall__shade {
  background: linear-gradient(90deg, rgba(13, 11, 10, .11), rgba(13, 11, 10, .3) 58%, rgba(13, 11, 10, .72));
}
.poster-wall__hero { position: absolute; z-index: 4; left: 6%; top: 11%; bottom: 10%; width: 28%; display: grid; place-items: center; }
.poster-wall__hero :deep(.art-stage) { width: 100%; height: 100%; background: transparent; }
.poster-wall__hero :deep(.art-stage__color) { display: none; }
.poster-wall__copy {
  position: absolute;
  z-index: 6;
  left: 37%;
  right: calc(100% - var(--login-panel-left, 75%) + 24px);
  top: 25%;
  max-width: none;
  padding: clamp(18px, 2.2cqw, 34px) clamp(14px, 1.5cqw, 26px) clamp(18px, 2.2cqw, 34px) clamp(18px, 1.9cqw, 30px);
  isolation: isolate;
  opacity: 1;
  transition: opacity .4s ease;
}
.poster-wall__copy.is-fading { opacity: 0; }
.poster-wall__copy::before {
  content: "";
  position: absolute;
  z-index: -1;
  inset: 0;
  background: linear-gradient(90deg, rgba(17, 15, 14, .85), rgba(17, 15, 14, .95) 44%, rgba(17, 15, 14, .9) 80%, rgba(17, 15, 14, 0));
  pointer-events: none;
}
.poster-wall__eyebrow { margin: 0; color: #cfb995; font-size: clamp(10px, 1.05cqw, 15px); letter-spacing: .22em; }
.poster-wall__copy h2 {
  font: 900 clamp(25px, 3.65cqw, 58px)/1.16 var(--serif, "Songti SC", "Noto Serif SC", serif);
  letter-spacing: .02em;
  margin: .45em 0 .2em;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
  text-wrap: balance;
}
.poster-wall__original { margin: 0; color: #c0b5a5; font-size: clamp(12px, 1.2cqw, 18px); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.poster-wall__meta { display: flex; flex-wrap: wrap; gap: 7px; margin-top: 16px; }
.poster-wall__meta span { font-size: clamp(10px, 1cqw, 14px); padding: 4px 9px; border: 1px solid rgba(239, 229, 210, .33); border-radius: 999px; }
.poster-wall__meta b { font-weight: 400; color: #a89e8f; margin-right: 5px; }
.poster-wall__progress { height: 2px; width: 84px; margin-top: 22px; background: rgba(239, 229, 210, .32); }
.poster-wall__progress i { display: block; height: 100%; background: var(--gold, #e5c990); }
.poster-wall--splash .poster-wall__hero { left: 10%; width: 25%; }
.poster-wall--splash .poster-wall__copy { left: 37%; right: 35%; }
.poster-wall.is-reduced .poster-wall__column { animation: none; }
.poster-wall.is-reduced .poster-wall__copy,
.poster-wall.is-reduced .poster-wall__tile img { transition: none; }
.poster-wall.is-hidden .poster-wall__column { animation-play-state: paused; }
.poster-wall--login :deep(.art-stage__particles) { display: none; }
@keyframes poster-wall-dye-out { to { opacity: 0; } }
@keyframes poster-wall-drift { from { transform: translate3d(0, 0, 0); } to { transform: translate3d(var(--dx), var(--dy), 0); } }
@media (prefers-reduced-motion: reduce) {
  .poster-wall__column { animation: none !important; }
  .poster-wall__copy { transition: none; }
}
:global([data-no-motion]) .poster-wall__column { animation: none !important; }
:global([data-no-motion]) .poster-wall__copy { transition: none; }
.poster-wall.is-narrow { --wall-opacity: .3; }
.poster-wall.is-narrow .poster-wall__wall { inset: -13% -32%; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 3.8cqw; }
.poster-wall.is-narrow .poster-wall__column { gap: 3.8cqw; }
.poster-wall--login.is-narrow .poster-wall__hero { left: 8%; top: 10px; bottom: auto; width: 84%; height: calc(var(--login-panel-top, 60dvh) * .70 - 10px); }
.poster-wall--login.is-narrow .poster-wall__copy {
  left: 7%;
  right: 7%;
  top: calc(var(--login-panel-top, 60dvh) * .72);
  max-width: none;
  max-height: calc(var(--login-panel-top, 60dvh) * .27);
  overflow: hidden;
  padding: 5px 2px;
}
.poster-wall.is-narrow .poster-wall__copy::before { inset: -10px -8px; background: linear-gradient(180deg, rgba(17, 15, 14, .96), rgba(17, 15, 14, .9) 76%, rgba(17, 15, 14, 0)); }
.poster-wall.is-narrow .poster-wall__copy h2 { font-size: 7.1cqw; margin: .22em 0 .16em; }
.poster-wall.is-narrow .poster-wall__original { font-size: 3.1cqw; }
.poster-wall.is-narrow .poster-wall__meta { margin-top: 8px; gap: 5px; }
.poster-wall.is-narrow .poster-wall__meta span { font-size: 2.8cqw; padding: 3px 7px; }
.poster-wall.is-narrow .poster-wall__progress { margin-top: 9px; }
.poster-wall--splash.is-narrow .poster-wall__hero { left: 14%; top: 7%; width: 72%; height: 49%; }
.poster-wall--splash.is-narrow .poster-wall__copy { top: 58%; left: 7%; right: 7%; text-align: center; }
.poster-wall--splash.is-narrow .poster-wall__original,
.poster-wall--splash.is-narrow .poster-wall__meta,
.poster-wall--splash.is-narrow .poster-wall__progress { display: none; }
@media (min-width: 900px) and (max-width: 1399px) {
  .poster-wall--login .poster-wall__hero { left: 5%; top: 5%; bottom: 29%; width: calc(var(--login-panel-left, 60%) - 5% - 28px); }
  .poster-wall--login .poster-wall__copy { left: 5%; right: calc(100% - var(--login-panel-left, 75%) + 24px); top: 74%; padding: 10px 16px; }
  .poster-wall--login .poster-wall__copy h2 { font-size: clamp(24px, 3.3cqw, 42px); }
}
@media (max-height: 700px) and (max-width: 899px) {
  .poster-wall--login .poster-wall__original,
  .poster-wall--login .poster-wall__meta,
  .poster-wall--login .poster-wall__progress { display: none; }
}
@media (max-height: 620px) and (max-width: 899px) {
  .poster-wall--login .poster-wall__copy { display: none; }
  .poster-wall--login.is-narrow .poster-wall__hero { height: calc(var(--login-panel-top, 60dvh) - 22px); }
}
.poster-wall--login.is-landscape .poster-wall__hero { left: 4cqw; top: 8.5%; bottom: auto; height: 83%; width: calc(var(--login-panel-left, 56%) - 4cqw - 20px); }
.poster-wall--login.is-landscape .poster-wall__copy { display: none; }
</style>
