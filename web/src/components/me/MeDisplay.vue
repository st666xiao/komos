<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { describeApiError } from '../../api/client'
import {
  CLIENT_SETTING,
  deleteUserClientSettings,
  saveUserClientSettings,
  settingFlag,
} from '../../api/clientSettings'
import { listSeries } from '../../api/series'
import { type BlockedTag } from '../../api/doujin'
import { readPreferences, updatePreferences } from '../../api/personal'
import { t } from '../../i18n'
import {
  DOUJIN_PREF_KEYS,
  formatNamespaceLabel,
  normalizeBlockedTagInput,
  parseBlockedTagsPref,
} from '../../lib/doujin'
import {
  clientSettingsState,
  landingPrefs,
  libraryPrefs,
  orderedUserLibraries,
  reloadClientSettings,
} from '../../lib/client-settings'
import { encodeLibraryPrefs, moveItem, type Landing } from '../../lib/library-prefs'
import { reloadRoomPreferences, roomPreferences, saveRoomPreferences } from '../../lib/room-preferences'
import type { SplashMode, SplashStyle } from '../../lib/splash-settings'
import { previewSplash } from '../../lib/splash-preview'

const controller = new AbortController()
onUnmounted(() => controller.abort())

type ImmediatePrefKey = 'localizedTitles' | 'hideRead' | 'splashMode' | 'splashStyle' | 'dailyArtCoversOnly' | 'loginWallEnabled'
type ImmediatePrefValue = boolean | SplashMode | SplashStyle
const roomPrefError = ref<{ key: ImmediatePrefKey; next: ImmediatePrefValue; msg: string } | null>(null)

async function updateRoomPref(key: ImmediatePrefKey, next: ImmediatePrefValue) {
  roomPrefError.value = null
  const ok = await saveRoomPreferences({ [key]: next })
  if (!ok && roomPreferences.saveError.value) {
    roomPrefError.value = { key, next, msg: describeApiError(roomPreferences.saveError.value) }
  }
}

function toggleRoomPref(key: 'localizedTitles' | 'hideRead' | 'dailyArtCoversOnly' | 'loginWallEnabled', next: boolean) {
  return updateRoomPref(key, next)
}

function changeSplashMode(event: Event) {
  const value = (event.target as HTMLSelectElement).value as SplashMode
  void updateRoomPref('splashMode', value)
}

function changeSplashStyle(event: Event) {
  void updateRoomPref('splashStyle', (event.target as HTMLSelectElement).value as SplashStyle)
}

const seriesCounts = ref<Record<string, number>>({})
const busy = ref(false)
const status = ref('')
const error = ref('')

// 个人覆盖值：undefined 表示未设（跟随全站默认）
const userStretch = ref<boolean | undefined>()
const userBlur = ref<boolean | undefined>()
const draftHomeFollowing = ref(true)
const draftHomeFinished = ref(true)
const draftOrder = ref<string[]>([])
const draftUnpinned = ref<Set<string>>(new Set())
const draftLanding = ref<Record<string, Landing>>({})
const dragIndex = ref<number | null>(null)

// 屏蔽标签（个人偏好）
const savedBlockedTags = ref<BlockedTag[]>([])
const draftBlockedTags = ref<BlockedTag[]>([])
const savedBlockedEnabled = ref(true)
const draftBlockedEnabled = ref(true)
const blockedTagInput = ref('')

const globalStretch = computed(() => settingFlag(clientSettingsState.globalSettings.value, CLIENT_SETTING.posterStretch) ?? false)
const globalBlur = computed(() => settingFlag(clientSettingsState.globalSettings.value, CLIENT_SETTING.posterBlurUnread) ?? false)
const effectiveStretch = computed(() => userStretch.value ?? globalStretch.value)
const effectiveBlur = computed(() => userBlur.value ?? globalBlur.value)

const libraryMap = computed(() => new Map(clientSettingsState.libraries.value.map(lib => [lib.id, lib])))
const orderedDraftLibraries = computed(() =>
  draftOrder.value.map(id => libraryMap.value.get(id)).filter((lib): lib is NonNullable<typeof lib> => Boolean(lib)),
)

