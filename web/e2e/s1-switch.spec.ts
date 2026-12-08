import { test as baseTest, expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http'
import { dirname, join } from 'node:path'
import { repo, test as serverBase } from './server'

const adminEmail = 's1-admin@example.test'
const readerEmail = 's1-reader@example.test'
const password = 'Fixture-only-password-42'

interface MockController {
  url: string
  setState(next: Partial<{
    ratings: Record<string, unknown>
    moversUp: unknown[]
    moversDown: unknown[]
    moversNew: unknown[]
    historyDays: number
    firstDay: string | null
    running: boolean
    forced: boolean
    due: number
    galleries: number
    lastChanged: number
    lastNewHigh: number
    newestFetchAt: number | null
  }>): void
  finishRefresh(changed: number, newHigh: number): void
}

const testWithMock = serverBase.extend<{ mockScraper: MockController }>({
  mockScraper: async ({}, use) => {
    const state = {
      ratings: {} as Record<string, unknown>,
      moversUp: [] as unknown[],
      moversDown: [] as unknown[],
      moversNew: [] as unknown[],
      historyDays: 7,
      firstDay: '2026-11-24' as string | null,
      running: false,
      forced: false,
      due: 0,
      galleries: 120,
      lastChanged: 3,
      lastNewHigh: 1,
      newestFetchAt: Math.floor(Date.now() / 1000) - 1800 as number | null,
      lastAt: Math.floor(Date.now() / 1000) - 1800,
    }

    const sendJson = (res: ServerResponse, status: number, data: unknown) => {
      res.writeHead(status, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify(data))
    }

    const readBody = (req: IncomingMessage) =>
      new Promise<unknown>(resolve => {
        const chunks: Buffer[] = []
        req.on('data', chunk => chunks.push(chunk))
        req.on('end', () => {
          const text = Buffer.concat(chunks).toString('utf8').trim()
          if (!text) return resolve(null)
          try { resolve(JSON.parse(text)) } catch { resolve(text) }
        })
      })

    const server = createServer(async (req, res) => {
      const parsed = new URL(req.url || '/', 'http://127.0.0.1')
      const pathname = parsed.pathname
      const method = req.method || 'GET'
      await readBody(req)

      if (method === 'GET' && pathname === '/api/ratings') {
        return sendJson(res, 200, state.ratings)
      }
      if (method === 'GET' && pathname === '/api/display-titles') {
        return sendJson(res, 200, { version: 'v1', books: {}, series: {} })
      }
      if (method === 'GET' && pathname === '/api/motion') {
        return sendJson(res, 200, {})
      }
      if (method === 'POST' && pathname === '/api/books/register') {
        return sendJson(res, 200, { registered: 0, skipped: 0 })
      }
      if (method === 'GET' && pathname === '/api/ratings/refresh/status') {
        return sendJson(res, 200, {
          running: state.running,
          forced: state.forced,
          galleries: state.galleries,
          due: state.due,
          never_fetched: 0,
          history_days: state.historyDays,
          last_error: null,
          newest_fetch_at: state.newestFetchAt,
          last: state.running
            ? null
            : {
                at: state.lastAt,
                refreshed: state.galleries,
                changed: state.lastChanged,
                new_high: state.lastNewHigh,
              },
        })
      }
      if (method === 'POST' && pathname === '/api/ratings/refresh') {
        state.running = true
        state.forced = true
        state.due = Math.floor(state.galleries / 2)
        return sendJson(res, 200, {
          running: true,
          forced: true,
          galleries: state.galleries,
          due: state.due,
          never_fetched: 0,
          history_days: state.historyDays,
          last_error: null,
          newest_fetch_at: state.newestFetchAt,
          last: null,
        })
      }
      if (method === 'GET' && pathname === '/api/ratings/movers') {
        const dir = parsed.searchParams.get('dir') || 'all'
        const days = Number(parsed.searchParams.get('days') || '7')
        let items: unknown[] = []
        if (dir === 'up') items = state.moversUp
        else if (dir === 'down') items = state.moversDown
        else if (dir === 'new') items = state.moversNew
        else items = [...state.moversNew, ...state.moversUp, ...state.moversDown]
        return sendJson(res, 200, {
          days,
          dir,
          history_days: state.historyDays,
          first_day: state.firstDay,
          items,
        })
      }
      if (method === 'GET' && pathname === '/api/idle-match/status') {
        return sendJson(res, 200, { enabled: false, running: false, pending: 0 })
      }
      if (method === 'GET' && pathname === '/api/unmatched') {
        return sendJson(res, 200, [])
      }
      if (method === 'GET' && pathname === '/api/unmatched/count') {
        return sendJson(res, 200, { count: 0 })
      }
      if (method === 'GET' && /^\/api\/series\/[^/]+\/bangumi$/.test(pathname)) {
        return sendJson(res, 200, { matched: false })
      }
      if (method === 'GET' && /^\/api\/books\/[^/]+\/comments$/.test(pathname)) {
        return sendJson(res, 200, { comments: [] })
      }
      if (method === 'GET' && /^\/api\/books\/[^/]+\/dlsite$/.test(pathname)) {
        return sendJson(res, 200, { matched: false })
      }
      if (method === 'GET' && /^\/api\/books\/[^/]+$/.test(pathname)) {
        return sendJson(res, 200, { matched: false })
      }
      return sendJson(res, 404, { detail: `Mock route not found: ${method} ${pathname}` })
    })

    await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve))
    const addr = server.address()
    if (!addr || typeof addr === 'string') throw new Error('Failed to bind mock scraper')
    const url = `http://127.0.0.1:${addr.port}`

    try {
      await use({
        url,
        setState(next) {
          Object.assign(state, next)
        },
        finishRefresh(changed, newHigh) {
          state.running = false
          state.forced = false
          state.due = 0
          state.lastChanged = changed
          state.lastNewHigh = newHigh
          state.lastAt = Math.floor(Date.now() / 1000)
          state.newestFetchAt = state.lastAt
        },
      })
    } finally {
      await new Promise<void>(resolve => server.close(() => resolve()))
    }
  },
  serverEnv: async ({ mockScraper }, use) => {
    await use({ KOMGA_RS_EXT_BASE_URL: mockScraper.url })
  },
})

