import { computed, readonly, ref, shallowRef } from 'vue'
import { describeApiError } from '../api/client'
import {
  getSiteTheme,
  listThemes,
  type InstalledThemeItem,
} from '../api/themes'
import {
  BUILTIN_THEME_IDS,
  BUILTIN_THEMES,
  isSafeSameOriginUrl,
  registerSiteTheme,
  registerThemes,
  setBackgroundUrls,
  validateThemePack,
  type ThemePack,
} from './appearance'

const installedThemes = shallowRef<InstalledThemeItem[]>([])
const maxInstalledThemes = ref(20)
const userBackgroundUrl = ref<string | null>(null)
const siteBackgroundUrl = ref<string | null>(null)
const themesReady = ref(false)
const themesLoading = ref(false)
const themesError = ref('')

let currentAccount: string | undefined
let loadController: AbortController | undefined
let publicController: AbortController | undefined

export const themesState = {
  themes: readonly(installedThemes),
  maxInstalled: readonly(maxInstalledThemes),
  userBackgroundUrl: readonly(userBackgroundUrl),
  siteBackgroundUrl: readonly(siteBackgroundUrl),
  ready: readonly(themesReady),
  loading: readonly(themesLoading),
  error: readonly(themesError),
}

export const availableThemePacksMap = computed<Map<string, ThemePack>>(() => {
  const map = new Map<string, ThemePack>(
    BUILTIN_THEME_IDS.map(id => [id, BUILTIN_THEMES[id]]),
  )
  for (const item of installedThemes.value) {
    if (item.available) {
      map.set(item.id, item)
    }
  }
  return map
})

// 规范 §8：服务器数据也再校验一次，界面只用按类型重建过的值。
function recheck(item: InstalledThemeItem): InstalledThemeItem {
  if (!item.available) return item
  const res = validateThemePack(item, { allowServerFields: true })
  if (res.ok) return { ...item, ...res.theme }
  return { id: item.id, name: item.name, version: item.version, usedByCount: item.usedByCount, available: false, unavailableReason: res.errors[0] ?? '' }
}

function safeUrl(url: string | null): string | null {
  return url && isSafeSameOriginUrl(url) ? url : null
}

export async function loadInstalledThemes(userId: string | undefined) {
  loadController?.abort()
  publicController?.abort()
  const controller = new AbortController()
  loadController = controller

  if (userId !== currentAccount) {
    currentAccount = userId
    installedThemes.value = []
    userBackgroundUrl.value = null
    siteBackgroundUrl.value = null
    themesReady.value = false
    themesError.value = ''
  }

  if (!userId) {
    themesLoading.value = false
    return
  }

  themesLoading.value = true
  themesError.value = ''
  try {
    const res = await listThemes(controller.signal)
    if (controller.signal.aborted || currentAccount !== userId) return
    installedThemes.value = res.themes.map(recheck)
    maxInstalledThemes.value = res.maxInstalled
    userBackgroundUrl.value = safeUrl(res.userBackgroundUrl)
    siteBackgroundUrl.value = safeUrl(res.siteBackgroundUrl)
    themesReady.value = true
    setBackgroundUrls({
      user: res.userBackgroundUrl,
      site: res.siteBackgroundUrl,
    })
    registerThemes(res.themes)
  } catch (cause) {
    if (!controller.signal.aborted && currentAccount === userId) {
      themesError.value = describeApiError(cause)
    }
  } finally {
    if (currentAccount === userId && !controller.signal.aborted) {
      themesLoading.value = false
    }
  }
}

export function reloadInstalledThemes() {
  return loadInstalledThemes(currentAccount)
}

export async function loadPublicSiteTheme() {
  publicController?.abort()
  const controller = new AbortController()
  publicController = controller
  try {
    const payload = await getSiteTheme(controller.signal)
    if (controller.signal.aborted) return
    registerSiteTheme(payload)
  } catch {
    // 公开页加载全站主题失败时静默保留现有缓存或回退配色
  }
}

export function setLocalBackgroundUrl(scope: 'me' | 'site', url: string | null) {
  if (scope === 'site') {
    siteBackgroundUrl.value = url
    setBackgroundUrls({ site: url })
  } else {
    userBackgroundUrl.value = url
    setBackgroundUrls({ user: url })
  }
}