function syncFromState() {
  const user = clientSettingsState.userSettings.value
  userStretch.value = settingFlag(user, CLIENT_SETTING.posterStretch)
  userBlur.value = settingFlag(user, CLIENT_SETTING.posterBlurUnread)
  draftHomeFollowing.value = settingFlag(user, CLIENT_SETTING.homeShowFollowing) ?? true
  draftHomeFinished.value = settingFlag(user, CLIENT_SETTING.homeShowFinished) ?? true
  draftOrder.value = orderedUserLibraries.value.map(lib => lib.id)
  const prefs = libraryPrefs.value
  draftUnpinned.value = new Set(draftOrder.value.filter(id => Boolean(prefs[id]?.unpinned)))
  const landings = landingPrefs.value
  draftLanding.value = Object.fromEntries(draftOrder.value.map(id => [id, landings[id] ?? 'wall']))
  draftBlockedTags.value = savedBlockedTags.value.map(item => ({ ...item }))
  draftBlockedEnabled.value = savedBlockedEnabled.value
}

watch(
  [clientSettingsState.userSettings, clientSettingsState.libraries],
  () => { syncFromState() },
  { immediate: true },
)

onMounted(async () => {
  if (!clientSettingsState.ready.value) await reloadClientSettings()
  const libs = clientSettingsState.libraries.value
  const [prefsRes] = await Promise.allSettled([
    readPreferences(controller.signal),
    ...libs.map(async lib => {
      const res = await listSeries(new URLSearchParams({ library_id: lib.id, size: '1', deleted: 'false' }), controller.signal)
      if (!controller.signal.aborted) seriesCounts.value = { ...seriesCounts.value, [lib.id]: res.totalElements }
    }),
  ])
  if (prefsRes.status === 'fulfilled' && !controller.signal.aborted) {
    savedBlockedTags.value = parseBlockedTagsPref(prefsRes.value[DOUJIN_PREF_KEYS.blockedTags])
    savedBlockedEnabled.value = prefsRes.value[DOUJIN_PREF_KEYS.blockedTagsEnabled] !== false
    draftBlockedTags.value = savedBlockedTags.value.map(item => ({ ...item }))
    draftBlockedEnabled.value = savedBlockedEnabled.value
  }
})

const changeCount = computed(() => {
  let count = 0
  const savedStretch = settingFlag(clientSettingsState.userSettings.value, CLIENT_SETTING.posterStretch)
  const savedBlur = settingFlag(clientSettingsState.userSettings.value, CLIENT_SETTING.posterBlurUnread)
  const savedHomeFollowing = settingFlag(clientSettingsState.userSettings.value, CLIENT_SETTING.homeShowFollowing) ?? true
  const savedHomeFinished = settingFlag(clientSettingsState.userSettings.value, CLIENT_SETTING.homeShowFinished) ?? true
  if (userStretch.value !== savedStretch) count++
  if (userBlur.value !== savedBlur) count++
  if (draftHomeFollowing.value !== savedHomeFollowing) count++
  if (draftHomeFinished.value !== savedHomeFinished) count++

  const savedOrder = orderedUserLibraries.value.map(lib => lib.id)
  if (JSON.stringify(draftOrder.value) !== JSON.stringify(savedOrder)) count++

  const savedPrefs = libraryPrefs.value
  for (const id of draftOrder.value) {
    if (Boolean(draftUnpinned.value.has(id)) !== Boolean(savedPrefs[id]?.unpinned)) count++
    if ((draftLanding.value[id] ?? 'wall') !== (landingPrefs.value[id] ?? 'wall')) count++
  }
  if (draftBlockedEnabled.value !== savedBlockedEnabled.value) count++
  if (JSON.stringify(draftBlockedTags.value) !== JSON.stringify(savedBlockedTags.value)) count++
  return count
})

