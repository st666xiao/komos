import type { ArtItem } from './art-stage.ts'

export type SplashMode = 'off' | 'first' | 'home'
/** poster：书库里的海报；station：会动的今日站；daily：两种一天换一次。 */
export type SplashStyle = 'poster' | 'station' | 'daily'

export const LEGACY_SPLASH_KEYS = {
  splashEnabled: 'komga.splash.enabled',
  splashMode: 'komga.splash.mode',
  coversOnly: 'komga.dailyArt.coversOnly',
  loginWallEnabled: 'komga.login.wall.enabled',
} as const

export const SPLASH_SESSION_KEYS = {
  seen: 'komga.splash.seen',
  legacySeen: 'komga.splash.loginSeen',
  gaveUp: 'komga.splash.gaveUp',
  recent: 'komga.splash.recent',
} as const

export const SPLASH_TIMING = {
  MIN_MS: 1600,
  MAX_MS: 3200,
  // 今日站要留够时间让天色走到现在
  STATION_MIN_MS: 2600,
  STATION_MAX_MS: 3600,
  PREVIEW_MS: 8000,
  FADE_MS: 500,
  LOAD_TIMEOUT_MS: 1200,
  CACHE_RACE_MS: 600,
  BRIEF_HOLD_MS: 1000,
  BRIEF_MIN_MS: 800,
  BRIEF_MAX_MS: 1300,
  BRIEF_FADE_MS: 350,
  BRIEF_REDUCED_FADE_MS: 250,
  BRIEF_LOAD_TIMEOUT_MS: 250,
  COOLDOWN_MS: 8000,
  AWAY_MS: 30 * 60 * 1000,
} as const

const SPLASH_MODES: readonly SplashMode[] = ['off', 'first', 'home']

export function parseSplashMode(rawMode: unknown, rawLegacyEnabled?: unknown): SplashMode {
  if (typeof rawMode === 'string' && (SPLASH_MODES as readonly string[]).includes(rawMode)) {
    return rawMode as SplashMode
  }
  if ((rawMode === null || rawMode === undefined) && rawLegacyEnabled === 'false') {
    return 'off'
  }
  return 'home'
}

export function parseSplashStyle(raw: unknown): SplashStyle {
  return raw === 'station' || raw === 'daily' ? raw : 'poster'
}

/** 这一天该放哪一种；「每天换着来」按本地日期单双日轮换。 */
export function splashStyleOn(style: SplashStyle, date: Date): Exclude<SplashStyle, 'daily'> {
  if (style !== 'daily') return style
  const day = Math.round(Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()) / 86_400_000)
  return day % 2 ? 'station' : 'poster'
}

export interface LegacySplashPrefs {
  splashMode?: SplashMode
  dailyArtCoversOnly?: boolean
  loginWallEnabled?: boolean
}

export function readLegacySplashPrefs(getItem: (key: string) => string | null): LegacySplashPrefs {
  const out: LegacySplashPrefs = {}
  const rawMode = getItem(LEGACY_SPLASH_KEYS.splashMode)
  const rawEnabled = getItem(LEGACY_SPLASH_KEYS.splashEnabled)
  if (rawMode !== null || rawEnabled !== null) {
    out.splashMode = parseSplashMode(rawMode, rawEnabled)
  }
  const rawCovers = getItem(LEGACY_SPLASH_KEYS.coversOnly)
  if (rawCovers === 'true' || rawCovers === 'false') {
    out.dailyArtCoversOnly = rawCovers === 'true'
  }
  const rawWall = getItem(LEGACY_SPLASH_KEYS.loginWallEnabled)
  if (rawWall === 'true' || rawWall === 'false') {
    out.loginWallEnabled = rawWall === 'true'
  }
  return out
}

export function buildSplashMigrationPatch(
  serverPrefs: Record<string, unknown>,
  legacy: LegacySplashPrefs,
): LegacySplashPrefs {
  const patch: LegacySplashPrefs = {}
  if (serverPrefs.splashMode === undefined && legacy.splashMode !== undefined) {
    patch.splashMode = legacy.splashMode
  }
  if (serverPrefs.dailyArtCoversOnly === undefined && legacy.dailyArtCoversOnly !== undefined) {
    patch.dailyArtCoversOnly = legacy.dailyArtCoversOnly
  }
  if (serverPrefs.loginWallEnabled === undefined && legacy.loginWallEnabled !== undefined) {
    patch.loginWallEnabled = legacy.loginWallEnabled
  }
  return patch
}

