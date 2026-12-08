import { expect, type APIRequestContext, type Page, type TestInfo } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { deflateSync } from 'node:zlib'
import { startMockNovelSite } from './novel-mock-site'
import { repo, test } from './server'

const adminEmail = 'appearance-admin@example.test'
const readerEmail = 'appearance-reader@example.test'
const password = 'Fixture-only-password-42'

function authHeader(email: string) {
  return {
    Authorization: 'Basic ' + Buffer.from(`${email}:${password}`).toString('base64'),
  }
}

function trackErrors(page: Page) {
  const errors: string[] = []
  page.on('pageerror', err => errors.push(err.message))
  page.on('console', message => {
    if (message.type() !== 'error') return
    const text = message.text()
    const url = message.location().url || page.url()
    if (/\b401\b/.test(text) && /\/api\/v2\/users\/me$/.test(url)) return
    if (/\b503\b/.test(text) && /\/api\/ext\//.test(url)) return
    errors.push(`${text} (${url})`)
  })
  return errors
}

async function signInUi(page: Page, email: string) {
  await page.getByLabel('邮箱', { exact: true }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
}

async function signOutUi(page: Page, hasTouch: boolean | undefined) {
  if (hasTouch) {
    await page.getByRole('navigation', { name: '底部导航' }).getByRole('link', { name: '我的' }).click()
    await expect(page).toHaveURL(/\/me/)
    await page.locator('.me-room .side').getByRole('button', { name: '退出登录', exact: true }).click()
    return
  }
  await page.locator('.acct > button').click()
  const menu = page.locator('#acct-menu')
  await expect(menu).toBeVisible()
  await menu.getByRole('button', { name: '退出登录', exact: true }).click()
}

async function seedUsers(request: APIRequestContext, serverUrl: string) {
  const claim = await request.post(`${serverUrl}/api/v1/claim`, {
    headers: { 'X-Komga-Email': adminEmail, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)

  const created = await request.post(`${serverUrl}/api/v2/users`, {
    headers: authHeader(adminEmail),
    data: {
      email: readerEmail,
      password,
      roles: ['PAGE_STREAMING', 'FILE_DOWNLOAD'],
      sharedLibraries: { all: true, libraryIds: [] },
    },
  })
  expect(created.status()).toBe(201)
}

async function seedAllMedia(request: APIRequestContext, server: { url: string; shelf: string }) {
  await seedUsers(request, server.url)
  const adminHeaders = authHeader(adminEmail)

  const comicRoot = join(dirname(server.shelf), 'appearance-comic')
  execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), comicRoot])
  const comicLib = await request.post(`${server.url}/api/v1/libraries`, {
    headers: adminHeaders,
    data: { name: '外观测试漫画库', root: comicRoot },
  })
  expect(comicLib.ok()).toBe(true)

  const epubRoot = join(dirname(server.shelf), 'appearance-epub')
  await mkdir(epubRoot, { recursive: true })
  execFileSync('python3', [join(repo, 'web/e2e/generate-epub.py'), epubRoot])
  const epubLib = await request.post(`${server.url}/api/v1/libraries`, {
    headers: adminHeaders,
    data: { name: '外观测试EPUB库', root: epubRoot },
  })
  expect(epubLib.ok()).toBe(true)

  await expect.poll(async () => {
    const res = await request.get(`${server.url}/api/v1/books?size=30&media_status=READY`, {
      headers: adminHeaders,
    })
    const { content } = await res.json()
    return content.map((b: { metadata: { title: string }; name: string }) => b.metadata.title || b.name)
  }, { timeout: 20_000 }).toEqual(expect.arrayContaining(['灯塔来信', '灯塔与船票']))

  const booksRes = await request.get(`${server.url}/api/v1/books?size=30&media_status=READY`, {
    headers: adminHeaders,
  })
  const { content } = await booksRes.json()
  const comicBook = content.find((b: { metadata: { title: string } }) => b.metadata.title === '灯塔来信')
  const epubBook = content.find((b: { metadata: { title: string } }) => b.metadata.title === '灯塔与船票')
  expect(comicBook?.id).toBeTruthy()
  expect(epubBook?.id).toBeTruthy()

  // Seed novel book with mock novel site
  const mockSite = await startMockNovelSite()
  try {
    const sources = mockSite.buildPrimarySources().filter(s => s.bookSourceName === '青灯阁')
    // importSourcesViaApi reads novelAdminEmail internally, so post directly with appearance admin auth
    const importRes = await request.post(`${server.url}/api/rr/v1/novel/sources/import/confirm`, {
      headers: adminHeaders,
      data: {
        json: JSON.stringify(sources),
        duplicateStrategy: 'overwrite',
        testAfterImport: false,
      },
    })
    expect(importRes.ok()).toBe(true)
    const shelfRes = await request.post(`${server.url}/api/rr/v1/novel/shelf`, {
      headers: adminHeaders,
      data: {
        sourceUrl: `${mockSite.baseUrl}#a`,
        bookUrl: `${mockSite.baseUrl}/book/1?site=a`,
        name: '蛊真人',
        author: '蛊真人',
      },
    })
    expect(shelfRes.ok()).toBe(true)
    const { book: novelBook } = await shelfRes.json()
    return {
      comicId: comicBook.id as string,
      epubId: epubBook.id as string,
      novelId: novelBook.id as string,
      mockSite,
    }
  } catch (err) {
    await mockSite.close()
    throw err
  }
}

test.describe('外观合并、首屏缓存、登录页与阅读器隔离', () => {
  test.use({
    serverEnv: {
      KOMGA_RS_NOVEL_ENABLED: 'true',
      KOMGA_RS_NOVEL_ALLOW_PRIVATE_NETWORKS: 'true',
      KOMGA_RS_NOVEL_SEARCH_TIMEOUT_SECS: '3',
    },
  })

  test('全站与个人合并、昼夜切换、刷新首屏不闪、换账号不串、登出清掉、登录页跟全站', async ({
    page,
    request,
    server,
  }, info) => {
    test.setTimeout(90_000)
    await seedUsers(request, server.url)
    const errors = trackErrors(page)
    const isDarkInitially = info.project.use.colorScheme === 'dark'

    // 1. 管理员设置全站默认外观：plain + thin + plain背景
    const globalRes = await request.patch(`${server.url}/api/v1/client-settings/global`, {
      headers: authHeader(adminEmail),
      data: {
        'rr.appearance': {
          value: JSON.stringify({
            style: 'plain',
            button: 'thin',
            background: { kind: 'plain' },
          }),
          allowUnauthorized: true,
        },
      },
    })
    expect(globalRes.status()).toBe(204)

    // 2. 未登录访问 /login：跟全站配色，不用背景/按钮/密度，并支持昼夜切换
    await page.goto(`${server.url}/login`)
    await expect(page.getByRole('heading', { name: '登录', exact: true })).toBeVisible()
    await expect.poll(() =>
      page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
    ).toBe(isDarkInitially ? '#17181a' : '#f7f7f5')
    await expect(page.locator('html')).not.toHaveAttribute('data-bg', /.+/)
    await expect(page.locator('html')).not.toHaveAttribute('data-button', /.+/)
    await expect(page.locator('html')).not.toHaveAttribute('data-density', /.+/)

    // 在登录页切换昼夜，颜色立刻切到另一套 plain 配色，仍不用背景
    await page.getByRole('button', { name: '切换昼夜主题' }).click()
    await expect(page.locator('html')).toHaveAttribute('data-theme', isDarkInitially ? 'paper' : 'ink')
    await expect.poll(() =>
      page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
    ).toBe(isDarkInitially ? '#f7f7f5' : '#17181a')
    await expect(page.locator('html')).not.toHaveAttribute('data-bg', /.+/)
    // 切回初始昼夜
    await page.getByRole('button', { name: '切换昼夜主题' }).click()
    await expect(page.locator('html')).toHaveAttribute('data-theme', isDarkInitially ? 'ink' : 'paper')

    // 3. 登录管理员，写入个人外观：slate + round + loose + plain 背景
    await signInUi(page, adminEmail)
    await expect(page.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()

    const setAdminAppearance = await page.request.patch(`${server.url}/api/rr/v1/preferences`, {
      data: {
        appearance: {
          style: 'slate',
          button: 'round',
          density: 'loose',
          background: { kind: 'plain' },
        },
      },
    })
    expect(setAdminAppearance.ok()).toBe(true)

    // 重新进入 / 同步写入 localStorage 缓存
    await page.reload()
    await expect(page.locator('.shell')).toBeVisible()
    await expect.poll(() =>
      page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
    ).toBe(isDarkInitially ? '#12171b' : '#e9eef0')
    await expect(page.locator('html')).toHaveAttribute('data-button', 'round')
    await expect(page.locator('html')).toHaveAttribute('data-density', 'loose')
    await expect(page.locator('html')).toHaveAttribute('data-bg', 'plain')
    expect(
      await page.evaluate(() => getComputedStyle(document.querySelector('.shell')!).backgroundImage),
    ).toBe('none')

    // 4. 刷新首屏不闪验收：拦截 /api/rr/v1/preferences 延迟 300ms 返回，检查首帧（请求返回前）已是 slate 色
    await page.addInitScript(() => {
      const read = () => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()
      const state = { firstRaf: '', readyState: document.readyState }
      ;(window as unknown as Record<string, unknown>).__m9FirstPaint = state
      requestAnimationFrame(() => {
        state.firstRaf = read()
      })
    })
    let releasePrefs!: () => void
    const prefsBarrier = new Promise<void>(resolve => {
      releasePrefs = resolve
    })
    let intercepted = false
    await page.route('**/api/rr/v1/preferences', async route => {
      if (!intercepted && route.request().method() === 'GET') {
        intercepted = true
        await prefsBarrier
      }
      await route.continue()
    })

    const reloadNav = page.goto(`${server.url}/`)
    await expect.poll(() => intercepted, { timeout: 5_000 }).toBe(true)
    const firstFramePaper = await page.evaluate(async () => {
      await new Promise(r => requestAnimationFrame(() => r(undefined)))
      const state = (window as unknown as Record<string, { firstRaf: string }>).__m9FirstPaint
      return state?.firstRaf || getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()
    })
    expect(firstFramePaper).toBe(isDarkInitially ? '#12171b' : '#e9eef0')
    releasePrefs()
    await reloadNav
    await page.unroute('**/api/rr/v1/preferences')

    // 5. 登录后昼夜切换：进「我的 · 外观」切换到相反主题，检查 slate 配色随之改变
    await gotoAppearancePage(page, server.url, info.project.use.hasTouch)
    const nextTheme = isDarkInitially ? 'paper' : 'ink'
    const themeSaved = page.waitForResponse(
      res => res.url().endsWith('/api/rr/v1/preferences') && res.request().method() === 'PATCH',
    )
    await page.getByRole('radio', { name: nextTheme === 'paper' ? '原稿纸' : '墨纸', exact: true }).click()
    expect((await themeSaved).ok()).toBe(true)
    await expect(page.locator('html')).toHaveAttribute('data-theme', nextTheme)
    await expect.poll(() =>
      page.evaluate(() => ({
        paper: getComputedStyle(document.documentElement).getPropertyValue('--paper').trim(),
        hanko: getComputedStyle(document.documentElement).getPropertyValue('--hanko').trim(),
      })),
    ).toEqual({
      paper: nextTheme === 'paper' ? '#e9eef0' : '#12171b',
      hanko: nextTheme === 'paper' ? '#1f6484' : '#5fa8c8',
    })

    // 6. 背景切换回 grid：data-bg 撤掉，.shell 恢复格线 background-image
    const setGrid = await page.request.patch(`${server.url}/api/rr/v1/preferences`, {
      data: { appearance: { style: 'slate', button: 'round', density: 'loose', background: { kind: 'grid' } } },
    })
    expect(setGrid.ok()).toBe(true)
    await page.reload()
    await expect(page.locator('.shell')).toBeVisible()
    await expect(page.locator('html')).not.toHaveAttribute('data-bg', /.+/)
    expect(
      await page.evaluate(() => getComputedStyle(document.querySelector('.shell')!).backgroundImage),
    ).toContain('linear-gradient')

    // 7. 登出清掉个人缓存，回到登录页显示全站 plain 配色（不带管理员的 slate）
    await signOutUi(page, info.project.use.hasTouch)
    await expect(page).toHaveURL(/\/login$/)
    expect(await page.evaluate(() => localStorage.getItem('komga-appearance-user'))).toBeNull()
    await expect.poll(() =>
      page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
    ).toBe(isDarkInitially ? '#17181a' : '#f7f7f5')
    await expect(page.locator('html')).not.toHaveAttribute('data-bg', /.+/)

    // 8. 换普通用户登录：没有个人设置，继承全站 plain + thin + plain背景，不串管理员的 slate
    await signInUi(page, readerEmail)
    await expect(page.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()
    await expect.poll(() =>
      page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
    ).toBe(isDarkInitially ? '#17181a' : '#f7f7f5')
    await expect(page.locator('html')).toHaveAttribute('data-button', 'thin')
    await expect(page.locator('html')).not.toHaveAttribute('data-density', /.+/)
    await expect(page.locator('html')).toHaveAttribute('data-bg', 'plain')

    expect(errors).toEqual([])
  })

  test('三个阅读器不受外观变量和属性影响，退出后立即恢复', async ({
    page,
    request,
    server,
  }) => {
    test.setTimeout(90_000)
    const { comicId, epubId, novelId, mockSite } = await seedAllMedia(request, server)
    try {
      const errors = trackErrors(page)
      const isDark = infoColorSchemeDark(page)
      const expectedGenkouPaper = (await isDark) ? '#161310' : '#f2ecdd'
      const expectedSlatePaper = (await isDark) ? '#12171b' : '#e9eef0'

      await page.goto(`${server.url}/login`)
      await signInUi(page, adminEmail)
      await expect(page.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()

      const setAppearance = await page.request.patch(`${server.url}/api/rr/v1/preferences`, {
        data: {
          appearance: {
            style: 'slate',
            button: 'round',
            density: 'loose',
            background: { kind: 'plain' },
          },
        },
      })
      expect(setAppearance.ok()).toBe(true)
      await page.reload()
      await expect.poll(() =>
        page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
      ).toBe(expectedSlatePaper)

      async function assertReaderIsolated() {
        await expect.poll(() =>
          page.evaluate(() => ({
            inlinePaper: document.documentElement.style.getPropertyValue('--paper'),
            computedPaper: getComputedStyle(document.documentElement).getPropertyValue('--paper').trim(),
            btn: document.documentElement.getAttribute('data-button'),
            density: document.documentElement.getAttribute('data-density'),
            bg: document.documentElement.getAttribute('data-bg'),
          })),
        ).toEqual({
          inlinePaper: '',
          computedPaper: expectedGenkouPaper,
          btn: null,
          density: null,
          bg: null,
        })
      }

      async function assertAppRestored() {
        await expect.poll(() =>
          page.evaluate(() => ({
            computedPaper: getComputedStyle(document.documentElement).getPropertyValue('--paper').trim(),
            btn: document.documentElement.getAttribute('data-button'),
            density: document.documentElement.getAttribute('data-density'),
            bg: document.documentElement.getAttribute('data-bg'),
          })),
        ).toEqual({
          computedPaper: expectedSlatePaper,
          btn: 'round',
          density: 'loose',
          bg: 'plain',
        })
      }

      // 1. 漫画阅读器
      await page.goto(`${server.url}/books/${comicId}/read`)
      await expect(page.locator('.comic-reader')).toBeVisible()
      await assertReaderIsolated()
      await page.goto(`${server.url}/`)
      await assertAppRestored()

      // 2. EPUB 阅读器
      await page.goto(`${server.url}/books/${epubId}/read/epub`)
      await expect(page.locator('.epub-mast')).toBeVisible({ timeout: 15_000 })
      await assertReaderIsolated()
      await page.goto(`${server.url}/`)
      await assertAppRestored()

      // 3. 小说阅读器
      await page.goto(`${server.url}/novel/books/${novelId}/read/0`)
      await expect(page.locator('.novel-reader')).toBeVisible({ timeout: 15_000 })
      await assertReaderIsolated()
      await page.goto(`${server.url}/`)
      await assertAppRestored()

      expect(errors).toEqual([])
    } finally {
      await mockSite.close()
    }
  })
})

async function infoColorSchemeDark(page: Page): Promise<boolean> {
  return page.evaluate(() => window.matchMedia('(prefers-color-scheme: dark)').matches)
}

// ===== 合成测试包与图片工具 =====

const CRC_TABLE = (() => {
  const table = new Uint32Array(256)
  for (let i = 0; i < 256; i++) {
    let c = i
    for (let k = 0; k < 8; k++) {
      c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1)
    }
    table[i] = c >>> 0
  }
  return table
})()

function crc32(buf: Buffer): number {
  let c = 0xffffffff
  for (let i = 0; i < buf.length; i++) {
    c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8)
  }
  return (c ^ 0xffffffff) >>> 0
}

function pngChunk(type: string, data: Buffer): Buffer {
  const typeBuf = Buffer.from(type, 'ascii')
  const len = Buffer.alloc(4)
  len.writeUInt32BE(data.length, 0)
  const crcInput = Buffer.concat([typeBuf, data])
  const crc = Buffer.alloc(4)
  crc.writeUInt32BE(crc32(crcInput), 0)
  return Buffer.concat([len, typeBuf, data, crc])
}

function makePng(width: number, height: number, rgba: [number, number, number, number]): Buffer {
  const sig = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10])
  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(width, 0)
  ihdr.writeUInt32BE(height, 4)
  ihdr[8] = 8 // bit depth
  ihdr[9] = 6 // RGBA
  const rowSize = 1 + width * 4
  const raw = Buffer.alloc(rowSize * height)
  for (let y = 0; y < height; y++) {
    const off = y * rowSize
    raw[off] = 0
    for (let x = 0; x < width; x++) {
      const p = off + 1 + x * 4
      raw[p] = rgba[0]
      raw[p + 1] = rgba[1]
      raw[p + 2] = rgba[2]
      raw[p + 3] = rgba[3]
    }
  }
  const idat = deflateSync(raw)
  return Buffer.concat([
    sig,
    pngChunk('IHDR', ihdr),
    pngChunk('IDAT', idat),
    pngChunk('IEND', Buffer.alloc(0)),
  ])
}

