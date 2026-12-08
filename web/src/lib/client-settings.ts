import { computed, ref, shallowRef } from 'vue'
import {
  CLIENT_SETTING,
  readGlobalClientSettings,
  readUserClientSettings,
  settingFlag,
  type ClientSettings,
} from '../api/clientSettings'
import { listLibraries, type Library } from '../api/libraries'
import { parseGlobalAppearance, setSiteAppearance } from './appearance'
import type { SeriesGroupMode } from './g5-settings'
import {
  orderLibraries,
  parseLandingPrefs,
  parseLibraryPrefs,
  pinnedLibraries,
} from './library-prefs'

const globalSettings = shallowRef<ClientSettings>()
const userSettings = shallowRef<ClientSettings>()
const libraries = shallowRef<Library[]>([])
const ready = ref(false)
const failed = ref(false)
const flashNotice = ref('')

let currentAccount: string | undefined
let loadController: AbortController | undefined

export function setFlashNotice(message: string) {
  flashNotice.value = message
}

export function clearFlashNotice() {
  flashNotice.value = ''
}

export const clientSettingsState = {
  globalSettings,
  userSettings,
  libraries,
  ready,
  failed,
  flashNotice,
}

export const effectivePosterStretch = computed(() => {
  const user = settingFlag(userSettings.value, CLIENT_SETTING.posterStretch)
  if (user !== undefined) return user
  return settingFlag(globalSettings.value, CLIENT_SETTING.posterStretch) ?? false
})

export const effectivePosterBlurUnread = computed(() => {
  const user = settingFlag(userSettings.value, CLIENT_SETTING.posterBlurUnread)
  if (user !== undefined) return user
  return settingFlag(globalSettings.value, CLIENT_SETTING.posterBlurUnread) ?? false
})

export const effectiveSeriesGroups = computed<SeriesGroupMode>(() => {
  const raw = globalSettings.value?.[CLIENT_SETTING.seriesGroups]?.value?.toLowerCase()
  if (raw === 'pinyin' || raw === 'kana' || raw === 'none') return raw
  return 'none'
})

export const effectiveHomeShowFollowing = computed(() =>
  settingFlag(userSettings.value, CLIENT_SETTING.homeShowFollowing) ?? true,
)

export const effectiveHomeShowFinished = computed(() =>
  settingFlag(userSettings.value, CLIENT_SETTING.homeShowFinished) ?? true,
)

export const effectiveSiteAppearance = computed(() =>
  parseGlobalAppearance(globalSettings.value?.[CLIENT_SETTING.appearance]?.value),
)

export const libraryPrefs = computed(() => parseLibraryPrefs(userSettings.value?.[CLIENT_SETTING.libraries]?.value))
export const landingPrefs = computed(() => parseLandingPrefs(userSettings.value?.[CLIENT_SETTING.libraryLanding]?.value))

export const orderedUserLibraries = computed(() => orderLibraries(libraries.value, libraryPrefs.value))
export const pinnedUserLibraries = computed(() => pinnedLibraries(libraries.value, libraryPrefs.value))

export function applyPosterAttributes() {
  if (typeof document === 'undefined') return
  const root = document.documentElement
  root.toggleAttribute('data-poster-stretch', effectivePosterStretch.value)
  root.toggleAttribute('data-blur-unread', effectivePosterBlurUnread.value)
}

export async function loadClientSettings(userId: string | undefined) {
  loadController?.abort()
  const controller = new AbortController()
  loadController = controller
  failed.value = false
  if (userId !== currentAccount) {
    currentAccount = userId
    userSettings.value = undefined
    libraries.value = []
    ready.value = false
    applyPosterAttributes()
  }
  if (!userId) {
    try {
      const globals = await readGlobalClientSettings(controller.signal)
      if (!controller.signal.aborted) {
        globalSettings.value = globals
        setSiteAppearance(globals[CLIENT_SETTING.appearance]?.value)
      }
    } catch {
      // Unauthenticated public pages ignore transient global setting load errors.
    }
    applyPosterAttributes()
    return
  }
  try {
    const [globals, users, libs] = await Promise.all([
      readGlobalClientSettings(controller.signal),
      readUserClientSettings(controller.signal),
      listLibraries(controller.signal),
    ])
    if (controller.signal.aborted) return
    globalSettings.value = globals
    userSettings.value = users
    libraries.value = libs
    ready.value = true
    setSiteAppearance(globals[CLIENT_SETTING.appearance]?.value)
    applyPosterAttributes()
  } catch {
    if (!controller.signal.aborted) failed.value = true
    // Keep last known attributes on transient abort/network errors.
  }
}

export function reloadClientSettings() {
  return loadClientSettings(currentAccount)
}

export async function reloadGlobalClientSettings() {
  try {
    const globals = await readGlobalClientSettings()
    globalSettings.value = globals
    setSiteAppearance(globals[CLIENT_SETTING.appearance]?.value)
    applyPosterAttributes()
  } catch {
    // Ignore transient reload error.
  }
}