async function setupApi(request: APIRequestContext, baseUrl: string) {
  const claim = await request.post(baseUrl + '/api/v1/claim', {
    headers: { 'X-Komga-Email': adminEmail, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(adminEmail + ':' + password).toString('base64') }
  return async function call(path: string, method = 'GET', data?: unknown) {
    const res = await request.fetch(baseUrl + path, { headers, method, data })
    expect(res.ok(), `${method} ${path} -> ${res.status()}`).toBe(true)
    const text = await res.text()
    return text ? JSON.parse(text) : undefined
  }
}

async function login(page: Page, baseUrl: string, email = adminEmail) {
  await page.goto(baseUrl + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(baseUrl + '/')
}

testWithMock('S1 actuator、旧链接跳转、榜单刷新与近期流动、首页流动', async ({
  page,
  browser,
  request,
  server,
  mockScraper,
}, info) => {
  testWithMock.setTimeout(90_000)

  // 1. /actuator/health 与未知 /actuator/* 路径
  const unauthHealth = await request.get(server.url + '/actuator/health')
  expect(unauthHealth.status()).toBe(200)
  expect(unauthHealth.headers()['content-type']).toContain('application/vnd.spring-boot.actuator.v3+json')
  expect(await unauthHealth.json()).toEqual({ status: 'UP' })

  const call = await setupApi(request, server.url)
  const adminHeaders = { Authorization: 'Basic ' + Buffer.from(adminEmail + ':' + password).toString('base64') }
  const adminHealth = await request.get(server.url + '/actuator/health', { headers: adminHeaders })
  expect(adminHealth.status()).toBe(200)
  expect(await adminHealth.json()).toEqual({ status: 'UP' })
  const unknownActuator = await request.get(server.url + '/actuator/metrics', { headers: adminHeaders })
  expect(unknownActuator.status()).toBe(404)

  // 2. 合成书库
  const shelfRoot = join(dirname(server.shelf), 's1-shelf')
  execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), shelfRoot])
  execFileSync('python3', [join(repo, 'web/e2e/generate-epub.py'), shelfRoot])
  const lib = await call('/api/v1/libraries', 'POST', { name: 'S1 书库', root: shelfRoot })
  await expect.poll(async () => (await call('/api/v1/books?size=50&media_status=READY&deleted=false')).content.length, {
    timeout: 20_000,
  }).toBe(6)
  const books = (await call('/api/v1/books?size=50&media_status=READY&deleted=false')).content as {
    id: string
    seriesId: string
    metadata: { title: string }
    media: { mediaProfile: string }
  }[]
  const comic1 = books.find(b => b.metadata.title === '灯塔来信')!
  const comic2 = books.find(b => b.metadata.title === '潮汐手札')!
  const comic3 = books.find(b => b.metadata.title === '远海回声')!
  const epubBook = books.find(b => b.media.mediaProfile === 'EPUB')!

  await call('/api/v2/users', 'POST', {
    email: readerEmail,
    password,
    roles: ['PAGE_STREAMING'],
    sharedLibraries: { all: false, libraryIds: [lib.id] },
  })

  const nowSec = Math.floor(Date.now() / 1000)
  const todayStr = new Date().toISOString().slice(0, 10)
  mockScraper.setState({
    ratings: {
      [comic1.id]: { eh: 4.85, dl: 4.6, dl_count: 520, ba: nowSec - 86400 },
      [comic2.id]: { eh: 4.62, dl: 4.2, dl_count: 300, ba: nowSec - 10 * 86400 },
      [comic3.id]: { eh: 3.45, ba: nowSec - 2 * 86400 },
    },
    moversUp: [
      { book_id: comic2.id, gid: 2002, eh: 4.62, was: 4.30, delta: 0.32, since: '2026-11-24', new: false },
    ],
    moversDown: [
      { book_id: comic3.id, gid: 2003, eh: 3.45, was: 3.70, delta: -0.25, since: '2026-11-24', new: false },
    ],
    moversNew: [
      { book_id: comic1.id, gid: 2001, eh: 4.85, was: 0, delta: 4.85, since: todayStr, new: true },
    ],
  })

  const errors: string[] = []
  page.on('pageerror', e => errors.push(e.message))
  page.on('console', m => {
    if (m.type() === 'error') errors.push(m.text() + ' ' + m.location().url)
  })

  await login(page, server.url, adminEmail)

  // 3. 旧网址重定向（保留查询参数）
  const redirects: Array<[string, RegExp]> = [
    [`/book/${comic1.id}?page=2`, new RegExp(`/books/${comic1.id}\\?page=2$`)],
    [`/book/${comic1.id}/read?page=2`, new RegExp(`/books/${comic1.id}/read\\?page=2$`)],
    [`/book/${epubBook.id}/read-epub?page=2`, new RegExp(`/books/${epubBook.id}/read/epub\\?page=2$`)],
    [`/oneshot/${comic1.seriesId}?focusBook=${comic1.id}`, new RegExp(`/series/${comic1.seriesId}\\?focusBook=${comic1.id}$`)],
    [`/libraries/${lib.id}/series?view=series`, new RegExp(`/libraries/${lib.id}\\?view=series$`)],
    [`/libraries/${lib.id}/overview?view=series`, new RegExp(`/libraries/${lib.id}\\?view=series$`)],
    [`/libraries/${lib.id}/recommended?view=series`, new RegExp(`/libraries/${lib.id}\\?view=series$`)],
    ['/libraries/pinned/recent?from=old', /\/\?from=old$/],
    [`/shelf?library=${lib.id}`, new RegExp(`/hidden\\?library=${lib.id}$`)],
    ['/review?source=ehentai', /\/admin\/match\?source=ehentai$/],
  ]
  for (const [from, expected] of redirects) {
    await page.goto(server.url + from)
    await expect(page).toHaveURL(expected)
  }

  // 4. 首页「流动」榜栏
  await page.goto(server.url + '/')
  const homeRank = page.getByRole('region', { name: '馆藏榜' })
  const flowBtn = homeRank.getByRole('button', { name: '流动', exact: true })
  await expect(flowBtn).toBeVisible()
  await flowBtn.click()
  await expect(homeRank.getByText('潮汐手札')).toBeVisible()
  await expect(homeRank.getByText('▲.32')).toBeVisible()
  await expect(homeRank.getByRole('link', { name: /查看完整榜单/ })).toHaveAttribute('href', /by=flow/)
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true)

  // 5. 榜单页：标签顺序、新鲜度、E 站涨跌与新进榜、手动刷新与轮询、近期流动
  await homeRank.getByRole('link', { name: /查看完整榜单/ }).click()
  await expect(page).toHaveURL(/\/rank\?by=flow/)

  await expect(page.locator('.boards a')).toHaveCount(5)
  const tabTexts = await page.locator('.boards a').allInnerTexts()
  expect(tabTexts.map(s => s.replace(/\s+/g, ' ').trim())).toEqual([
    'E 站评分',
    'DLsite 评分',
    'DLsite 销量',
    '近期流动',
    '我最近读',
  ])

  await page.getByRole('link', { name: 'E 站评分', exact: true }).click()
  await expect(page.getByText('刷新评分')).toBeVisible()
  await expect(page.getByText('新进榜').first()).toBeVisible()
  await expect(page.getByText('▲.32')).toBeVisible()
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true)

  // 触发手动刷新，3s 轮询后完成弹出横幅
  await page.getByRole('button', { name: /刷新评分/ }).click()
  await expect(page.locator('.rk-prog')).toBeVisible()
  await expect(page.getByRole('button', { name: /刷新中/ })).toBeDisabled()
  mockScraper.finishRefresh(12, 2)
  await expect(page.locator('.rk-done-note')).toBeVisible({ timeout: 8_000 })
  await expect(page.locator('.rk-done-note')).toContainText('12 部')
  await page.locator('.rk-done-note').getByRole('link', { name: /看看谁动了/ }).click()
  await expect(page).toHaveURL(/by=flow/)

  // 近期流动：新晋高分、上升/下降、新进榜、时间范围
  await expect(page.getByRole('heading', { name: '新晋高分' })).toBeVisible()
  await expect(page.getByRole('heading', { name: '评分上升' })).toBeVisible()
  await expect(page.getByText('▲.32')).toBeVisible()
  await expect(page.getByText('原 4.30')).toBeVisible()
  await page.getByRole('link', { name: '下降', exact: true }).click()
  await expect(page.getByRole('heading', { name: '评分下降' })).toBeVisible()
  await expect(page.getByText('▼.25')).toBeVisible()
  await expect(page.getByRole('heading', { name: '新进榜' })).toBeVisible()
  await expect(page.getByText('首次进榜').first()).toBeVisible()
  await page.getByRole('link', { name: '今天', exact: true }).click()
  await expect(page).toHaveURL(/range=1/)
  await page.getByRole('link', { name: '30 天', exact: true }).click()
  await expect(page).toHaveURL(/range=30/)
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true)

  // 快照不足状态
  mockScraper.setState({ historyDays: 1, firstDay: '2026-12-01' })
  await page.reload()
  await expect(page.getByText(/评分快照从 12 月 1 日 开始记/)).toBeVisible()
  await expect(page.getByRole('heading', { name: '新进榜' })).toBeVisible()

  // 6. 普通用户看不到「刷新评分」按钮
  const readerCtx = await browser.newContext({
    viewport: page.viewportSize()!,
    colorScheme: info.project.use.colorScheme,
    hasTouch: info.project.use.hasTouch,
  })
  try {
    const rp = await readerCtx.newPage()
    const rErrors: string[] = []
    rp.on('pageerror', e => rErrors.push(e.message))
    rp.on('console', m => {
      if (m.type() === 'error') rErrors.push(m.text())
    })
    await login(rp, server.url, readerEmail)
    await rp.goto(server.url + '/rank')
    await expect(rp.locator('.rk-fresh')).toBeVisible()
    await expect(rp.getByRole('button', { name: /刷新评分/ })).toHaveCount(0)
    expect(rErrors).toEqual([])
  } finally {
    await readerCtx.close()
  }

  expect(errors).toEqual([])
})