function buildZip(entries: Array<{ name: string; data: Buffer }>): Buffer {
  const locals: Buffer[] = []
  const centrals: Buffer[] = []
  let offset = 0
  for (const entry of entries) {
    const nameBuf = Buffer.from(entry.name, 'utf8')
    const sum = crc32(entry.data)

    const local = Buffer.alloc(30 + nameBuf.length)
    local.writeUInt32LE(0x04034b50, 0)
    local.writeUInt16LE(20, 4)
    local.writeUInt16LE(0x0800, 6) // UTF-8
    local.writeUInt16LE(0, 8) // stored
    local.writeUInt32LE(sum, 14)
    local.writeUInt32LE(entry.data.length, 18)
    local.writeUInt32LE(entry.data.length, 22)
    local.writeUInt16LE(nameBuf.length, 26)
    nameBuf.copy(local, 30)
    locals.push(local, entry.data)

    const central = Buffer.alloc(46 + nameBuf.length)
    central.writeUInt32LE(0x02014b50, 0)
    central.writeUInt16LE(20, 4)
    central.writeUInt16LE(20, 6)
    central.writeUInt16LE(0x0800, 8)
    central.writeUInt16LE(0, 10)
    central.writeUInt32LE(sum, 16)
    central.writeUInt32LE(entry.data.length, 20)
    central.writeUInt32LE(entry.data.length, 24)
    central.writeUInt16LE(nameBuf.length, 28)
    central.writeUInt32LE(offset, 42)
    nameBuf.copy(central, 46)
    centrals.push(central)

    offset += local.length + entry.data.length
  }
  const centralBuf = Buffer.concat(centrals)
  const eocd = Buffer.alloc(22)
  eocd.writeUInt32LE(0x06054b50, 0)
  eocd.writeUInt16LE(entries.length, 8)
  eocd.writeUInt16LE(entries.length, 10)
  eocd.writeUInt32LE(centralBuf.length, 12)
  eocd.writeUInt32LE(offset, 16)
  return Buffer.concat([...locals, centralBuf, eocd])
}