function addBlockedTag() {
  const parsed = normalizeBlockedTagInput(blockedTagInput.value)
  if (!parsed) return
  if (!draftBlockedTags.value.some(item => item.namespace === parsed.namespace && item.value === parsed.value)) {
    draftBlockedTags.value = [...draftBlockedTags.value, parsed]
  }
  blockedTagInput.value = ''
  status.value = ''
}

function removeBlockedTag(tag: BlockedTag) {
  draftBlockedTags.value = draftBlockedTags.value.filter(
    item => !(item.namespace === tag.namespace && item.value === tag.value),
  )
  status.value = ''
}

function toggleBlockedEnabled() {
  draftBlockedEnabled.value = !draftBlockedEnabled.value
  status.value = ''
}

function toggleStretch() {
  userStretch.value = !effectiveStretch.value
  status.value = ''
}

function toggleBlur() {
  userBlur.value = !effectiveBlur.value
  status.value = ''
}

function togglePin(id: string) {
  const next = new Set(draftUnpinned.value)
  if (next.has(id)) next.delete(id)
  else next.add(id)
  draftUnpinned.value = next
  status.value = ''
}

function moveLibrary(from: number, to: number) {
  draftOrder.value = moveItem(draftOrder.value, from, to)
  status.value = ''
}

function onDrop(targetIndex: number) {
  if (dragIndex.value === null || dragIndex.value === targetIndex) {
    dragIndex.value = null
    return
  }
  moveLibrary(dragIndex.value, targetIndex)
  dragIndex.value = null
}

function resetAll() {
  syncFromState()
  status.value = ''
  error.value = ''
}

