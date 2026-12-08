<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { motionVariant, normalizeArtItem, type ArtItem, type KenBurnsVariant } from '../../lib/art-stage'
import KenBurnsRenderer from './KenBurnsRenderer.vue'

const props = withDefaults(defineProps<{
  items: ArtItem[]
  mode?: 'login' | 'splash'
  interval?: number
  motionDuration?: number
  startIndex?: number
  microMotion?: boolean
}>(), { mode: 'login', interval: 12000, motionDuration: 0, startIndex: 0, microMotion: false })

const emit = defineEmits<{ ready: []; change: [item: ArtItem] }>()

type Frame = { id: number; item: ArtItem; variant: KenBurnsVariant }
const stage = ref<HTMLElement>()
const canvas = ref<HTMLCanvasElement>()
const frames = shallowRef<Frame[]>([])
const activeId = ref(-1)
const previousColor = ref<string>()
const activeColor = ref('#161310')
const reducedMotion = ref(false)
const hidden = ref(false)

let rotationTimer: ReturnType<typeof setTimeout> | undefined
let fadeTimer: ReturnType<typeof setTimeout> | undefined
let colorTimer: ReturnType<typeof setTimeout> | undefined
let particlesFrame = 0
let resizeObserver: ResizeObserver | undefined
let mediaQuery: MediaQueryList | undefined
let readyEmitted = false
let initializing = false
let unmounted = false
let mounted = false
let frameCounter = 0
let cursor = -1
let pointerTarget = { x: 0, y: 0 }
const pointerCurrent = { x: 0, y: 0 }
let appliedParallax = { x: 999, y: 999 }
const imageLoadCache = new Map<string, Promise<boolean>>()
let particles: Array<{ x: number; y: number; speed: number; radius: number; alpha: number }> = []

const normalizedItems = computed(() =>
  props.items.map(item => normalizeArtItem(item)).filter((item): item is ArtItem => !!item),
)
const motionMs = computed(() =>
  props.motionDuration > 0 ? props.motionDuration : props.interval > 0 ? props.interval : 12000,
)
const activeFrame = computed(() => frames.value.find(frame => frame.id === activeId.value))

function preloadImage(item: ArtItem): Promise<boolean> {
  const cached = imageLoadCache.get(item.src)
  if (cached) return cached
  const result = new Promise<boolean>(resolve => {
    if (typeof Image === 'undefined') {
      resolve(true)
      return
    }
    const image = new Image()
    image.onload = () => resolve(true)
    image.onerror = () => resolve(false)
    image.src = item.src
  })
  imageLoadCache.set(item.src, result)
  return result
}

async function activateItem(item: ArtItem, emitReady = false) {
  if (!(await preloadImage(item)) || unmounted) return false
  const previous = activeFrame.value
  const next: Frame = { id: ++frameCounter, item, variant: motionVariant(item, frameCounter) }
  frames.value = previous ? [previous, next] : [next]
  if (previous) {
    if (fadeTimer) clearTimeout(fadeTimer)
    fadeTimer = setTimeout(() => {
      frames.value = frames.value.filter(frame => frame.id === activeId.value)
    }, 900)
    previousColor.value = activeColor.value
    if (colorTimer) clearTimeout(colorTimer)
    colorTimer = setTimeout(() => {
      previousColor.value = undefined
    }, 1200)
  }
  activeId.value = next.id
  activeColor.value = item.color
  cursor = normalizedItems.value.findIndex(candidate => candidate.src === item.src)
  emit('change', item)
  if (emitReady && !readyEmitted) {
    readyEmitted = true
    emit('ready')
  }
  scheduleRotation()
  return true
}

async function initialize() {
  const list = normalizedItems.value
  if (!list.length || initializing || activeFrame.value) return
  initializing = true
  try {
    const wanted = Math.abs(Math.floor(props.startIndex)) % list.length
    for (let offset = 0; offset < list.length; offset++) {
      if (await activateItem(list[(wanted + offset) % list.length]!, true)) return
      if (unmounted) return
    }
  } finally {
    initializing = false
  }
}

function hasOtherItem() {
  const current = activeFrame.value?.item.src
  return normalizedItems.value.some(item => item.src !== current)
}

async function advance() {
  const list = normalizedItems.value
  const current = activeFrame.value
  if (!current || hidden.value || !hasOtherItem()) return
  for (let offset = 1; offset <= list.length; offset++) {
    const item = list[(cursor + offset + list.length) % list.length]!
    if (item.src === current.item.src) continue
    if (await activateItem(item)) return
    if (unmounted) return
  }
}