function makeBookshopThemeJson(version = '1.0.0', withBg = true) {
  return {
    spec: 1,
    id: 'old-bookshop',
    name: '旧书店',
    version,
    author: '阿柚',
    light: {
      colors: {
        paper: '#efe4d2',
        raised: '#f9f1e4',
        'raised-2': '#e3d5bd',
        ink: '#33241a',
        text: '#2b1f17',
        dim: '#62523f',
        faint: '#8b7963',
        hanko: '#a8451a',
        'on-hanko': '#ffffff',
        gold: '#82601a',
        ok: '#45703a',
        warn: '#85560c',
        'error-text': '#83270f',
      },
      lineAlpha: 0.16,
      grid: false,
      shadow: 'hard-sm',
      ...(withBg ? { background: 'assets/day.png' } : {}),
    },
    dark: {
      colors: {
        paper: '#1a1411',
        raised: '#251d18',
        'raised-2': '#30261f',
        ink: '#e6d6bd',
        text: '#ecdfca',
        dim: '#ac9b84',
        faint: '#80715f',
        hanko: '#d9763c',
        'on-hanko': '#1d0d04',
        gold: '#cfae68',
        ok: '#86b07a',
        warn: '#dcaa4c',
        'error-text': '#f5cdb8',
      },
      lineAlpha: 0.12,
      grid: false,
      shadow: 'hard-sm',
      ...(withBg ? { background: 'assets/night.png' } : {}),
    },
    headingFont: 'serif',
    posterRadius: 3,
    button: 'thin',
    density: 'tight',
  }
}