async function save() {
  if (busy.value) return
  busy.value = true
  status.value = ''
  error.value = ''
  try {
    const patch: Record<string, string> = {}
    const toDelete: string[] = []
    if (userStretch.value === undefined) toDelete.push(CLIENT_SETTING.posterStretch)
    else patch[CLIENT_SETTING.posterStretch] = String(userStretch.value)

    if (userBlur.value === undefined) toDelete.push(CLIENT_SETTING.posterBlurUnread)
    else patch[CLIENT_SETTING.posterBlurUnread] = String(userBlur.value)

    if (draftHomeFollowing.value) toDelete.push(CLIENT_SETTING.homeShowFollowing)
    else patch[CLIENT_SETTING.homeShowFollowing] = 'false'

    if (draftHomeFinished.value) toDelete.push(CLIENT_SETTING.homeShowFinished)
    else patch[CLIENT_SETTING.homeShowFinished] = 'false'

    patch[CLIENT_SETTING.libraries] = JSON.stringify(encodeLibraryPrefs(draftOrder.value, draftUnpinned.value))
    const landingPayload = Object.fromEntries(
      draftOrder.value
        .filter(id => draftLanding.value[id] === 'books')
        .map(id => [id, 'books']),
    )
    if (Object.keys(landingPayload).length) {
      patch[CLIENT_SETTING.libraryLanding] = JSON.stringify(landingPayload)
    } else {
      toDelete.push(CLIENT_SETTING.libraryLanding)
    }

    if (Object.keys(patch).length) await saveUserClientSettings(patch)
    if (toDelete.length) await deleteUserClientSettings(toDelete)
    if (
      draftBlockedEnabled.value !== savedBlockedEnabled.value
      || JSON.stringify(draftBlockedTags.value) !== JSON.stringify(savedBlockedTags.value)
    ) {
      await updatePreferences({
        [DOUJIN_PREF_KEYS.blockedTags]: draftBlockedTags.value,
        [DOUJIN_PREF_KEYS.blockedTagsEnabled]: draftBlockedEnabled.value,
      })
      savedBlockedTags.value = draftBlockedTags.value.map(item => ({ ...item }))
      savedBlockedEnabled.value = draftBlockedEnabled.value
    }
    await reloadClientSettings()
    status.value = t('saved')
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <section class="pane">
    <h2>{{ t('meDisplay') }}</h2>
    <p class="lede">{{ t('meDisplayLead') }}</p>

    <div class="block">
      <div class="block-head"><h3>{{ t('meDisplayGroupCovers') }}</h3></div>
      <div class="g5-row">
        <div>
          <b>{{ t('displayStretchTitle') }}</b>
          <p>{{ t('displayStretchHelp') }}</p>
          <p class="meta">
            <template v-if="userStretch === undefined">
              {{ t('displayFollowGlobal', { value: globalStretch ? '开' : '关' }) }}
            </template>
            <template v-else>
              {{ t('displayPersonalSet') }}
              <button type="button" class="g5-inline-reset" @click="userStretch = undefined">{{ t('displayResetGlobal') }}</button>
            </template>
          </p>
          <div class="g5-demo">
            <figure>
              <div class="g5-demo-box"><span class="g5-demo-cov" style="--h: 200" /></div>
              <figcaption>{{ t('displayDemoFit') }}</figcaption>
            </figure>
            <figure>
              <div class="g5-demo-box fill"><span class="g5-demo-cov" style="--h: 200" /></div>
              <figcaption>{{ t('displayDemoFill') }}</figcaption>
            </figure>
          </div>
        </div>
        <div class="g5-ctl">
          <button
            type="button"
            role="switch"
            class="g5-sw"
            :class="{ on: effectiveStretch }"
            :aria-checked="effectiveStretch"
            :aria-label="t('displayStretchTitle')"
            :disabled="busy"
            @click="toggleStretch"
          />
        </div>
      </div>

      <div class="g5-row">
        <div>
          <b>{{ t('displayBlurTitle') }}</b>
          <p>{{ t('displayBlurHelp') }}</p>
          <p class="meta">
            <template v-if="userBlur === undefined">
              {{ t('displayFollowGlobal', { value: globalBlur ? '开' : '关' }) }}
            </template>
            <template v-else>
              {{ t('displayPersonalSet') }}
              <button type="button" class="g5-inline-reset" @click="userBlur = undefined">{{ t('displayResetGlobal') }}</button>
            </template>
          </p>
          <div class="g5-demo">
            <figure>
              <div class="g5-demo-box"><span class="g5-demo-cov blur" style="--h: 20" /></div>
              <figcaption>{{ t('displayDemoUnread') }}</figcaption>
            </figure>
            <figure>
              <div class="g5-demo-box"><span class="g5-demo-cov" style="--h: 20" /></div>
              <figcaption>{{ t('displayDemoRead') }}</figcaption>
            </figure>
          </div>
        </div>
        <div class="g5-ctl">
          <button
            type="button"
            role="switch"
            class="g5-sw"
            :class="{ on: effectiveBlur }"
            :aria-checked="effectiveBlur"
            :aria-label="t('displayBlurTitle')"
            :disabled="busy"
            @click="toggleBlur"
          />
        </div>
      </div>

      <div class="g5-row" data-testid="localized-titles-row">
        <div>
          <b>{{ t('meLocalizedTitles') }}</b>
          <p v-if="roomPreferences.loadError.value" class="me-error" role="alert">
            {{ describeApiError(roomPreferences.loadError.value) }}
            <button type="button" class="g5-inline-reset" @click="reloadRoomPreferences">{{ t('readerRetry') }}</button>
          </p>
          <p v-else-if="roomPrefError?.key === 'localizedTitles'" class="me-error" role="alert">
            {{ roomPrefError.msg }}
            <button type="button" class="g5-inline-reset" @click="updateRoomPref('localizedTitles', roomPrefError.next)">{{ t('readerRetry') }}</button>
          </p>
        </div>
        <div class="g5-ctl">
          <button
            type="button"
            role="switch"
            class="g5-sw"
            :class="{ on: roomPreferences.localizedTitles.value }"
            :aria-checked="roomPreferences.localizedTitles.value"
            :aria-label="t('meLocalizedTitles')"
            :disabled="!roomPreferences.ready.value || roomPreferences.saving.value"
            @click="toggleRoomPref('localizedTitles', !roomPreferences.localizedTitles.value)"
          />
        </div>
      </div>
    </div>

    <div class="block">
      <div class="block-head"><h3>{{ t('meDisplayGroupLibrary') }}</h3></div>
      <div class="g5-row" data-testid="hide-read-row">
        <div>
          <b>{{ t('meHideRead') }}</b>
          <p>{{ t('meHideReadHint') }}</p>
          <p v-if="roomPreferences.loadError.value" class="me-error" role="alert">
            {{ describeApiError(roomPreferences.loadError.value) }}
            <button type="button" class="g5-inline-reset" @click="reloadRoomPreferences">{{ t('readerRetry') }}</button>
          </p>
          <p v-else-if="roomPrefError?.key === 'hideRead'" class="me-error" role="alert">
            {{ roomPrefError.msg }}
            <button type="button" class="g5-inline-reset" @click="updateRoomPref('hideRead', roomPrefError.next)">{{ t('readerRetry') }}</button>
          </p>
        </div>
        <div class="g5-ctl">
          <button
            type="button"
            role="switch"
            class="g5-sw"
            :class="{ on: roomPreferences.hideRead.value }"
            :aria-checked="roomPreferences.hideRead.value"
            :aria-label="t('meHideRead')"
            :disabled="!roomPreferences.ready.value || roomPreferences.saving.value"
            @click="toggleRoomPref('hideRead', !roomPreferences.hideRead.value)"
          />
        </div>
      </div>

      <div class="g5-row">
        <div>
          <b>{{ t('displayHomeFollowingTitle') }}</b>
          <p>{{ t('displayHomeFollowingHelp') }}</p>
        </div>
        <div class="g5-ctl">
          <button
            type="button"
            role="switch"
            class="g5-sw"
            :class="{ on: draftHomeFollowing }"
            :aria-checked="draftHomeFollowing"
            :aria-label="t('displayHomeFollowingTitle')"
            :disabled="busy"
            @click="draftHomeFollowing = !draftHomeFollowing; status = ''"
          />
        </div>
      </div>

      <div class="g5-row">
        <div>
          <b>{{ t('displayHomeFinishedTitle') }}</b>
          <p>{{ t('displayHomeFinishedHelp') }}</p>
        </div>
        <div class="g5-ctl">
          <button
            type="button"
            role="switch"
            class="g5-sw"
            :class="{ on: draftHomeFinished }"
            :aria-checked="draftHomeFinished"
            :aria-label="t('displayHomeFinishedTitle')"
            :disabled="busy"
            @click="draftHomeFinished = !draftHomeFinished; status = ''"
          />
        </div>
      </div>

      <div class="g5-row" data-testid="blocked-tags-row">
        <div>
          <b>屏蔽标签</b>
          <p>带这些标签的本在书墙、搜索、今日刊里都不出现（本子书库生效；书库页可以临时关掉）。用 E 站标签的中文名或原名都行。</p>
          <div class="dj-blocked-chips">
            <button
              v-for="tag in draftBlockedTags"
              :key="tag.namespace + ':' + tag.value"
              type="button"
              class="dj-chip on"
              :disabled="busy"
              @click="removeBlockedTag(tag)"
            >
              <span class="ns">{{ formatNamespaceLabel(tag.namespace) }}</span>{{ tag.value }} ×
            </button>
            <span v-if="!draftBlockedTags.length" class="meta">暂未添加屏蔽标签</span>
          </div>
          <form class="dj-blocked-add" @submit.prevent="addBlockedTag">
            <input
              v-model="blockedTagInput"
              placeholder="例如 other:ai generated 或 女性:泳装"
              aria-label="添加屏蔽标签"
              :disabled="busy"
            >
            <button type="submit" class="btn sm ghost" :disabled="busy || !blockedTagInput.trim()">＋ 添加</button>
          </form>
        </div>
        <div class="g5-ctl">
          <button
            type="button"
            role="switch"
            class="g5-sw"
            :class="{ on: draftBlockedEnabled }"
            :aria-checked="draftBlockedEnabled"
            aria-label="启用屏蔽标签"
            :disabled="busy"
            @click="toggleBlockedEnabled"
          />
        </div>
      </div>
    </div>

    <div class="block">
      <div class="block-head"><h3>{{ t('meDisplayGroupSplash') }}</h3></div>
      <div class="g5-row" data-testid="splash-mode-row">
        <div>
          <b>{{ t('displaySplashModeTitle') }}</b>
          <p>{{ t('displaySplashModeHelp') }}</p>
          <p v-if="roomPreferences.loadError.value" class="me-error" role="alert">
            {{ describeApiError(roomPreferences.loadError.value) }}
            <button type="button" class="g5-inline-reset" @click="reloadRoomPreferences">{{ t('readerRetry') }}</button>
          </p>
          <p v-else-if="roomPrefError?.key === 'splashMode'" class="me-error" role="alert">
            {{ roomPrefError.msg }}
            <button type="button" class="g5-inline-reset" @click="updateRoomPref('splashMode', roomPrefError.next)">{{ t('readerRetry') }}</button>
          </p>
        </div>
        <div class="g5-ctl">
          <select
            class="g5-sel"
            :value="roomPreferences.splashMode.value"
            :aria-label="t('displaySplashModeTitle')"
            :disabled="!roomPreferences.ready.value || roomPreferences.saving.value"
            @change="changeSplashMode"
          >
            <option value="off">{{ t('displaySplashModeOff') }}</option>
            <option value="first">{{ t('displaySplashModeFirst') }}</option>
            <option value="home">{{ t('displaySplashModeHome') }}</option>
          </select>
        </div>
      </div>

      <div class="g5-row" data-testid="splash-style-row">
        <div>
          <b>{{ t('displaySplashStyleTitle') }}</b>
          <p>{{ t('displaySplashStyleHelp') }}</p>
          <p v-if="roomPrefError?.key === 'splashStyle'" class="me-error" role="alert">
            {{ roomPrefError.msg }}
            <button type="button" class="g5-inline-reset" @click="updateRoomPref('splashStyle', roomPrefError.next)">{{ t('readerRetry') }}</button>
          </p>
        </div>
        <div class="g5-ctl">
          <button type="button" class="g5-inline-reset" @click="previewSplash(roomPreferences.splashStyle.value)">{{ t('displaySplashPreview') }}</button>
          <select
            class="g5-sel"
            :value="roomPreferences.splashStyle.value"
            :aria-label="t('displaySplashStyleTitle')"
            :disabled="!roomPreferences.ready.value || roomPreferences.saving.value"
            @change="changeSplashStyle"
          >
            <option value="poster">{{ t('displaySplashStylePoster') }}</option>
            <option value="station">{{ t('displaySplashStyleStation') }}</option>
            <option value="daily">{{ t('displaySplashStyleDaily') }}</option>
          </select>
        </div>
      </div>

      <div class="g5-row" data-testid="daily-art-covers-row">
        <div>
          <b>{{ t('displayCoversOnlyTitle') }}</b>
          <p>{{ t('displayCoversOnlyHelp') }}</p>
          <p v-if="roomPrefError?.key === 'dailyArtCoversOnly'" class="me-error" role="alert">
            {{ roomPrefError.msg }}
            <button type="button" class="g5-inline-reset" @click="updateRoomPref('dailyArtCoversOnly', roomPrefError.next)">{{ t('readerRetry') }}</button>
          </p>
        </div>
        <div class="g5-ctl">
          <button
            type="button"
            role="switch"
            class="g5-sw"
            :class="{ on: roomPreferences.dailyArtCoversOnly.value }"
            :aria-checked="roomPreferences.dailyArtCoversOnly.value"
            :aria-label="t('displayCoversOnlyTitle')"
            :disabled="!roomPreferences.ready.value || roomPreferences.saving.value"
            @click="toggleRoomPref('dailyArtCoversOnly', !roomPreferences.dailyArtCoversOnly.value)"
          />
        </div>
      </div>

      <div class="g5-row" data-testid="login-wall-row">
        <div>
          <b>{{ t('displayLoginWallTitle') }}</b>
          <p>{{ t('displayLoginWallHelp') }}</p>
          <p v-if="roomPrefError?.key === 'loginWallEnabled'" class="me-error" role="alert">
            {{ roomPrefError.msg }}
            <button type="button" class="g5-inline-reset" @click="updateRoomPref('loginWallEnabled', roomPrefError.next)">{{ t('readerRetry') }}</button>
          </p>
        </div>
        <div class="g5-ctl">
          <button
            type="button"
            role="switch"
            class="g5-sw"
            :class="{ on: roomPreferences.loginWallEnabled.value }"
            :aria-checked="roomPreferences.loginWallEnabled.value"
            :aria-label="t('displayLoginWallTitle')"
            :disabled="!roomPreferences.ready.value || roomPreferences.saving.value"
            @click="toggleRoomPref('loginWallEnabled', !roomPreferences.loginWallEnabled.value)"
          />
        </div>
      </div>
    </div>

    <div class="block">
      <div class="block-head"><h3>{{ t('displayLibrariesHeading') }}</h3></div>
      <p class="lede">{{ t('displayLibrariesHelp') }}</p>
      <div v-if="orderedDraftLibraries.length" class="g5-libs">
        <div
          v-for="(lib, index) in orderedDraftLibraries"
          :key="lib.id"
          class="lib-row"
          :class="{ unpinned: draftUnpinned.has(lib.id) }"
          draggable="true"
          @dragstart="dragIndex = index"
          @dragover.prevent
          @drop="onDrop(index)"
          @dragend="dragIndex = null"
        >
          <span class="g5-drag" aria-hidden="true">⋮⋮</span>
          <div class="g5-lib-info">
            <b>{{ lib.name }}</b>
            <span class="meta">
              {{ seriesCounts[lib.id] !== undefined ? t('seriesCount', { count: seriesCounts[lib.id] }) : '—' }}
            </span>
          </div>
          <div class="g5-lib-actions">
            <button type="button" class="btn sm ghost" :disabled="index === 0 || busy" @click="moveLibrary(index, index - 1)">
              {{ t('displayMoveUp') }}
            </button>
            <button type="button" class="btn sm ghost" :disabled="index === orderedDraftLibraries.length - 1 || busy" @click="moveLibrary(index, index + 1)">
              {{ t('displayMoveDown') }}
            </button>
            <select
              v-model="draftLanding[lib.id]"
              class="g5-sel"
              :aria-label="t('displayLandingPrefix') + lib.name"
              :disabled="busy"
            >
              <option value="wall">{{ t('displayLandingPrefix') }}{{ t('displayLandingWall') }}</option>
              <option value="books">{{ t('displayLandingPrefix') }}{{ t('displayLandingBooks') }}</option>
            </select>
            <button
              type="button"
              class="g5-pin"
              :class="{ on: !draftUnpinned.has(lib.id) }"
              :aria-pressed="!draftUnpinned.has(lib.id)"
              :disabled="busy"
              @click="togglePin(lib.id)"
            >
              {{ draftUnpinned.has(lib.id) ? t('displayPin') : t('displayPinned') }}
            </button>
          </div>
        </div>
      </div>
      <p v-else class="meta" style="margin-top: 10px">{{ t('emptyLibraries') }}</p>
    </div>

    <div class="g5-savebar">
      <span class="meta">{{ changeCount > 0 ? t('displayChangesCount', { count: changeCount }) : t('displayNoChanges') }}</span>
      <button type="button" class="btn ghost" :disabled="busy || changeCount === 0" @click="resetAll">{{ t('displayUndo') }}</button>
      <button type="button" class="btn primary" :disabled="busy" @click="save">{{ t('save') }}</button>
    </div>
    <p v-if="error" class="me-error" role="alert">{{ error }}</p>
    <p v-if="status" class="g5-status" role="status">{{ status }}</p>
  </section>
</template>
