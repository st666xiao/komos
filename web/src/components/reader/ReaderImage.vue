<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { fetchReaderImage, scheduleReaderImage } from '../../lib/reader-images'
import { t } from '../../i18n'
import type { ReaderPage } from '../../api/reader'

const props = defineProps<{ page: ReaderPage; src: string; lazy: boolean; active: boolean; measure?: boolean }>()
const emit = defineEmits<{ state: ['loading' | 'ready' | 'failed']; landscape: [] }>()
const state = ref<'loading' | 'ready' | 'failed'>('loading')
watch(state, value => emit('state', value))
const retry = ref(0)
const measured = ref<number>()
const aspect = computed(() => props.page.width && props.page.height ? props.page.width / props.page.height : measured.value ?? 2 / 3)
const frameSource = ref('')
const root = ref<HTMLElement>()
const imageSource = ref<string>()
const inRange = ref(false)
let observer: IntersectionObserver | undefined
let release: (() => void) | undefined

onMounted(() => {
  emit('state', state.value)
  if (!root.value || props.page.frame) return
  observer = new IntersectionObserver(entries => {
    if (entries.some(entry => entry.isIntersecting)) {
      inRange.value = true
      observer?.disconnect()
    }
  }, { rootMargin: '650px 0px' })
  observer.observe(root.value)
})

onBeforeUnmount(() => {
  observer?.disconnect()
})
watch(() => [props.page.frame, props.active, retry.value] as const, async ([frame, active], _, onCleanup) => {
  if (!frame || !active) return
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  frameSource.value = ''
  state.value = 'loading'
  try {
    const response = await fetch(frame, { method: 'GET', signal: controller.signal })
    await response.body?.cancel()
    if (!response.ok) throw new Error('Publication page request failed')
    if (!controller.signal.aborted) frameSource.value = frame
  } catch {
    if (!controller.signal.aborted) state.value = 'failed'
  }
}, { immediate: true })
const visibleSource = () =>
  !props.page.frame && (!props.lazy || props.active || inRange.value) ? props.src : undefined

watch([visibleSource, retry], ([src, attempts], _, onCleanup) => {
  imageSource.value = undefined
  if (!src) return
  state.value = 'loading'
  const controller = new AbortController()
  let objectUrl: string | undefined
  const cancel = scheduleReaderImage(() => props.active, async () => {
    try {
      const image = await fetchReaderImage(src, controller.signal, attempts > 0)
      if (controller.signal.aborted) return
      objectUrl = URL.createObjectURL(image)
      imageSource.value = objectUrl
    } catch {
      if (controller.signal.aborted) return
      cancel()
      state.value = 'failed'
    }
  })
  release = cancel
  onCleanup(() => {
    controller.abort()
    cancel()
    if (objectUrl) URL.revokeObjectURL(objectUrl)
  })
}, { immediate: true })

function failed(event: Event) {
  const target = event.target
  if (!(target instanceof HTMLImageElement) || !target.isConnected
    || !imageSource.value || target.getAttribute('src') !== imageSource.value) return
  release?.()
  state.value = 'failed'
}

async function loaded(event: Event) {
  const target = event.target
  if (target instanceof HTMLImageElement) {
    await target.decode().catch(() => {})
    if (!target.isConnected || target.getAttribute('src') !== imageSource.value) return
    release?.()
    if (props.measure && target.naturalWidth && target.naturalHeight) {
      measured.value = target.naturalWidth / target.naturalHeight
      if (measured.value > 1) emit('landscape')
    }
    state.value = target.naturalWidth ? 'ready' : 'failed'
  } else {
    state.value = 'ready'
  }
}
</script>

<template>
  <div ref="root" class="reader-image" :data-page="page.number" :data-state="state"
    :style="{ '--ratio': page.width && page.height ? page.width + ' / ' + page.height : measured ? measured + ' / 1' : '2 / 3', '--image-aspect': aspect }">
    <iframe v-if="page.frame && active && frameSource" :key="frameSource" :src="frameSource" sandbox="" referrerpolicy="no-referrer"
      :title="t('pageLabel', { page: page.number })" @load="loaded" />
    <img v-else-if="!page.frame" :key="imageSource" :src="imageSource"
      :alt="t('pageLabel', { page: page.number })" :width="page.width ?? undefined" :height="page.height ?? undefined"
      decoding="async" draggable="false"
      @load="loaded" @error="failed">
    <span v-if="active && state === 'loading'" class="image-state" role="status">{{ t('readerLoading') }}</span>
    <button v-else-if="state === 'failed'" class="image-state" @click.stop="retry++; state = 'loading'">
      {{ t('readerPageError') }} · {{ t('readerRetry') }}
    </button>
  </div>
</template>