function makeBookshopZip(version = '1.0.0'): Buffer {
  const json = makeBookshopThemeJson(version, true)
  return buildZip([
    { name: 'theme.json', data: Buffer.from(JSON.stringify(json), 'utf8') },
    { name: 'assets/day.png', data: makePng(24, 24, [158, 120, 82, 255]) },
    { name: 'assets/night.png', data: makePng(24, 24, [52, 38, 28, 255]) },
  ])
}

const CAPTURE_TARGETS = new Set([
  '1440x900-light',
  '1440x900-dark',
  '1024x768-light',
  '390x844-light',
  '390x844-dark',
  '360x640-dark',
])

async function captureAppearanceShot(page: Page, info: TestInfo, name: string) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  if (process.env.M9_4_CAPTURE !== '1') return
  if (!CAPTURE_TARGETS.has(info.project.name)) return
  const dir = join(repo, 'docs/progress/shots/m9-4')
  await mkdir(dir, { recursive: true })
  await page.evaluate(() => document.fonts.ready.then(() => undefined))
  await page.screenshot({
    path: join(dir, `${info.project.name}-${name}.jpg`),
    type: 'jpeg',
    quality: 75,
    animations: 'disabled',
  })
}

async function gotoAppearancePage(page: Page, serverUrl: string, hasTouch: boolean | undefined) {
  await page.goto(`${serverUrl}/me/appearance`)
  await expect(page.getByRole('heading', { name: '外观', exact: true })).toBeVisible()
  if (hasTouch) {
    await expect(page.locator('.me-room .side .router-link-exact-active')).toBeVisible()
  }
}

async function gotoAdminAppearancePage(page: Page, serverUrl: string) {
  await page.goto(`${serverUrl}/admin/appearance`)
  await expect(page.getByRole('heading', { name: '全站外观', exact: true })).toBeVisible()
}

