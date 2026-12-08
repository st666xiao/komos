<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import type { ArtItem } from '../../lib/art-stage'
import { cachedSplashArt, cachedWallArt, warmCachedDailyArt } from '../../lib/daily-art'
import { BUNDLED_SPLASH_ART } from '../../lib/splash-art-bundled'
import { readStoredLoginWallEnabled } from '../../lib/splash-settings'
import ArtStage from './ArtStage.vue'
import SplashPosterWall from './SplashPosterWall.vue'

const wallEnabled = ref(readStoredLoginWallEnabled())
const stageReady = ref(false)
const wallRef = ref<InstanceType<typeof SplashPosterWall>>()
const singleRef = ref<InstanceType<typeof ArtStage>>()

const hasCache = computed(() => cachedWallArt.value.length > 0 || cachedSplashArt.value.length > 0)
const heroItems = computed<ArtItem[]>(() =>
  cachedSplashArt.value.length ? cachedSplashArt.value : [...BUNDLED_SPLASH_ART],
)
const wallTiles = computed<ArtItem[]>(() =>
  cachedWallArt.value.length ? cachedWallArt.value : [...BUNDLED_SPLASH_ART],
)

let hostEl: HTMLElement | null = null
function onPointerMove(e: PointerEvent) {
  if (!hostEl) return
  const x = (e.clientX / (window.innerWidth || 1)) * 2 - 1
  const y = (e.clientY / (window.innerHeight || 1)) * 2 - 1
  wallRef.value?.setPointer(x, y)
  singleRef.value?.setPointer(x, y)
}
function onPointerLeave() {
  wallRef.value?.resetPointer()
  singleRef.value?.resetPointer()
}

onMounted(async () => {
  wallEnabled.value = readStoredLoginWallEnabled()
  await Promise.race([
    warmCachedDailyArt(),
    new Promise<void>(resolve => setTimeout(resolve, 400)),
  ])
  stageReady.value = true
  hostEl = document.querySelector('.login')
  hostEl?.addEventListener('pointermove', onPointerMove as EventListener)
  hostEl?.addEventListener('pointerleave', onPointerLeave)
})

onBeforeUnmount(() => {
  hostEl?.removeEventListener('pointermove', onPointerMove as EventListener)
  hostEl?.removeEventListener('pointerleave', onPointerLeave)
})
</script>

<template>
  <div
    class="art"
    :data-posters="hasCache ? 'cache' : 'bundled'"
    :data-stage="wallEnabled ? 'wall' : 'single'"
    aria-hidden="true"
  >
    <template v-if="stageReady">
      <SplashPosterWall
        v-if="wallEnabled"
        ref="wallRef"
        mode="login"
        :hero="heroItems"
        :tiles="wallTiles"
        :interval="12000"
      />
      <ArtStage
        v-else
        ref="singleRef"
        mode="login"
        :items="heroItems"
        :interval="12000"
      />
    </template>
  </div>
</template>

<style scoped>
.art { position: absolute; inset: 0; overflow: hidden; pointer-events: none; }
</style>