function scheduleRotation() {
  if (rotationTimer) clearTimeout(rotationTimer)
  rotationTimer = undefined
  if (hidden.value || props.interval <= 0 || !activeFrame.value || !hasOtherItem()) return
  rotationTimer = setTimeout(() => {
    rotationTimer = undefined
    void advance().finally(() => {
      if (!rotationTimer) scheduleRotation()
    })
  }, props.interval)
}

function onRendererReady(id: number) {
  if (!readyEmitted && id === activeId.value) {
    readyEmitted = true
    emit('ready')
  }
}

function updateVisibility() {
  hidden.value = typeof document !== 'undefined' && document.hidden
  if (hidden.value) {
    if (rotationTimer) clearTimeout(rotationTimer)
    rotationTimer = undefined
    pointerTarget = { x: 0, y: 0 }
  } else {
    scheduleRotation()
    startParticles()
  }
}

function canParallax() {
  return (
    props.mode === 'login' &&
    !reducedMotion.value &&
    !hidden.value &&
    typeof window !== 'undefined' &&
    window.matchMedia('(pointer: fine)').matches &&
    window.innerWidth >= 700
  )
}

function setPointer(x: number, y: number) {
  if (!canParallax()) {
    pointerTarget = { x: 0, y: 0 }
    return
  }
  pointerTarget = { x: Math.max(-1, Math.min(1, x)), y: Math.max(-1, Math.min(1, y)) }
}

function resetPointer() {
  pointerTarget = { x: 0, y: 0 }
}

defineExpose({ setPointer, resetPointer })

function isReducedMotion() {
  const mediaReduced = Boolean(mediaQuery?.matches)
  const attrReduced = typeof document !== 'undefined' && document.documentElement.hasAttribute('data-no-motion')
  return mediaReduced || attrReduced
}

function setupReducedMotion() {
  if (typeof window === 'undefined') return
  mediaQuery = window.matchMedia('(prefers-reduced-motion: reduce)')
  reducedMotion.value = isReducedMotion()
  const onChange = () => {
    reducedMotion.value = isReducedMotion()
    if (reducedMotion.value) pointerTarget = { x: 0, y: 0 }
  }
  mediaQuery.addEventListener?.('change', onChange)
  return () => mediaQuery?.removeEventListener?.('change', onChange)
}

function setupParticles() {
  const element = canvas.value
  const host = stage.value
  if (!element || !host || typeof window === 'undefined') return
  const context = element.getContext('2d')
  if (!context) return
  const resize = () => {
    const ratio = Math.min(2, window.devicePixelRatio || 1)
    const width = host.clientWidth
    const height = host.clientHeight
    element.width = Math.max(1, Math.floor(width * ratio))
    element.height = Math.max(1, Math.floor(height * ratio))
    element.style.width = `${width}px`
    element.style.height = `${height}px`
    context.setTransform(ratio, 0, 0, ratio, 0, 0)
    const count = width <= 599 || window.matchMedia('(pointer: coarse)').matches ? 20 : 50
    particles = Array.from({ length: count }, () => ({
      x: Math.random() * width,
      y: Math.random() * height,
      speed: 0.04 + Math.random() * 0.12,
      radius: 1 + Math.random() * 1.5,
      alpha: 0.08 + Math.random() * 0.27,
    }))
  }
  resize()
  resizeObserver?.disconnect()
  resizeObserver = new ResizeObserver(resize)
  resizeObserver.observe(host)
  const tick = () => {
    if (hidden.value || reducedMotion.value || unmounted) {
      particlesFrame = 0
      return
    }
    particlesFrame = requestAnimationFrame(tick)
    const width = host.clientWidth
    const height = host.clientHeight
    pointerCurrent.x += (pointerTarget.x - pointerCurrent.x) * 0.08
    pointerCurrent.y += (pointerTarget.y - pointerCurrent.y) * 0.08
    if (Math.abs(pointerCurrent.x - appliedParallax.x) > 0.002 || Math.abs(pointerCurrent.y - appliedParallax.y) > 0.002) {
      appliedParallax = { ...pointerCurrent }
      host.style.setProperty('--parallax-x', `${(-pointerCurrent.x * 10).toFixed(2)}px`)
      host.style.setProperty('--parallax-y', `${(-pointerCurrent.y * 10).toFixed(2)}px`)
    }
    const dx = -pointerCurrent.x * 18
    const dy = -pointerCurrent.y * 18
    context.clearRect(0, 0, width, height)
    for (const particle of particles) {
      particle.y -= particle.speed
      if (particle.y < -4) particle.y = height + 4
      context.beginPath()
      context.fillStyle = `rgba(255, 245, 218, ${particle.alpha})`
      context.arc(particle.x + dx, particle.y + dy, particle.radius, 0, Math.PI * 2)
      context.fill()
    }
  }
  tick()
}