test.describe('外观页 UI、主题包管理、首屏不闪与全站巡检', () => {
  test('管理员完整流程：导入确认不预加载背景图、expectedVersion、替换/重装/降级、建议值、背景、键盘与失败恢复', async ({
    page,
    request,
    server,
  }, info) => {
    test.setTimeout(120_000)
    await seedUsers(request, server.url)
    const isDark = info.project.use.colorScheme === 'dark'
    let allowStatusError = false
    const errors: string[] = []
    page.on('pageerror', err => errors.push(err.message))
    page.on('console', msg => {
      if (msg.type() !== 'error') return
      const text = msg.text()
      const url = msg.location().url || page.url()
      if (/\b401\b/.test(text) && /\/api\/v2\/users\/me$/.test(url)) return
      if (/\b503\b/.test(text) && /\/api\/ext\//.test(url)) return
      if (allowStatusError) return
      errors.push(`${text} (${url})`)
    })

    await page.goto(`${server.url}/login`)
    await signInUi(page, adminEmail)
    await expect(page.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()
    await gotoAdminAppearancePage(page, server.url)

    // 默认空白全站外观页截图
    await expect(page.getByText('还没有主题包')).toBeVisible()
    await captureAppearanceShot(page, info, 'default')

    // 1. 导入校验错误清单：上传坏 JSON
    await page.getByRole('button', { name: '导入主题包' }).click()
    const importDialog = page.getByRole('dialog', { name: '导入主题包' })
    await expect(importDialog).toBeVisible()

    const badJson = {
      ...makeBookshopThemeJson('1.0.0', false),
      extraUnknown: 1,
    }
    allowStatusError = true
    await importDialog.locator('input[type="file"]').setInputFiles({
      name: 'bad.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify(badJson), 'utf8'),
    })
    await expect(importDialog.getByRole('alert')).toContainText('没有导入')
    await expect(importDialog.getByRole('alert')).toContainText('extraUnknown')
    allowStatusError = false
    await captureAppearanceShot(page, info, 'error')

    // 2. 上传合规 zip（1.0.0）：确认框严禁请求 check 返回的 theme.backgroundUrl，且装包带 expectedVersion=""
    const bgRequestsDuringConfirm: string[] = []
    const onReq = (req: import('@playwright/test').Request) => {
      if (req.url().includes('/api/rr/v1/themes/old-bookshop/background/')) {
        bgRequestsDuringConfirm.push(req.url())
      }
    }
    page.on('request', onReq)

    let installExpectedVersion: string | undefined
    await page.route('**/api/rr/v1/themes', async route => {
      if (route.request().method() === 'POST') {
        const body = route.request().postDataBuffer()?.toString('latin1') ?? ''
        const m = body.match(/name="expectedVersion"\r\n\r\n([^\r]*)\r\n/)
        installExpectedVersion = m ? m[1] : undefined
      }
      await route.continue()
    })

    await importDialog.locator('input[type="file"]').setInputFiles({
      name: 'old-bookshop-1.0.0.zip',
      mimeType: 'application/zip',
      buffer: makeBookshopZip('1.0.0'),
    })
    await expect(importDialog.locator('dl')).toContainText('旧书店')
    await expect(importDialog.locator('dl')).toContainText('1.0.0')
    await expect(importDialog.locator('dl')).toContainText('背景图 2 张')
    expect(bgRequestsDuringConfirm).toEqual([])
    await captureAppearanceShot(page, info, 'import-confirm')

    await importDialog.getByRole('button', { name: '导入', exact: true }).click()
    await expect(importDialog).toBeHidden()
    page.off('request', onReq)
    await page.unroute('**/api/rr/v1/themes')
    expect(installExpectedVersion).toBe('')
    await expect(page.getByRole('status')).toContainText('已导入「旧书店」')

    // 3. 升级替换（1.2.0 -> 传 expectedVersion="1.0.0"）、同版本重装、降级（1.1.0）
    for (const [ver, actionLabel, expectedVer] of [
      ['1.2.0', '替换', '1.0.0'],
      ['1.2.0', '重装', '1.2.0'],
      ['1.1.0', '降级', '1.2.0'],
    ] as const) {
      let capturedExpected: string | undefined
      await page.route('**/api/rr/v1/themes', async route => {
        if (route.request().method() === 'POST') {
          const body = route.request().postDataBuffer()?.toString('latin1') ?? ''
          const m = body.match(/name="expectedVersion"\r\n\r\n([^\r]*)\r\n/)
          capturedExpected = m ? m[1] : undefined
        }
        await route.continue()
      })
      await page.getByRole('button', { name: '导入主题包' }).click()
      await importDialog.locator('input[type="file"]').setInputFiles({
        name: `old-bookshop-${ver}.zip`,
        mimeType: 'application/zip',
        buffer: makeBookshopZip(ver),
      })
      await expect(importDialog.getByRole('button', { name: actionLabel, exact: true })).toBeVisible()
      await importDialog.getByRole('button', { name: actionLabel, exact: true }).click()
      await expect(importDialog).toBeHidden()
      await page.unroute('**/api/rr/v1/themes')
      expect(capturedExpected).toBe(expectedVer)
    }

    // 4. 切到「我的 · 外观」测主题建议值带出与离开时只撤未改项
    await gotoAppearancePage(page, server.url, info.project.use.hasTouch)
    await page.getByRole('radio', { name: /旧书店/ }).click()
    await expect(page.getByRole('radio', { name: /细线/ })).toHaveAttribute('aria-checked', 'true')
    await expect(page.getByRole('radio', { name: /紧凑/ })).toHaveAttribute('aria-checked', 'true')
    await expect(page.getByRole('radio', { name: /主题自带/ })).toHaveAttribute('aria-checked', 'true')
    // 手动修改 button 为圆角，再切回素净，只撤紧凑和主题自带，保留圆角
    await page.getByRole('radio', { name: /圆角/ }).click()
    await page.getByRole('radio', { name: /素净/ }).click()
    await expect(page.getByRole('radio', { name: /圆角/ })).toHaveAttribute('aria-checked', 'true')
    await expect(page.getByRole('radio', { name: /标准/ })).toHaveAttribute('aria-checked', 'true')
    await expect(page.getByRole('radio', { name: /格线/ })).toHaveAttribute('aria-checked', 'true')

    // 5. 没保存就离开：预览撤回
    await page.goto(`${server.url}/`)
    await expect(page.locator('html')).not.toHaveAttribute('data-button', 'round')
    await expect.poll(() =>
      page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
    ).toBe(isDark ? '#161310' : '#f2ecdd')

    // 6. 回到外观页：选旧书店 + 上传我的背景图 + 遮盖 92% + 摆放平铺，测保存失败重试与刷新持久化
    await gotoAppearancePage(page, server.url, info.project.use.hasTouch)
    await page.getByRole('radio', { name: /旧书店/ }).click()
    await page.getByRole('button', { name: /传一张图/ }).click()
    const bgDlg = page.getByRole('dialog', { name: '传一张背景图' })
    await expect(bgDlg).toBeVisible()
    await bgDlg.locator('input[type="file"]').setInputFiles({
      name: 'bg.png',
      mimeType: 'image/png',
      buffer: makePng(64, 64, [42, 74, 102, 255]),
    })
    await expect(bgDlg).toBeHidden()
    await expect(page.locator('html')).toHaveAttribute('data-bg', 'image')

    // 调遮盖为 92% 与平铺
    const slider = page.getByRole('slider', { name: '内容纸的遮盖' })
    await slider.fill('92')
    await page.getByRole('radio', { name: '平铺', exact: true }).click()
    await expect(page.locator('html')).toHaveCSS('--sheet', '92%')
    await expect(page.locator('html')).toHaveCSS('--bg-size', '240px')

    // 保存失败：保留预览，点重试成功
    allowStatusError = true
    let failOnce = true
    await page.route('**/api/rr/v1/preferences', async route => {
      if (failOnce && route.request().method() === 'PATCH') {
        failOnce = false
        await route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ message: '模拟失败' }) })
        return
      }
      await route.continue()
    })
    await page.getByRole('button', { name: '保存', exact: true }).click()
    await expect(page.locator('.sv .txt.bad')).toContainText('没有保存')
    await expect(page.locator('html')).toHaveAttribute('data-bg', 'image')
    allowStatusError = false
    await page.unroute('**/api/rr/v1/preferences')

    await page.getByRole('button', { name: '保存', exact: true }).click()
    await expect(page.getByRole('status')).toContainText('外观已保存')
    await page.evaluate(() => window.scrollTo({ top: 0, behavior: 'instant' }))
    await captureAppearanceShot(page, info, 'pack-bg')

    // 刷新后仍在
    await page.reload()
    await expect(page.locator('html')).toHaveAttribute('data-bg', 'image')
    await expect.poll(() =>
      page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
    ).toBe(isDark ? '#1a1411' : '#efe4d2')
    // 读取完成后选中的就是保存的那套，不能误报「没保存」
    await expect(page.getByRole('radio', { name: /旧书店/ })).toHaveAttribute('aria-checked', 'true')
    await expect(page.locator('.sv')).toHaveCount(0)

    // 7. 背景图加载失败退回格线
    allowStatusError = true
    await page.route('**/api/rr/v1/appearance/background*', route => route.fulfill({ status: 404, body: 'missing' }))
    await page.reload()
    await expect(page.locator('html')).not.toHaveAttribute('data-bg', /.+/)
    await expect(page.getByRole('alert')).toContainText('背景图片加载失败')
    await page.unroute('**/api/rr/v1/appearance/background*')
    allowStatusError = false

    // 8. 键盘方向键切换 & 弹层焦点陷阱（当前选中的是「细线」，按 ArrowRight 切到「圆角」）
    const radioThin = page.getByRole('radio', { name: '细线', exact: true })
    await radioThin.focus()
    await page.keyboard.press('ArrowRight')
    await expect(page.getByRole('radio', { name: '圆角', exact: true })).toHaveAttribute('aria-checked', 'true')
    await expect(page.getByRole('radio', { name: '圆角', exact: true })).toBeFocused()
    await page.getByRole('button', { name: '撤销', exact: true }).click()

    // 9. 恢复全站默认（保留用户上传的图片）
    await page.getByRole('button', { name: '恢复全站默认', exact: true }).click()
    const resetDlg = page.getByRole('dialog', { name: '恢复全站默认' })
    await expect(resetDlg).toBeVisible()
    // 验证 Tab 焦点闭环
    await page.keyboard.press('Tab')
    await page.keyboard.press('Tab')
    await page.keyboard.press('Tab')
    const focusedInside = await resetDlg.evaluate(node => node.contains(document.activeElement))
    expect(focusedInside).toBe(true)
    await resetDlg.getByRole('button', { name: '恢复', exact: true }).click()
    await expect(page.getByRole('status')).toContainText('已恢复全站默认')
    await expect(page.getByRole('radio', { name: /我的图/ })).toBeVisible()

    // 10. 在全站外观页设青灰 + 我的外观用旧书店，测试管理员删包（先失败重试后成功）与被删包提示
    await gotoAdminAppearancePage(page, server.url)
    await page.getByRole('radio', { name: /青灰/ }).click()
    await page.locator('.sv').getByRole('button', { name: '保存', exact: true }).click()
    await expect(page.getByRole('status')).toContainText('全站默认已保存')

    await gotoAppearancePage(page, server.url, info.project.use.hasTouch)
    await page.getByRole('radio', { name: /旧书店/ }).click()
    await page.getByRole('button', { name: '保存', exact: true }).click()
    await expect(page.getByRole('status')).toContainText('外观已保存')

    await gotoAdminAppearancePage(page, server.url)
    await page.getByRole('button', { name: '删除', exact: true }).click()
    const delDlg = page.getByRole('dialog', { name: '删除主题包' })
    await expect(delDlg).toContainText('有 1 个账号在用')
    allowStatusError = true
    let failDel = true
    await page.route('**/api/rr/v1/themes/old-bookshop', async route => {
      if (failDel && route.request().method() === 'DELETE') {
        failDel = false
        await route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ message: '删除失败' }) })
        return
      }
      await route.continue()
    })
    await delDlg.getByRole('button', { name: '删除', exact: true }).click()
    await expect(delDlg.getByRole('alert')).toContainText('没有删除')
    allowStatusError = false
    await page.unroute('**/api/rr/v1/themes/old-bookshop')
    await delDlg.getByRole('button', { name: '删除', exact: true }).click()
    await expect(delDlg).toBeHidden()
    // 被删包退回全站默认（青灰）并提示一次
    await gotoAppearancePage(page, server.url, info.project.use.hasTouch)
    await expect.poll(() =>
      page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
    ).toBe(isDark ? '#12171b' : '#e9eef0')
    await expect(page.getByText(/已被管理员删除，现在按全站默认显示/)).toBeVisible()
    await page.getByRole('button', { name: '知道了', exact: true }).click()
    await expect(page.getByText(/已被管理员删除，现在按全站默认显示/)).toBeHidden()
    await page.reload()
    await expect(page.getByText(/已被管理员删除，现在按全站默认显示/)).toBeHidden()
    // 只改别的项，保存的 style 还留着（重新导入同 id 就恢复）
    await expect(page.locator('.sv')).toHaveCount(0)
    await page.getByRole('radio', { name: '宽松', exact: true }).click()
    await page.getByRole('button', { name: '保存', exact: true }).click()
    await expect(page.getByRole('status')).toContainText('外观已保存')
    const keptPrefs = await (await page.request.get(`${server.url}/api/rr/v1/preferences`)).json()
    expect(JSON.stringify(keptPrefs)).toContain('old-bookshop')

    // 11. 读取失败 loadfail 不可改 + 重试恢复
    allowStatusError = true
    let failLoad = true
    await page.route('**/api/rr/v1/preferences', async route => {
      if (failLoad && route.request().method() === 'GET') {
        failLoad = false
        await route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ message: '读失败' }) })
        return
      }
      await route.continue()
    })
    await page.reload()
    await expect(page.getByText('外观设置读取失败')).toBeVisible()
    await expect(page.locator('.ap')).toHaveAttribute('inert', '')
    allowStatusError = false
    await page.unroute('**/api/rr/v1/preferences')
    await page.getByRole('button', { name: '重试', exact: true }).click()
    await expect(page.locator('.ap')).not.toHaveAttribute('inert', '')

    expect(errors).toEqual([])
  })

  test('普通用户权限：不可导入删除或切全站，可启用主题包与上传移除自己背景图', async ({
    page,
    request,
    server,
  }, info) => {
    test.setTimeout(90_000)
    await seedUsers(request, server.url)
    const errors = trackErrors(page)

    // 先由管理员接口安装主题包
    const installRes = await request.post(`${server.url}/api/rr/v1/themes`, {
      headers: authHeader(adminEmail),
      multipart: {
        file: { name: 'old-bookshop.zip', mimeType: 'application/zip', buffer: makeBookshopZip('1.0.0') },
        expectedVersion: '',
      },
    })
    expect(installRes.status()).toBe(201)

    await page.goto(`${server.url}/login`)
    await signInUi(page, readerEmail)
    await expect(page.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()
    await gotoAppearancePage(page, server.url, info.project.use.hasTouch)

    await expect(page.getByRole('radiogroup', { name: '改谁的外观' })).toHaveCount(0)
    await expect(page.getByRole('button', { name: '导入主题包' })).toHaveCount(0)
    await expect(page.getByRole('button', { name: '删除', exact: true })).toHaveCount(0)
    await expect(page.getByText('想要新风格，请管理员添加')).toBeVisible()

    await page.getByRole('radio', { name: /旧书店/ }).click()
    await page.getByRole('button', { name: '保存', exact: true }).click()
    await expect(page.getByRole('status')).toContainText('外观已保存')
    await expect(page.getByRole('button', { name: '恢复跟随全站' }).first()).toBeVisible()
    await page.getByRole('button', { name: '恢复跟随全站' }).first().click()
    await expect(page.getByRole('status')).toContainText('已恢复跟随全站')

    await page.getByRole('button', { name: /传一张图/ }).click()
    const bgDlg = page.getByRole('dialog', { name: '传一张背景图' })
    await bgDlg.locator('input[type="file"]').setInputFiles({
      name: 'user-bg.png',
      mimeType: 'image/png',
      buffer: makePng(32, 32, [60, 88, 120, 255]),
    })
    await expect(bgDlg).toBeHidden()
    await page.getByRole('button', { name: '保存', exact: true }).click()
    await expect(page.getByRole('status')).toContainText('外观已保存')
    await page.getByRole('button', { name: '移除', exact: true }).click()
    await expect(page.getByRole('status')).toContainText('图已移除')
    await expect(page.locator('html')).not.toHaveAttribute('data-bg', /.+/)

    expect(errors).toEqual([])
  })

  test('个人与全站使用已装主题包首屏不闪，且登录页跟全站主题包', async ({
    page,
    request,
    server,
  }, info) => {
    test.setTimeout(90_000)
    await seedUsers(request, server.url)
    const errors = trackErrors(page)
    const isDark = info.project.use.colorScheme === 'dark'
    const expectedPaper = isDark ? '#1a1411' : '#efe4d2'

    // 安装旧书店主题包
    const installRes = await request.post(`${server.url}/api/rr/v1/themes`, {
      headers: authHeader(adminEmail),
      multipart: {
        file: { name: 'old-bookshop.zip', mimeType: 'application/zip', buffer: makeBookshopZip('1.0.0') },
        expectedVersion: '',
      },
    })
    expect(installRes.status()).toBe(201)

    // 1. 管理员把旧书店设为全站默认
    const globalRes = await request.patch(`${server.url}/api/v1/client-settings/global`, {
      headers: authHeader(adminEmail),
      data: {
        'rr.appearance': {
          value: JSON.stringify({ style: 'old-bookshop' }),
          allowUnauthorized: true,
        },
      },
    })
    expect(globalRes.status()).toBe(204)

    // 2. 普通用户首次登录，缓存写入全站旧书店颜色；延迟 /api/rr/v1/themes 验证首帧不闪
    await page.goto(`${server.url}/login`)
    await signInUi(page, readerEmail)
    await expect(page.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()
    await expect.poll(() =>
      page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
    ).toBe(expectedPaper)

    await page.addInitScript(() => {
      const read = () => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()
      const state = { firstRaf: '' }
      ;(window as unknown as Record<string, unknown>).__m9ThemePaint = state
      requestAnimationFrame(() => {
        state.firstRaf = read()
      })
    })
    let releaseThemes!: () => void
    const themesBarrier = new Promise<void>(resolve => { releaseThemes = resolve })
    let hitThemes = false
    await page.route('**/api/rr/v1/themes', async route => {
      if (!hitThemes && route.request().method() === 'GET') {
        hitThemes = true
        await themesBarrier
      }
      await route.continue()
    })
    const reloadSite = page.goto(`${server.url}/`)
    await expect.poll(() => hitThemes, { timeout: 5_000 }).toBe(true)
    const siteFirstFrame = await page.evaluate(async () => {
      await new Promise(r => requestAnimationFrame(() => r(undefined)))
      return (window as unknown as Record<string, { firstRaf: string }>).__m9ThemePaint.firstRaf
    })
    expect(siteFirstFrame).toBe(expectedPaper)
    releaseThemes()
    await reloadSite
    await page.unroute('**/api/rr/v1/themes')

    // 3. 普通用户把全站改为 genkou 后为个人启用旧书店，延迟 /themes 与 /preferences 同样首帧不闪
    await request.patch(`${server.url}/api/v1/client-settings/global`, {
      headers: authHeader(adminEmail),
      data: { 'rr.appearance': { value: JSON.stringify({ style: 'genkou' }), allowUnauthorized: true } },
    })
    await page.request.patch(`${server.url}/api/rr/v1/preferences`, {
      data: { appearance: { style: 'old-bookshop' } },
    })
    await page.reload()
    await expect.poll(() =>
      page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
    ).toBe(expectedPaper)

    let releaseUserThemes!: () => void
    const userBarrier = new Promise<void>(resolve => { releaseUserThemes = resolve })
    let hitUserThemes = false
    await page.route('**/api/rr/v1/themes', async route => {
      if (!hitUserThemes && route.request().method() === 'GET') {
        hitUserThemes = true
        await userBarrier
      }
      await route.continue()
    })
    const reloadUser = page.goto(`${server.url}/`)
    await expect.poll(() => hitUserThemes, { timeout: 5_000 }).toBe(true)
    const userFirstFrame = await page.evaluate(async () => {
      await new Promise(r => requestAnimationFrame(() => r(undefined)))
      return (window as unknown as Record<string, { firstRaf: string }>).__m9ThemePaint.firstRaf
    })
    expect(userFirstFrame).toBe(expectedPaper)
    releaseUserThemes()
    await reloadUser
    await page.unroute('**/api/rr/v1/themes')

    // 4. 全站再设回旧书店，登出到 /login 跟全站主题包且延迟 /themes/site 首帧不闪
    await request.patch(`${server.url}/api/v1/client-settings/global`, {
      headers: authHeader(adminEmail),
      data: { 'rr.appearance': { value: JSON.stringify({ style: 'old-bookshop' }), allowUnauthorized: true } },
    })
    await signOutUi(page, info.project.use.hasTouch)
    await expect(page).toHaveURL(/\/login$/)
    await expect.poll(() =>
      page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
    ).toBe(expectedPaper)
    await expect(page.locator('html')).not.toHaveAttribute('data-bg', /.+/)

    let releasePublic!: () => void
    const publicBarrier = new Promise<void>(resolve => { releasePublic = resolve })
    let hitPublic = false
    await page.route('**/api/rr/v1/themes/site', async route => {
      if (!hitPublic) {
        hitPublic = true
        await publicBarrier
      }
      await route.continue()
    })
    const reloadLogin = page.goto(`${server.url}/login`)
    await expect.poll(() => hitPublic, { timeout: 5_000 }).toBe(true)
    const loginFirstFrame = await page.evaluate(async () => {
      await new Promise(r => requestAnimationFrame(() => r(undefined)))
      return (window as unknown as Record<string, { firstRaf: string }>).__m9ThemePaint.firstRaf
    })
    expect(loginFirstFrame).toBe(expectedPaper)
    releasePublic()
    await reloadLogin
    await page.unroute('**/api/rr/v1/themes/site')

    expect(errors).toEqual([])
  })

  test('全站三种内置风格 × 昼夜巡检：首页、书墙、系列、搜索、管理无误且颜色切换准确', async ({
    page,
    request,
    server,
  }, info) => {
    test.setTimeout(120_000)
    await seedUsers(request, server.url)
    const adminHeaders = authHeader(adminEmail)
    const comicRoot = join(dirname(server.shelf), 'sweep-comic')
    execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), comicRoot])
    const libRes = await request.post(`${server.url}/api/v1/libraries`, {
      headers: adminHeaders,
      data: { name: '风格巡检库', root: comicRoot },
    })
    expect(libRes.ok()).toBe(true)

    let seriesId = ''
    await expect.poll(async () => {
      const res = await request.get(`${server.url}/api/v1/series?size=10`, { headers: adminHeaders })
      const body = await res.json()
      seriesId = body.content?.[0]?.id ?? ''
      return Boolean(seriesId)
    }, { timeout: 20_000 }).toBe(true)

    const errors = trackErrors(page)
    await page.goto(`${server.url}/login`)
    await signInUi(page, adminEmail)
    await expect(page.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()

    const isDark = info.project.use.colorScheme === 'dark'
    const expectedPapers = {
      genkou: isDark ? '#161310' : '#f2ecdd',
      plain: isDark ? '#17181a' : '#f7f7f5',
      slate: isDark ? '#12171b' : '#e9eef0',
    } as const

    for (const styleId of ['genkou', 'plain', 'slate'] as const) {
      const patch = await page.request.patch(`${server.url}/api/rr/v1/preferences`, {
        data: { appearance: { style: styleId } },
      })
      expect(patch.ok()).toBe(true)

      for (const path of ['/', '/libraries/all', `/series/${seriesId}`, '/search', '/admin']) {
        await page.goto(`${server.url}${path}`)
        await expect.poll(() =>
          page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
        ).toBe(expectedPapers[styleId])
        if (styleId !== 'genkou') {
          await expect.poll(() =>
            page.evaluate(() => getComputedStyle(document.body).backgroundColor),
          ).not.toMatch(/^(rgb\(242, 236, 221\)|rgb\(22, 19, 16\))$/)
        }
        const audit = await page.evaluate(() => {
          const parseRgb = (str: string) => {
            const m = str.match(/rgba?\((\d+),\s*(\d+),\s*(\d+)/)
            return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null
          }
          const lum = (rgb: number[]) => {
            const c = rgb.map(v => {
              const s = v / 255
              return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4
            })
            return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
          }
          const bodyBg = getComputedStyle(document.body).backgroundColor
          const bodyFg = getComputedStyle(document.body).color
          const bgRgb = parseRgb(bodyBg)
          const fgRgb = parseRgb(bodyFg)
          let ratio = 0
          if (bgRgb && fgRgb) {
            const l1 = lum(bgRgb)
            const l2 = lum(fgRgb)
            ratio = (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05)
          }
          return {
            overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth,
            bodyBg,
            ratio,
          }
        })
        expect(audit.overflow, `${styleId} ${path} 不应横向溢出`).toBe(false)
        expect(audit.ratio, `${styleId} ${path} 正文对比度应 >= 4.5`).toBeGreaterThanOrEqual(4.5)
      }
    }

    expect(errors).toEqual([])
  })
})
