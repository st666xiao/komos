<script setup lang="ts">
import { computed, defineAsyncComponent, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import type { ArtItem } from '../../lib/art-stage'
import { cachedSplashArt, cachedWallArt, warmCachedDailyArt } from '../../lib/daily-art'
import { roomPreferences } from '../../lib/room-preferences'
import { currentUser } from '../../router'
import { BUNDLED_SPLASH_ART } from '../../lib/splash-art-bundled'
import {
  canStartBriefSplash,
  canStartFullSplash,
  isSplashBlockedPath,
  isSplashHomePath,
  pickNextArtItem,
  SPLASH_SESSION_KEYS,
  SPLASH_TIMING,
  splashItemKey,
  splashStyleOn,
  type SplashStyle,
} from '../../lib/splash-settings'
import { splashPreview } from '../../lib/splash-preview'
import type { Station } from '../../lib/station/engine'
import ArtStage from './ArtStage.vue'
import BrandLogo from '../brand/BrandLogo.vue'
import SplashPosterWall from './SplashPosterWall.vue'

type Kind = 'full' | 'brief'

const loadStation = () => import('./StationStage.vue')
const StationStage = defineAsyncComponent(loadStation)

const route = useRoute()
const router = useRouter()

const visible = ref(false)
const leaving = ref(false)
const kind = ref<Kind>('full')
const reduced = ref(false)
const stageItems = shallowRef<ArtItem[]>([])
const station = shallowRef<Station>()
const wallTiles = computed<ArtItem[]>(() =>
  cachedWallArt.value.length ? cachedWallArt.value : [...BUNDLED_SPLASH_ART],
)
const wallOn = computed(() => roomPreferences.loginWallEnabled.value)
const splashMode = computed(() => roomPreferences.splashMode.value)
const isAuthenticated = computed(() => Boolean(currentUser.value))
const motionMs = computed(() => (kind.value === 'brief' ? SPLASH_TIMING.BRIEF_HOLD_MS : SPLASH_TIMING.MAX_MS))
const fadeMs = computed(() =>
  kind.value === 'brief'
    ? (reduced.value ? SPLASH_TIMING.BRIEF_REDUCED_FADE_MS : SPLASH_TIMING.BRIEF_FADE_MS)
    : SPLASH_TIMING.FADE_MS,
)

let minTimer: ReturnType<typeof setTimeout> | undefined
let hardTimer: ReturnType<typeof setTimeout> | undefined
let fadeTimer: ReturnType<typeof setTimeout> | undefined
let swallowTimer: ReturnType<typeof setTimeout> | undefined
let swallowFn: ((event: Event) => void) | undefined
let appReady = false
let starting = false
let gaveUp = false
let unmounted = false
let lastEndAt = 0
let hiddenAt = 0
let shownAt = 0
let stationBroken = false
/** 设置页点「看一眼」时多停一会儿，点一下就关。 */
let heldMs = 0

function getRecent(): string[] {
  try {
    const value = JSON.parse(localStorage.getItem(SPLASH_SESSION_KEYS.recent) || '[]')
    return Array.isArray(value) ? value.filter((x): x is string => typeof x === 'string') : []
  } catch {
    return []
  }
}

function markRecent(item: ArtItem) {
  try {
    const key = splashItemKey(item)
    const next = [...getRecent().filter(x => x !== key), key].slice(-3)
    localStorage.setItem(SPLASH_SESSION_KEYS.recent, JSON.stringify(next))
  } catch {
    // ignore
  }
}

function sessionSeen() {
  try {
    return (
      sessionStorage.getItem(SPLASH_SESSION_KEYS.seen) === '1' ||
      sessionStorage.getItem(SPLASH_SESSION_KEYS.legacySeen) === '1'
    )
  } catch {
    return false
  }
}

function markSeen() {
  try {
    sessionStorage.setItem(SPLASH_SESSION_KEYS.seen, '1')
    sessionStorage.removeItem(SPLASH_SESSION_KEYS.legacySeen)
  } catch {
    // ignore
  }
}

function sessionGaveUp() {
  if (gaveUp) return true
  try {
    return sessionStorage.getItem(SPLASH_SESSION_KEYS.gaveUp) === '1'
  } catch {
    return false
  }
}

function giveUp() {
  gaveUp = true
  try {
    sessionStorage.setItem(SPLASH_SESSION_KEYS.gaveUp, '1')
  } catch {
    // ignore
  }
}

function pool(): readonly ArtItem[] {
  return cachedSplashArt.value.length ? cachedSplashArt.value : BUNDLED_SPLASH_ART
}

function preload(item: ArtItem, timeoutMs: number): Promise<boolean> {
  return new Promise(resolve => {
    const image = new Image()
    let done = false
    const finishLoad = (ok: boolean) => {
      if (done) return
      done = true
      clearTimeout(timer)
      resolve(ok)
    }
    const timer = setTimeout(() => finishLoad(false), timeoutMs)
    image.onload = () => finishLoad(true)
    image.onerror = () => finishLoad(false)
    image.src = item.src
  })
}

/** 今日站先在后台准备好再盖上来；来不及或画不了时没有返回值。 */
async function stationReady(style: SplashStyle, timeoutMs: number): Promise<Station | undefined> {
  if (stationBroken || splashStyleOn(style, new Date()) !== 'station') return
  const warm = Promise.all([loadStation(), import('../../lib/station/engine').then(engine => engine.warmStation())])
    .then(([, ready]) => ready, () => { stationBroken = true; return undefined })
  return Promise.race([warm, new Promise<undefined>(resolve => setTimeout(resolve, timeoutMs))])
}

async function preparePoster(timeoutMs: number): Promise<ArtItem | undefined> {
  const item = pickNextArtItem(pool(), getRecent()) ?? BUNDLED_SPLASH_ART[0]!
  return await preload(item, timeoutMs) ? item : undefined
}

function clearTimers() {
  if (minTimer) clearTimeout(minTimer)
  if (hardTimer) clearTimeout(hardTimer)
  minTimer = hardTimer = undefined
}

function removeListeners() {
  window.removeEventListener('keydown', onKey, true)
}

function removeSwallow() {
  if (swallowTimer) {
    clearTimeout(swallowTimer)
    swallowTimer = undefined
  }
  if (swallowFn) {
    window.removeEventListener('click', swallowFn, true)
    swallowFn = undefined
  }
}

/** 「看一眼」不算进冷却，看完马上回首页，过场照常放。 */
function markEnd() {
  if (!heldMs) lastEndAt = Date.now()
}

function finish() {
  if (!visible.value || leaving.value) return
  leaving.value = true
  markEnd()
  clearTimers()
  removeListeners()
  fadeTimer = setTimeout(() => {
    visible.value = false
    leaving.value = false
    fadeTimer = undefined
    markEnd()
  }, fadeMs.value)
}

function dismissNow() {
  clearTimers()
  removeListeners()
  if (fadeTimer) {
    clearTimeout(fadeTimer)
    fadeTimer = undefined
  }
  if (visible.value) markEnd()
  visible.value = false
  leaving.value = false
}

function onKey() {
  finish()
}

function onPointerSkip() {
  finish()
  removeSwallow()
  swallowFn = (event: Event) => {
    event.stopPropagation()
    event.preventDefault()
  }
  window.addEventListener('click', swallowFn, true)
  swallowTimer = setTimeout(removeSwallow, 600)
}

const minMs = () => heldMs || (station.value ? SPLASH_TIMING.STATION_MIN_MS : SPLASH_TIMING.MIN_MS)

function tryFinishWhenReady() {
  if (appReady && visible.value && kind.value === 'full' && Date.now() - shownAt >= minMs()) {
    finish()
  }
}

function checkReducedMotion() {
  const media = typeof window.matchMedia === 'function' && window.matchMedia('(prefers-reduced-motion: reduce)').matches
  const attr = typeof document !== 'undefined' && document.documentElement.hasAttribute('data-no-motion')
  return media || attr
}

function show(next: Kind, scene: ArtItem | Station, holdMs = 0) {
  const item = 'canvas' in scene ? undefined : scene
  station.value = 'canvas' in scene ? scene : undefined
  if (item) markRecent(item)
  heldMs = holdMs
  kind.value = next
  reduced.value = checkReducedMotion()
  stageItems.value = item ? [item] : []
  leaving.value = false
  visible.value = true
  shownAt = Date.now()
  window.addEventListener('keydown', onKey, true)
  if (next === 'brief') {
    minTimer = setTimeout(finish, reduced.value ? SPLASH_TIMING.BRIEF_MIN_MS : SPLASH_TIMING.BRIEF_HOLD_MS)
    hardTimer = setTimeout(finish, SPLASH_TIMING.BRIEF_MAX_MS)
  } else {
    minTimer = setTimeout(tryFinishWhenReady, minMs())
    hardTimer = setTimeout(finish, Math.max(heldMs, station.value ? SPLASH_TIMING.STATION_MAX_MS : SPLASH_TIMING.MAX_MS))
  }
}

function checkFull(force = false) {
  if (unmounted) return false
  return canStartFullSplash({
    authenticated: isAuthenticated.value,
    path: route.path,
    mode: splashMode.value,
    seen: sessionSeen(),
    gaveUp: sessionGaveUp(),
    force,
  })
}

async function maybeStart(force = false) {
  if (starting || visible.value || !checkFull(force)) return
  starting = true
  try {
    let scene: ArtItem | Station | undefined = await stationReady(roomPreferences.splashStyle.value, SPLASH_TIMING.LOAD_TIMEOUT_MS)
    if (!scene) {
      await Promise.race([
        warmCachedDailyArt(roomPreferences.dailyArtCoversOnly.value),
        new Promise<void>(resolve => setTimeout(resolve, SPLASH_TIMING.CACHE_RACE_MS)),
      ])
      if (!checkFull(force) || visible.value) return
      scene = await preparePoster(SPLASH_TIMING.LOAD_TIMEOUT_MS)
      if (!scene) {
        if (!force) giveUp()
        return
      }
    }
    if (!checkFull(force) || visible.value) return
    markSeen()
    show('full', scene)
  } finally {
    starting = false
  }
}

async function maybeStartBrief(path: string) {
  const okCheck = () =>
    !unmounted &&
    route.path === path &&
    canStartBriefSplash({
      authenticated: isAuthenticated.value,
      visible: visible.value,
      mode: splashMode.value,
      seen: sessionSeen(),
      path,
      now: Date.now(),
      lastEndAt,
    })
  if (starting || !okCheck()) return
  starting = true
  try {
    let scene: ArtItem | Station | undefined = await stationReady(roomPreferences.splashStyle.value, SPLASH_TIMING.BRIEF_LOAD_TIMEOUT_MS)
    // 选了今日站却没来得及准备好，这次就不放过场，不拿海报顶替。
    if (!scene && (stationBroken || splashStyleOn(roomPreferences.splashStyle.value, new Date()) === 'poster')) {
      await Promise.race([
        warmCachedDailyArt(roomPreferences.dailyArtCoversOnly.value),
        new Promise<void>(resolve => setTimeout(resolve, 150)),
      ])
      scene = await preparePoster(SPLASH_TIMING.BRIEF_LOAD_TIMEOUT_MS)
    }
    if (!scene || !okCheck()) return
    show('brief', scene)
  } finally {
    starting = false
  }
}

function onVisibility() {
  if (document.visibilityState === 'hidden') {
    hiddenAt = Date.now()
    return
  }
  const away = hiddenAt ? Date.now() - hiddenAt : 0
  hiddenAt = 0
  if (away >= SPLASH_TIMING.AWAY_MS) void maybeStart(true)
}

watch(
  [isAuthenticated, () => roomPreferences.ready.value],
  ([authed, prefsReady]) => {
    if (!authed && visible.value) {
      dismissNow()
      return
    }
    if (authed && prefsReady) void maybeStart()
  },
  { immediate: true },
)

watch(
  () => route.path,
  path => {
    if (visible.value && isSplashBlockedPath(path)) dismissNow()
    else if (roomPreferences.ready.value) void maybeStart()
  },
)

watch(splashPreview, async request => {
  if (!request || visible.value || starting) return
  starting = true
  try {
    const scene = await stationReady(request.style, 5000) ?? await preparePoster(5000)
    if (scene && !unmounted && !visible.value) show('full', scene, SPLASH_TIMING.PREVIEW_MS)
  } finally {
    starting = false
  }
})

let removeGuard: (() => void) | undefined
onMounted(() => {
  void router.isReady().then(() => {
    appReady = true
    tryFinishWhenReady()
    if (roomPreferences.ready.value) void maybeStart()
  })
  document.addEventListener('visibilitychange', onVisibility)
  removeGuard = router.afterEach((to, from) => {
    // 刚从 /login 进来已看过登录舞台，标记 seen 且不触发二次开屏
    if (from.path === '/login' || from.name === 'login') {
      markSeen()
      lastEndAt = Date.now()
      return
    }
    if (from.matched.length === 0 || from.path === to.path) return
    if (!isSplashHomePath(to.path) || isSplashBlockedPath(to.path)) return
    void maybeStartBrief(to.path)
  })
})

onBeforeUnmount(() => {
  unmounted = true
  clearTimers()
  removeListeners()
  removeSwallow()
  document.removeEventListener('visibilitychange', onVisibility)
  removeGuard?.()
  if (fadeTimer) clearTimeout(fadeTimer)
})
</script>

<template>
  <div
    v-if="visible"
    class="splash-screen"
    :class="[`splash-screen--${kind}`, { 'is-leaving': leaving, 'is-reduced': reduced }]"
    :style="{ '--splash-fade': `${fadeMs}ms` }"
    role="status"
    aria-label="正在进入 Komos"
    @pointerdown="onPointerSkip"
  >
    <StationStage
      v-if="station"
      class="splash-screen__stage"
      :station="station"
      :still="reduced"
    />
    <SplashPosterWall
      v-else-if="wallOn"
      class="splash-screen__stage"
      :hero="stageItems"
      :tiles="wallTiles"
      mode="splash"
      :interval="0"
      :motion-ms="motionMs"
    />
    <ArtStage
      v-else
      class="splash-screen__stage"
      :items="stageItems"
      mode="splash"
      :interval="0"
      :motion-duration="motionMs"
      :start-index="0"
    />
    <div v-if="!station" class="splash-screen__scrim" aria-hidden="true" />
    <div v-if="!station" class="splash-screen__caption">
      <BrandLogo class="splash-screen__logo" />
      <span v-if="kind === 'full'" class="splash-screen__progress" aria-hidden="true"><i /></span>
    </div>
    <span v-if="kind === 'full'" class="splash-screen__skip">点击跳过</span>
  </div>
</template>

<style scoped>
.splash-screen {
  position: fixed;
  inset: 0;
  z-index: 10000;
  overflow: hidden;
  background: var(--paper, #161310);
  color: #ece5d3;
  cursor: pointer;
  opacity: 1;
  transition: opacity var(--splash-fade, .5s) ease;
}
.splash-screen.is-leaving { opacity: 0; pointer-events: none; }
.splash-screen__stage { position: absolute; inset: 0; transition: transform var(--splash-fade, .5s) ease; }
.splash-screen.is-leaving .splash-screen__stage { transform: scale(1.02); }
.splash-screen__scrim {
  position: absolute;
  inset: 0;
  z-index: 2;
  pointer-events: none;
  background: linear-gradient(0deg, rgba(18, 15, 13, .72), transparent 38%);
  opacity: .72;
}
.splash-screen__caption {
  position: absolute;
  z-index: 4;
  left: 28px;
  bottom: 28px;
  display: flex;
  align-items: center;
  gap: 9px;
  font-family: var(--serif, "Songti SC", "Noto Serif SC", serif);
  font-size: 15px;
  letter-spacing: .14em;
  text-shadow: 0 1px 12px #000;
  pointer-events: none;
}
.splash-screen__logo {
  height: 28px;
  filter: drop-shadow(0 1px 8px rgba(0, 0, 0, .7));
}
.splash-screen__progress {
  position: absolute;
  left: 0;
  bottom: -13px;
  width: 132px;
  height: 1px;
  overflow: hidden;
  background: rgba(236, 229, 211, .28);
  transform-origin: left;
}
.splash-screen__progress i {
  display: block;
  width: 100%;
  height: 100%;
  background: #e8e0cd;
  transform-origin: left;
  transform: scaleX(0);
  animation: splash-progress 3.2s linear forwards;
}
@keyframes splash-progress { to { transform: scaleX(1); } }
.splash-screen__skip {
  position: absolute;
  right: 24px;
  bottom: 25px;
  z-index: 4;
  opacity: 0;
  animation: skip-in .5s ease 1s forwards;
  font-size: 11px;
  letter-spacing: .1em;
  pointer-events: none;
}
@keyframes skip-in { to { opacity: .72; } }
@keyframes splash-brief-in { from { opacity: 0; } to { opacity: 1; } }
.splash-screen--brief { animation: splash-brief-in .2s ease-out; }
.splash-screen--brief.is-reduced { animation-duration: .25s; }
.splash-screen--brief.is-leaving { animation: none; }
.splash-screen--brief :deep(.poster-wall__copy) { display: none; }
.splash-screen--brief.is-reduced.is-leaving .splash-screen__stage,
.splash-screen.is-reduced.is-leaving .splash-screen__stage { transform: none; }
@media (prefers-reduced-motion: reduce) {
  .splash-screen.is-leaving .splash-screen__stage { transform: none; }
}
</style>
