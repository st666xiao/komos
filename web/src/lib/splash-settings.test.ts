import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  buildSplashMigrationPatch,
  canStartBriefSplash,
  canStartFullSplash,
  isSplashBlockedPath,
  isSplashHomePath,
  parseSplashMode,
  parseSplashStyle,
  splashStyleOn,
  pickNextArtItem,
  readLegacySplashPrefs,
  SPLASH_TIMING,
} from './splash-settings.ts'

test('开屏画面默认海报，每天换着来时隔天不同', () => {
  assert.equal(parseSplashStyle(undefined), 'poster')
  assert.equal(parseSplashStyle('unknown'), 'poster')
  assert.equal(parseSplashStyle('station'), 'station')
  assert.equal(splashStyleOn('station', new Date(2026, 11, 23)), 'station')
  const days = [29, 30, 31, 32, 33].map(day => splashStyleOn('daily', new Date(2026, 11, day, 23, 59)))
  assert.equal(new Set(days).size, 2)
  days.slice(1).forEach((style, i) => assert.notEqual(style, days[i]))
  assert.equal(splashStyleOn('daily', new Date(2026, 11, 23, 0, 1)), splashStyleOn('daily', new Date(2026, 11, 23, 23, 59)))
})

test('parseSplashMode 默认 home，兼容旧布尔键 komga.splash.enabled', () => {
  assert.equal(parseSplashMode(null, null), 'home')
  assert.equal(parseSplashMode('unknown', null), 'home')
  assert.equal(parseSplashMode('off', null), 'off')
  assert.equal(parseSplashMode('first', null), 'first')
  assert.equal(parseSplashMode('home', null), 'home')
  assert.equal(parseSplashMode(null, 'false'), 'off')
  assert.equal(parseSplashMode('first', 'false'), 'first')
})

test('readLegacySplashPrefs 与 buildSplashMigrationPatch 仅迁移缺失的服务端偏好', () => {
  const storage = new Map<string, string>([
    ['komga.splash.mode', 'first'],
    ['komga.dailyArt.coversOnly', 'true'],
    ['komga.login.wall.enabled', 'false'],
  ])
  const legacy = readLegacySplashPrefs(key => storage.get(key) ?? null)
  assert.deepEqual(legacy, {
    splashMode: 'first',
    dailyArtCoversOnly: true,
    loginWallEnabled: false,
  })

  // 服务端全空 -> 全部写入
  assert.deepEqual(buildSplashMigrationPatch({}, legacy), {
    splashMode: 'first',
    dailyArtCoversOnly: true,
    loginWallEnabled: false,
  })

  // 服务端已有部分键 -> 不覆盖已有键
  assert.deepEqual(
    buildSplashMigrationPatch({ splashMode: 'off', loginWallEnabled: true }, legacy),
    { dailyArtCoversOnly: true },
  )
})

test('isSplashBlockedPath 与 isSplashHomePath 精确匹配开屏边界路由', () => {
  assert.equal(isSplashBlockedPath('/login'), true)
  assert.equal(isSplashBlockedPath('/setup'), true)
  assert.equal(isSplashBlockedPath('/books/123/read'), true)
  assert.equal(isSplashBlockedPath('/books/123/read/epub'), true)
  assert.equal(isSplashBlockedPath('/novel/books/123/read/4'), true)
  assert.equal(isSplashBlockedPath('/'), false)
  assert.equal(isSplashBlockedPath('/libraries/all'), false)

  assert.equal(isSplashHomePath('/'), true)
  assert.equal(isSplashHomePath('/libraries/all'), false)
  assert.equal(isSplashHomePath('/search'), false)
})

test('canStartFullSplash 与 canStartBriefSplash 遵守三档模式、冷却 8 秒、离开 30 分钟与放弃标志', () => {
  assert.equal(SPLASH_TIMING.COOLDOWN_MS, 8000)
  assert.equal(SPLASH_TIMING.AWAY_MS, 30 * 60 * 1000)

  assert.equal(
    canStartFullSplash({
      authenticated: true,
      path: '/',
      mode: 'home',
      seen: false,
      gaveUp: false,
      force: false,
    }),
    true,
  )
  assert.equal(
    canStartFullSplash({
      authenticated: true,
      path: '/',
      mode: 'off',
      seen: false,
      gaveUp: false,
      force: true,
    }),
    false,
  )
  assert.equal(
    canStartFullSplash({
      authenticated: true,
      path: '/',
      mode: 'first',
      seen: true,
      gaveUp: false,
      force: true,
    }),
    true,
  )
  assert.equal(
    canStartFullSplash({
      authenticated: true,
      path: '/books/b1/read',
      mode: 'home',
      seen: false,
      gaveUp: false,
      force: false,
    }),
    false,
  )

  // brief 模式仅在 mode === 'home'、已看过、回首页且超过 8 秒冷却触发
  assert.equal(
    canStartBriefSplash({
      authenticated: true,
      visible: false,
      mode: 'home',
      seen: true,
      path: '/',
      now: 20_000,
      lastEndAt: 10_000,
    }),
    true,
  )
  assert.equal(
    canStartBriefSplash({
      authenticated: true,
      visible: false,
      mode: 'home',
      seen: true,
      path: '/',
      now: 15_000,
      lastEndAt: 10_000,
    }),
    false,
  )
  assert.equal(
    canStartBriefSplash({
      authenticated: true,
      visible: false,
      mode: 'first',
      seen: true,
      path: '/',
      now: 20_000,
      lastEndAt: 0,
    }),
    false,
  )
})

test('pickNextArtItem 避开最近 3 条稳定键，全部命中最近列表时仍可兜底', () => {
  const pool = [
    { key: 'bundled:art-01.webp', src: 'blob:1', w: 1000, h: 1500, color: '#111' },
    { key: 'bundled:art-02.webp', src: 'blob:2', w: 1000, h: 1500, color: '#222' },
    { key: 'b1:5', src: 'blob:3', w: 1000, h: 1500, color: '#333', book: 'b1', page: 5 },
    { key: 'b2:1', src: 'blob:4', w: 1000, h: 1500, color: '#444', book: 'b2', page: 1 },
  ]
  const picked = pickNextArtItem(pool, ['bundled:art-01.webp', 'bundled:art-02.webp', 'b1:5'], 0.5)
  assert.equal(picked?.key, 'b2:1')

  const fallback = pickNextArtItem(pool.slice(0, 2), ['bundled:art-01.webp', 'bundled:art-02.webp'], 0)
  assert.equal(fallback?.key, 'bundled:art-01.webp')
})