function startParticles() {
  if (!particlesFrame) setupParticles()
}

watch(normalizedItems, list => {
  if (!list.length) return
  const current = activeFrame.value
  if (!current) {
    if (mounted) void initialize()
    return
  }
  cursor = list.findIndex(item => item.src === current.item.src)
  if (!rotationTimer) scheduleRotation()
})

watch(() => props.interval, scheduleRotation)

watch(reducedMotion, value => {
  if (value) {
    pointerTarget = { x: 0, y: 0 }
    if (particlesFrame) cancelAnimationFrame(particlesFrame)
    particlesFrame = 0
    stage.value?.style.setProperty('--parallax-x', '0px')
    stage.value?.style.setProperty('--parallax-y', '0px')
  } else {
    startParticles()
  }
})

let removeMotionListener: (() => void) | undefined
onMounted(async () => {
  mounted = true
  removeMotionListener = setupReducedMotion()
  document.addEventListener('visibilitychange', updateVisibility)
  hidden.value = document.hidden
  await nextTick()
  setupParticles()
  void initialize()
})

onBeforeUnmount(() => {
  unmounted = true
  if (rotationTimer) clearTimeout(rotationTimer)
  if (fadeTimer) clearTimeout(fadeTimer)
  if (colorTimer) clearTimeout(colorTimer)
  if (particlesFrame) cancelAnimationFrame(particlesFrame)
  resizeObserver?.disconnect()
  removeMotionListener?.()
  if (typeof document !== 'undefined') document.removeEventListener('visibilitychange', updateVisibility)
  imageLoadCache.clear()
})
</script>

<template>
  <div
    ref="stage"
    class="art-stage"
    :class="[`art-stage--${mode}`, { 'is-reduced': reducedMotion }]"
    :style="{ '--fade': '.8s' }"
  >
    <div v-if="previousColor" class="art-stage__color art-stage__color--previous" :style="{ backgroundColor: previousColor }" aria-hidden="true" />
    <div class="art-stage__color art-stage__color--current" :style="{ backgroundColor: activeColor }" aria-hidden="true" />

    <div
      v-for="frame in frames"
      :key="frame.id"
      class="art-stage__frame"
      :class="frame.id === activeId ? 'art-stage__frame--current' : 'art-stage__frame--outgoing'"
    >
      <KenBurnsRenderer
        :item="frame.item"
        :duration="motionMs"
        :micro-motion="microMotion"
        :variant="frame.variant"
        :mode="mode"
        @ready="onRendererReady(frame.id)"
      />
    </div>

    <canvas ref="canvas" class="art-stage__particles" aria-hidden="true" />
    <div class="art-stage__slot"><slot /></div>
  </div>
</template>

<style scoped>
.art-stage {
  position: relative;
  isolation: isolate;
  width: 100%;
  height: 100%;
  min-height: 1px;
  overflow: hidden;
  background: var(--paper, #161310);
  contain: layout paint;
  --parallax-x: 0px;
  --parallax-y: 0px;
}
.art-stage__color, .art-stage__frame, .art-stage__particles, .art-stage__slot { position: absolute; inset: 0; }
.art-stage__color { z-index: 0; pointer-events: none; }
.art-stage__color--current { opacity: 1; }
.art-stage__color--previous { z-index: 1; opacity: 0; animation: color-out 1.2s ease both; }
.art-stage__frame { z-index: 2; will-change: transform; pointer-events: none; transform: translate3d(var(--parallax-x), var(--parallax-y), 0); }
.art-stage__frame--current { opacity: 1; animation: frame-in var(--fade, 1.4s) ease both; }
.art-stage__frame--outgoing { z-index: 3; animation: frame-out 1.4s ease both; }
.art-stage__particles { z-index: 5; pointer-events: none; opacity: .9; }
.art-stage__slot { z-index: 6; pointer-events: auto; }
@keyframes color-out { from { opacity: 1; } to { opacity: 0; } }
@keyframes frame-in { from { opacity: 0; } to { opacity: 1; } }
@keyframes frame-out { from { opacity: 1; } to { opacity: 0; } }
@media (prefers-reduced-motion: reduce) {
  .art-stage__frame { transform: none; }
  .art-stage__particles { opacity: 0; }
}
:global([data-no-motion]) .art-stage__frame { transform: none; }
:global([data-no-motion]) .art-stage__particles { opacity: 0; }
</style>
