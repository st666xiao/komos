<script setup lang="ts">
import { onBeforeUnmount, ref, watch, watchEffect } from 'vue'
import { t } from '../../i18n'
import { arrivalRemaining } from '../../lib/wall-arrivals'

const props = withDefaults(defineProps<{
  src?: string
  width?: number
  height?: number
  eager?: boolean
  alt?: string
  poster?: boolean
  unread?: boolean
  newSince?: string
  smallRibbon?: boolean
  libraryLabel?: string
}>(), { width: 240, height: 360, alt: '', poster: true, unread: false })

const newArrival = ref(false)
watchEffect(onCleanup => {
  const remaining = arrivalRemaining(props.newSince)
  newArrival.value = remaining > 0
  if (!newArrival.value) return
  const expiry = setTimeout(() => { newArrival.value = false }, remaining)
  onCleanup(() => clearTimeout(expiry))
})

const failed = ref(false)
const picture = ref<HTMLElement>()
const delays = [1500, 5000, 15000]
let attempts = 0
let inView = false
let observer: IntersectionObserver | undefined
let timer: ReturnType<typeof setTimeout> | undefined

function scheduleRetry() {
  clearTimeout(timer)
  if (!failed.value || !inView || document.hidden || attempts >= delays.length) return
  timer = setTimeout(() => {
    if (!inView || document.hidden) return
    attempts++
    // 重新挂载相同 URL 的图片，保留浏览器和服务端原有缓存规则。
    failed.value = false
  }, delays[attempts])
}

function stopRetries() {
  clearTimeout(timer)
  observer?.disconnect()
  observer = undefined
  inView = false
  document.removeEventListener('visibilitychange', scheduleRetry)
}

function imageFailed() {
  failed.value = true
  if (attempts >= delays.length) {
    stopRetries()
    return
  }
  if (!observer && picture.value && typeof IntersectionObserver !== 'undefined') {
    observer = new IntersectionObserver(([entry], source) => {
      if (observer !== source) return
      inView = entry.intersectionRatio >= .01
      scheduleRetry()
    }, { threshold: .01 })
    observer.observe(picture.value)
    document.addEventListener('visibilitychange', scheduleRetry)
  }
  scheduleRetry()
}

watch(() => props.src, () => {
  stopRetries()
  attempts = 0
  failed.value = false
})
onBeforeUnmount(stopRetries)
</script>

<template>
  <span ref="picture" class="picture" :class="{ 'is-poster': poster, 'unread-cover': unread }" :style="{ aspectRatio: width + '/' + height }">
    <img v-if="src && !failed" :key="src" :src="src" :alt="alt" :width="width" :height="height"
      :loading="eager ? 'eager' : 'lazy'" decoding="async" @error="imageFailed" @load="stopRetries">
    <span v-if="libraryLabel" class="cover-library">{{ libraryLabel }}</span>
    <span v-if="newArrival" class="new-bubble" :class="{ small: smallRibbon }" data-testid="new-arrival-ribbon">{{ t('wallNewRibbon') }}</span>
  </span>
</template>

<style scoped>
.picture {
  display: block;
  overflow: hidden;
  background-color: var(--raised-2);
  background-image: repeating-linear-gradient(135deg, var(--grid) 0 2px, transparent 2px 7px);
}
img { display: block; width: 100%; height: 100%; object-fit: cover; }
.picture:has(> :is(.new-bubble, .cover-library)) { position: relative; }
.cover-library {
  position: absolute; inset: 5px auto auto 5px; max-width: 75%; padding: 1px 5px; overflow: hidden;
  white-space: nowrap; text-overflow: ellipsis; font: 11px/1.5 var(--mono);
  border: 1px solid var(--line); background: var(--paper); color: var(--text);
}
.new-bubble {
  position: absolute; top: 9px; right: -20px; width: 64px; transform: rotate(45deg);
  text-align: center; background: var(--hanko); color: var(--on-hanko); font: 600 11px/1.45 var(--sans);
}
.new-bubble.small { top: 3px; right: -10px; width: 34px; font-size: 9px; }
</style>

<style>
.picture:has(> .new-bubble) ~ .catalog-badges { inset-block-start: 30px; }
.picture.is-poster > img { object-fit: contain; }
:root[data-poster-stretch] .picture.is-poster > img { object-fit: fill; }
:root[data-blur-unread] .picture.unread-cover > img {
  filter: blur(8px);
  transition: filter 180ms ease;
}
:root[data-blur-unread] a:hover .picture.unread-cover > img,
:root[data-blur-unread] a:focus-visible .picture.unread-cover > img,
:root[data-blur-unread] .picture.unread-cover:hover > img {
  filter: none;
}
</style>