baseTest.describe('无采集器时整块收起', () => {
  serverBase('采集器未配置时首页与榜单收起流动态块且无多余 503', async ({ page, request, server }) => {
    const call = await setupApi(request, server.url)
    const shelfRoot = join(dirname(server.shelf), 's1-offline')
    execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), shelfRoot])
    await call('/api/v1/libraries', 'POST', { name: '离线书库', root: shelfRoot })

    const unexpectedErrors: string[] = []
    page.on('pageerror', e => unexpectedErrors.push(e.message))
    page.on('console', m => {
      if (m.type() !== 'error') return
      const url = m.location().url
      if (/\b503\b/.test(m.text()) && /\/api\/ext\/(ratings|display-titles)$/.test(url)) return
      unexpectedErrors.push(`${m.text()} ${url}`)
    })

    await login(page, server.url, adminEmail)
    const homeRank = page.getByRole('region', { name: '馆藏榜' })
    await expect(homeRank.getByRole('button', { name: '流动', exact: true })).toHaveCount(0)

    await page.goto(server.url + '/rank?by=flow')
    await expect(page.locator('.rk-fresh')).toHaveCount(0)
    await expect(page.getByText('此榜暂无外站数据。接入采集器并匹配馆藏后，作品会显示在这里。')).toBeVisible()
    await expect(page.getByRole('heading', { name: '新晋高分' })).toHaveCount(0)
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true)
    expect(unexpectedErrors).toEqual([])
  })
})
