<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { isCoverImageValid, titleHue } from '../../lib/novel'

const props = withDefaults(defineProps<{
  title: string
  author?: string | null
  coverUrl?: string | null
  compact?: boolean
}>(), {
  author: '',
  coverUrl: null,
  compact: false,
})

const imageReady = ref(false)
const imageFailed = ref(false)
const hue = computed(() => titleHue(props.title))

watch(() => props.coverUrl, () => {
  imageReady.value = false
  imageFailed.value = false
})

function onLoad(event: Event) {
  const img = event.target as HTMLImageElement | null
  if (!img) return
  if (isCoverImageValid(img.naturalWidth, img.naturalHeight)) {
    imageReady.value = true
  } else {
    imageReady.value = false
    imageFailed.value = true
  }
}

function onError() {
  imageReady.value = false
  imageFailed.value = true
}
</script>

<template>
  <span class="nc" :class="{ 'has-img': imageReady, compact }" :style="{ '--h': String(hue) }">
    <img
      v-if="coverUrl && !imageFailed"
      :src="coverUrl"
      :alt="title"
      class="nc-img"
      loading="lazy"
      decoding="async"
      v-show="imageReady"
      @load="onLoad"
      @error="onError"
    >
    <template v-if="!imageReady">
      <span class="t">{{ title }}</span>
      <span v-if="!compact && author" class="a">{{ author }}</span>
    </template>
  </span>
</template>
