<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { kenBurnsLayout, type ArtItem, type KenBurnsVariant } from '../../lib/art-stage'

const props = withDefaults(defineProps<{
  item: ArtItem
  duration?: number
  variant?: KenBurnsVariant
  mode?: 'login' | 'splash'
  microMotion?: boolean
}>(), { duration: 12000, variant: 'push', mode: 'login', microMotion: false })

const emit = defineEmits<{ ready: [] }>()
const viewport = ref<HTMLElement>()
const natural = ref<{ w: number; h: number }>()
const box = ref<{ w: number; h: number }>({ w: 0, h: 0 })
let observer: ResizeObserver | undefined
let readyEmitted = false

const layout = computed(() => {
  const n = natural.value
  if (!n || box.value.w <= 0 || box.value.h <= 0) return undefined
  const portrait = n.h > n.w * 1.12
  const align = props.mode === 'login' && portrait && box.value.w >= 600 ? 'start' : 'center'
  return kenBurnsLayout(n.w, n.h, box.value.w, box.value.h, props.variant, align, props.mode === 'splash' ? 0.96 : 0.94)
})

const mediaStyle = computed(() => {
  const l = layout.value
  if (!l) return { visibility: 'hidden' as const, width: '1px', height: '1px' }
  return {
    left: `${l.left}px`,
    top: `${l.top}px`,
    width: `${l.width}px`,
    height: `${l.height}px`,
    '--motion-x': `${l.dx}px`,
    '--motion-y': `${l.dy}px`,
    '--motion-scale': l.scale,
  }
})

function measureBox() {
  const el = viewport.value
  if (el) box.value = { w: el.clientWidth, h: el.clientHeight }
}

function onLoad(event: Event) {
  const img = event.target as HTMLImageElement
  natural.value = { w: img.naturalWidth || props.item.w, h: img.naturalHeight || props.item.h }
  measureBox()
  void nextTick(() => {
    if (!readyEmitted && layout.value) {
      readyEmitted = true
      emit('ready')
    }
  })
}

onMounted(() => {
  measureBox()
  observer = new ResizeObserver(measureBox)
  if (viewport.value) observer.observe(viewport.value)
})

onBeforeUnmount(() => observer?.disconnect())
</script>

<template>
  <div
    ref="viewport"
    class="kenburns-renderer"
    :class="{ 'is-micro': microMotion }"
    :style="{ '--motion-duration': `${Math.max(1200, duration)}ms` }"
  >
    <div
      class="kenburns-renderer__media"
      :class="layout ? [`motion-${variant}`, 'is-live'] : undefined"
      :style="mediaStyle"
    >
      <img :src="item.src" alt="" decoding="async" draggable="false" @load="onLoad">
    </div>
    <div class="kenburns-renderer__light" aria-hidden="true" />
    <div class="kenburns-renderer__vignette" aria-hidden="true" />
  </div>
</template>

<style scoped>
.kenburns-renderer { position: absolute; inset: 0; overflow: hidden; pointer-events: none; }
.kenburns-renderer__media { position: absolute; z-index: 1; transform-origin: 50% 50%; }
.kenburns-renderer__media.is-live { animation: kenburns var(--motion-duration) ease-in-out both; }
.kenburns-renderer__media.is-live.motion-pull { animation-name: kenburns-pull; }
.kenburns-renderer.is-micro .kenburns-renderer__media.is-live { animation-name: kenburns-micro; }
.kenburns-renderer__media img { display: block; width: 100%; height: 100%; user-select: none; }
.kenburns-renderer__light {
  position: absolute;
  z-index: 2;
  inset: -50% -20%;
  background: linear-gradient(116deg, transparent 42%, rgba(255, 255, 255, .08) 49%, transparent 57%);
  opacity: 0;
  animation: light-sweep var(--motion-duration, 12s) ease-in-out both;
  pointer-events: none;
}
.kenburns-renderer__vignette {
  position: absolute;
  z-index: 3;
  inset: 0;
  background: radial-gradient(ellipse at center, transparent 48%, rgba(10, 8, 7, .32) 100%);
  opacity: .5;
  animation: vignette-breathe 9s ease-in-out infinite alternate;
  pointer-events: none;
}
@keyframes kenburns {
  from { transform: translate3d(0, 0, 0) scale(1); }
  to { transform: translate3d(var(--motion-x), var(--motion-y), 0) scale(var(--motion-scale)); }
}
@keyframes kenburns-pull {
  from { transform: translate3d(var(--motion-x), var(--motion-y), 0) scale(var(--motion-scale)); }
  to { transform: translate3d(0, 0, 0) scale(1); }
}
@keyframes kenburns-micro {
  from { transform: scale(1); }
  to { transform: scale(1.03); }
}
@keyframes light-sweep {
  0%, 12% { transform: translate3d(-16%, 0, 0); opacity: 0; }
  42% { opacity: .08; }
  78%, 100% { transform: translate3d(16%, 0, 0); opacity: 0; }
}
@keyframes vignette-breathe {
  from { opacity: .42; }
  to { opacity: .52; }
}
@media (prefers-reduced-motion: reduce) {
  .kenburns-renderer__media.is-live,
  .kenburns-renderer.is-micro .kenburns-renderer__media.is-live { animation: none; transform: none; }
  .kenburns-renderer__light { animation: none; opacity: 0; }
  .kenburns-renderer__vignette { animation: none; opacity: .47; }
}
:global([data-no-motion]) .kenburns-renderer__media.is-live,
:global([data-no-motion]) .kenburns-renderer.is-micro .kenburns-renderer__media.is-live { animation: none; transform: none; }
:global([data-no-motion]) .kenburns-renderer__light { animation: none; opacity: 0; }
:global([data-no-motion]) .kenburns-renderer__vignette { animation: none; opacity: .47; }
</style>
