import { readonly, ref, shallowRef } from 'vue'
import { readPreferences, updatePreferences } from '../api/personal'
import { applyAccountTheme, type ThemePreference } from '../styles/theme'
import {
  beginUserAppearanceLoad,
  clearUserAppearance,
  setUserAppearance,
  type AppearancePatch,
} from './appearance'
import {
  buildSplashMigrationPatch,
  mirrorSplashPrefsToStorage,
  parseSplashMode,
  parseSplashStyle,
  readBrowserLegacySplashPrefs,
  type SplashMode,
  type SplashStyle,
} from './splash-settings'

const theme = ref<ThemePreference>('system')
const localizedTitles = ref(true)
const hideRead = ref(false)
const motion = ref(true)
const splashMode = ref<SplashMode>('home')
const splashStyle = ref<SplashStyle>('poster')
const dailyArtCoversOnly = ref(false)
const loginWallEnabled = ref(true)
const appearance = shallowRef<AppearancePatch>({})
const ready = ref(false)
const saving = ref(false)
const loadError = ref<unknown>()
const saveError = ref<unknown>()
let account: string | undefined
let load: AbortController | undefined

interface RoomPreferences {
  theme: ThemePreference
  localizedTitles: boolean
  hideRead: boolean
  motion: boolean
  splashMode: SplashMode
  splashStyle: SplashStyle
  dailyArtCoversOnly: boolean
  loginWallEnabled: boolean
  appearance: AppearancePatch | null
}

export const roomPreferences = {
  theme: readonly(theme),
  localizedTitles: readonly(localizedTitles),
  hideRead: readonly(hideRead),
  motion: readonly(motion),
  splashMode: readonly(splashMode),
  splashStyle: readonly(splashStyle),
  dailyArtCoversOnly: readonly(dailyArtCoversOnly),
  loginWallEnabled: readonly(loginWallEnabled),
  appearance: readonly(appearance),
  ready: readonly(ready),
  saving: readonly(saving),
  error: readonly(loadError),
  loadError: readonly(loadError),
  saveError: readonly(saveError),
}

function applyNonAppearance(prefs: Record<string, unknown>, mirrorStorage = false) {
  theme.value = prefs.theme === 'paper' || prefs.theme === 'ink' ? prefs.theme : 'system'
  localizedTitles.value = prefs.localizedTitles !== false
  hideRead.value = prefs.hideRead === true
  motion.value = prefs.motion !== false
  splashMode.value = parseSplashMode(prefs.splashMode)
  splashStyle.value = parseSplashStyle(prefs.splashStyle)
  dailyArtCoversOnly.value = prefs.dailyArtCoversOnly === true
  loginWallEnabled.value = prefs.loginWallEnabled !== false
  applyAccountTheme(account ? theme.value : undefined)
  document.documentElement.toggleAttribute('data-no-motion', !motion.value)
  if (account && mirrorStorage) {
    mirrorSplashPrefsToStorage({
      splashMode: splashMode.value,
      dailyArtCoversOnly: dailyArtCoversOnly.value,
      loginWallEnabled: loginWallEnabled.value,
    })
  }
}

function apply(prefs: Record<string, unknown>, mirrorStorage = false) {
  applyNonAppearance(prefs, mirrorStorage)
  if (account) {
    appearance.value = setUserAppearance(account, prefs.appearance)
  } else {
    appearance.value = {}
    clearUserAppearance()
  }
}

export async function loadRoomPreferences(userId: string | undefined) {
  load?.abort()
  const request = new AbortController()
  load = request
  if (userId !== account) {
    account = userId
    saving.value = false
    if (userId) {
      beginUserAppearanceLoad(userId)
      applyNonAppearance({}, false)
    } else {
      apply({}, false)
    }
  }
  ready.value = false
  loadError.value = undefined
  saveError.value = undefined
  if (!userId) return
  try {
    let values = await readPreferences(request.signal)
    if (request.signal.aborted) return
    const legacy = readBrowserLegacySplashPrefs()
    const migration = buildSplashMigrationPatch(values, legacy)
    if (Object.keys(migration).length > 0) {
      try {
        values = await updatePreferences(migration as Record<string, unknown>)
      } catch {
        // 迁移写入失败不阻塞登录会话，仍应用当前内存值
        values = { ...values, ...migration }
      }
      if (request.signal.aborted) return
    }
    apply(values, true)
    ready.value = true
  } catch (cause) {
    if (!request.signal.aborted) loadError.value = cause
  }
}

export function reloadRoomPreferences() {
  return loadRoomPreferences(account)
}

export async function saveRoomPreferences(patch: Partial<RoomPreferences>): Promise<boolean> {
  if (!account || !ready.value || saving.value) return false
  const userId = account
  saving.value = true
  saveError.value = undefined
  try {
    const values = await updatePreferences(patch)
    if (account === userId) apply(values, true)
    return true
  } catch (cause) {
    if (account === userId) saveError.value = cause
    return false
  } finally {
    if (account === userId) saving.value = false
  }
}

export async function saveUserAppearancePreference(patch: AppearancePatch | null) {
  const userId = account
  if (!userId || !ready.value) throw new Error('preferences not loaded')
  // 昼夜主题可能正在保存，等它写完，不能悄悄跳过。
  while (saving.value) await new Promise(resolve => setTimeout(resolve, 50))
  if (account !== userId) throw new Error('account changed')
  saving.value = true
  try {
    const values = await updatePreferences({ appearance: patch })
    if (account === userId) apply(values, true)
  } finally {
    if (account === userId) saving.value = false
  }
}