export function readBrowserLegacySplashPrefs(): LegacySplashPrefs {
  if (typeof localStorage === 'undefined') return {}
  return readLegacySplashPrefs(key => {
    try {
      return localStorage.getItem(key)
    } catch {
      return null
    }
  })
}

export function mirrorSplashPrefsToStorage(prefs: {
  splashMode: SplashMode
  dailyArtCoversOnly: boolean
  loginWallEnabled: boolean
}) {
  if (typeof localStorage === 'undefined') return
  try {
    localStorage.setItem(LEGACY_SPLASH_KEYS.splashMode, prefs.splashMode)
    localStorage.setItem(LEGACY_SPLASH_KEYS.coversOnly, prefs.dailyArtCoversOnly ? 'true' : 'false')
    localStorage.setItem(LEGACY_SPLASH_KEYS.loginWallEnabled, prefs.loginWallEnabled ? 'true' : 'false')
  } catch {
    // 浏览器禁用本地存储时静默忽略
  }
}

export function readStoredSplashMode(): SplashMode {
  if (typeof localStorage === 'undefined') return 'home'
  try {
    return parseSplashMode(
      localStorage.getItem(LEGACY_SPLASH_KEYS.splashMode),
      localStorage.getItem(LEGACY_SPLASH_KEYS.splashEnabled),
    )
  } catch {
    return 'home'
  }
}

export function readStoredLoginWallEnabled(): boolean {
  if (typeof localStorage === 'undefined') return true
  try {
    return localStorage.getItem(LEGACY_SPLASH_KEYS.loginWallEnabled) !== 'false'
  } catch {
    return true
  }
}

export function isSplashBlockedPath(path: string): boolean {
  if (path === '/login' || path === '/setup' || path === '/startup' || path === '/claim' || path === '/error') {
    return true
  }
  if (/^\/books?\/[^/]+\/read(?:\/epub|-epub)?$/.test(path)) return true
  if (/^\/novel\/books\/[^/]+\/read\/[^/]+$/.test(path)) return true
  if (path.includes('legacy-reader')) return true
  return false
}

export function isSplashHomePath(path: string): boolean {
  return path === '/' || path === ''
}

export function canStartFullSplash(state: {
  authenticated: boolean
  path: string
  mode: SplashMode
  seen: boolean
  gaveUp: boolean
  force: boolean
}): boolean {
  return (
    state.authenticated &&
    !isSplashBlockedPath(state.path) &&
    state.mode !== 'off' &&
    !state.gaveUp &&
    (state.force || !state.seen)
  )
}

export function canStartBriefSplash(state: {
  authenticated: boolean
  visible: boolean
  mode: SplashMode
  seen: boolean
  path: string
  now: number
  lastEndAt: number
}): boolean {
  return (
    state.authenticated &&
    !state.visible &&
    state.mode === 'home' &&
    state.seen &&
    !isSplashBlockedPath(state.path) &&
    isSplashHomePath(state.path) &&
    state.now - state.lastEndAt >= SPLASH_TIMING.COOLDOWN_MS
  )
}

export function splashItemKey(item: Pick<ArtItem, 'key' | 'book' | 'page' | 'src'>): string {
  if (item.key) return item.key
  if (item.book) return `${item.book}:${item.page ?? 0}`
  return item.src
}

export function pickNextArtItem<T extends Pick<ArtItem, 'key' | 'book' | 'page' | 'src'>>(
  items: readonly T[],
  recentKeys: readonly string[],
  rand = Math.random(),
): T | undefined {
  if (!items.length) return undefined
  const recent = new Set(recentKeys)
  const fresh = items.filter(item => !recent.has(splashItemKey(item)))
  const pool = fresh.length ? fresh : items
  const clamped = Math.max(0, Math.min(0.999999999, rand))
  return pool[Math.floor(clamped * pool.length)] ?? items[0]
}
