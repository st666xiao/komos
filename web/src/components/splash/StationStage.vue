<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { parkStation, stationDate, type Station } from '../../lib/station/engine'
import BrandLogo from '../brand/BrandLogo.vue'

const props = defineProps<{ station: Station; still: boolean }>()

const host = ref<HTMLElement>()
const now = new Date()
const clock = `${String(now.getHours()).padStart(2, '0')}:${String(now.getMinutes()).padStart(2, '0')}`
const { station } = props

onMounted(() => {
  host.value!.append(station.canvas)
  station.start(now, props.still)
})
onBeforeUnmount(() => parkStation(station))
</script>

<template>
  <div class="station" data-testid="splash-station">
    <div ref="host" class="station__sea" aria-hidden="true" />
    <p class="station__title">
      <b>今日</b><span>{{ stationDate(now) }}</span>
    </p>
    <BrandLogo class="station__logo" />
    <time class="station__clock">{{ clock }}</time>
  </div>
</template>

<style scoped>
.station {
  --edge-x: clamp(22px, 4.4vw, 72px);
  --edge-y: clamp(28px, 6.5vh, 64px);
  background: #22296a;
  color: #fff;
  font-family: var(--serif, "Songti SC", "Noto Serif SC", serif);
}
.station__sea, .station__sea :deep(canvas) { position: absolute; inset: 0; display: block; width: 100%; height: 100%; }
.station__title {
  position: absolute;
  top: calc(var(--edge-y) + env(safe-area-inset-top));
  left: var(--edge-x);
  margin: 0;
  writing-mode: vertical-rl;
  text-shadow: 0 1px 18px rgba(10, 20, 50, .35);
}
.station__title b { display: block; font-size: clamp(44px, 7.4vh, 72px); font-weight: 600; line-height: 1; letter-spacing: .16em; }
.station__title span { display: block; margin-right: 16px; padding-top: .5em; font-size: clamp(14px, 1.9vh, 17px); line-height: 1.2; letter-spacing: .22em; }
.station__logo {
  position: absolute;
  top: calc(var(--edge-y) + env(safe-area-inset-top));
  right: var(--edge-x);
  height: clamp(20px, 2.7vh, 26px);
  filter: drop-shadow(0 1px 8px rgba(10, 20, 50, .35));
}
.station__clock {
  position: absolute;
  left: var(--edge-x);
  bottom: max(clamp(20px, 4vh, 40px), env(safe-area-inset-bottom));
  font-size: 20px;
  letter-spacing: .08em;
  font-variant-numeric: tabular-nums;
  text-shadow: 0 1px 10px rgba(10, 20, 50, .5);
}
</style>
