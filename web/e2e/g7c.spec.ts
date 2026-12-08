import { test as baseTest, expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http'
import { dirname, join } from 'node:path'
import { captureG7c, observeG7c } from './g7c-capture'
import { repo, test as serverBase } from './server'

const adminEmail = 'g7c-admin@example.test'
const limitedEmail = 'g7c-reader@example.test'
const password = 'Fixture-only-password-42'

const PNG_1X1 = Buffer.from(
  '89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489' +
  '0000000d49444154789c6360180500000800010b0e7d6e0000000049454e44ae426082',
  'hex',
)

interface RecordedExtRequest {
  method: string
  path: string
  query: string
  body: unknown
}

interface MockScraperController {
  url: string
  requests: RecordedExtRequest[]
  setIds(ids: { bookEh: string; bookDl: string; seriesBgm: string }): void
  setOffline(offline: boolean): void
  setNextWriteError(status: number, detail: string): void
  setBanPaused(banned: boolean): void
}

const test = serverBase.extend<{ mockScraper: MockScraperController }>({
  mockScraper: async ({}, use) => {
    let offline = false
    let nextError: { status: number; detail: string } | null = null
    let ids = { bookEh: '', bookDl: '', seriesBgm: '' }
    let bgmBound: { id: number; title: string; rating: number; method: string; stale: boolean } | null = {
      id: 12345,
      title: '星屑邮局',
      rating: 7.9,
      method: 'auto',
      stale: false,
    }
    let ehBound: { gid: number; token: string; title: string; rating: number; method: string } | null = {
      gid: 1001,
      token: 'abcdef1234',
      title: '海港町物语 · 画廊',
      rating: 4.6,
      method: 'auto',
    }
    let dlBound: { workno: string; title: string; rating: number; method: string } | null = null
    let pausedUntil: number | null = null
    let pauseReason: string | null = null
    let todayDone = 132
    const requests: RecordedExtRequest[] = []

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
          try {
            resolve(JSON.parse(text))
          } catch {
            resolve(text)
          }
        })
      })

    const server = createServer(async (req, res) => {
      const parsedUrl = new URL(req.url || '/', 'http://127.0.0.1')
      const pathname = parsedUrl.pathname
      const method = req.method || 'GET'
      const body = await readBody(req)
      requests.push({ method, path: pathname, query: parsedUrl.search, body })

      if (offline && !['/api/ratings', '/api/display-titles', '/api/motion'].includes(pathname)) {
        return sendJson(res, 503, { detail: 'Scraper offline' })
      }
      if (nextError && ['POST', 'DELETE'].includes(method)) {
        const err = nextError
        nextError = null
        return sendJson(res, err.status, { detail: err.detail })
      }

      if (method === 'GET' && pathname === '/api/ratings') return sendJson(res, 200, {})
      if (method === 'GET' && pathname === '/api/display-titles') {
        return sendJson(res, 200, { version: 'v1', books: {}, series: {} })
      }
      if (method === 'GET' && pathname === '/api/motion') return sendJson(res, 200, {})

      // Series Bangumi
      if (pathname === `/api/series/${ids.seriesBgm}/bangumi`) {
        if (method === 'GET') {
          if (!bgmBound) return sendJson(res, 200, { matched: false, reason: 'unbound' })
          return sendJson(res, 200, {
            matched: true,
            source: 'bangumi',
            id: bgmBound.id,
            url: `https://bgm.tv/subject/${bgmBound.id}`,
            title: '星屑郵便局',
            title_cn: bgmBound.title,
            platform: '漫画',
            is_series: true,
            publisher: '芳文社',
            volumes: 12,
            rating: bgmBound.rating,
            rating_count: 1284,
            rank: 812,
            fetched_at: Math.floor(Date.now() / 1000) - 86_400,
            stale: bgmBound.stale,
            bind_method: bgmBound.method,
            score: 0.91,
            evidence: { title: 0.94, platform: '漫画' },
          })
        }
        if (method === 'DELETE') {
          bgmBound = null
          return sendJson(res, 200, { matched: false })
        }
      }
      if (method === 'POST' && pathname === `/api/series/${ids.seriesBgm}/bangumi/bind`) {
        const subject = String((body as { subject?: string } | null)?.subject ?? '')
        const match = subject.match(/(\d+)/)
        const sid = match ? Number(match[1]) : 99999
        bgmBound = { id: sid, title: `换绑番组 #${sid}`, rating: 8.8, method: 'manual', stale: false }
        return sendJson(res, 200, {
          matched: true,
          source: 'bangumi',
          id: bgmBound.id,
          url: `https://bgm.tv/subject/${bgmBound.id}`,
          title_cn: bgmBound.title,
          rating: bgmBound.rating,
          bind_method: 'manual',
          fetched_at: Math.floor(Date.now() / 1000),
          stale: false,
        })
      }
      if (method === 'POST' && pathname === `/api/series/${ids.seriesBgm}/bangumi/refresh`) {
        if (!bgmBound) return sendJson(res, 404, { detail: '未绑定 Bangumi 条目' })
        bgmBound = { ...bgmBound, title: `${bgmBound.title} · 已刷新`, rating: 9.1 }
        return sendJson(res, 200, {
          matched: true,
          source: 'bangumi',
          id: bgmBound.id,
          url: `https://bgm.tv/subject/${bgmBound.id}`,
          title_cn: bgmBound.title,
          rating: bgmBound.rating,
          bind_method: bgmBound.method,
          fetched_at: Math.floor(Date.now() / 1000),
          stale: false,
        })
      }
      if (method === 'POST' && pathname === `/api/series/${ids.seriesBgm}/bangumi/match`) {
        bgmBound = { id: 54321, title: '重查匹配番组', rating: 8.5, method: 'auto', stale: false }
        return sendJson(res, 200, {
          matched: true,
          source: 'bangumi',
          id: bgmBound.id,
          url: `https://bgm.tv/subject/${bgmBound.id}`,
          title_cn: bgmBound.title,
          rating: bgmBound.rating,
          bind_method: 'auto',
          fetched_at: Math.floor(Date.now() / 1000),
          stale: false,
        })
      }

      // Book E-Hentai
      if (method === 'GET' && pathname === `/api/books/${ids.bookEh}`) {
        if (!ehBound) return sendJson(res, 200, { matched: false })
        return sendJson(res, 200, {
          matched: true,
          source: 'ehentai',
          gid: ehBound.gid,
          token: ehBound.token,
          url: `https://e-hentai.org/g/${ehBound.gid}/${ehBound.token}/`,
          title: ehBound.title,
          rating: ehBound.rating,
          tags: [{ value_zh: '全彩' }],
        })
      }
      if (method === 'POST' && pathname === `/api/books/${ids.bookEh}/bind`) {
        const gallery = String((body as { gallery?: string } | null)?.gallery ?? '')
        const m = gallery.match(/(\d+)\/([0-9a-f]+)/i)
        ehBound = {
          gid: m ? Number(m[1]) : 2002,
          token: m ? m[2] : 'deadbeef11',
          title: '新绑定 E-Hentai 画廊',
          rating: 4.9,
          method: 'manual',
        }
        return sendJson(res, 200, {
          matched: true,
          source: 'ehentai',
          gid: ehBound.gid,
          token: ehBound.token,
          url: `https://e-hentai.org/g/${ehBound.gid}/${ehBound.token}/`,
          title: ehBound.title,
          rating: ehBound.rating,
        })
      }
      if (method === 'POST' && pathname === `/api/books/${ids.bookEh}/refresh`) {
        ehBound = { ...(ehBound ?? { gid: 1001, token: 'abcdef1234', method: 'manual' }), title: '已刷新 E-Hentai 画廊', rating: 4.95 }
        return sendJson(res, 200, {
          matched: true,
          source: 'ehentai',
          url: `https://e-hentai.org/g/${ehBound.gid}/${ehBound.token}/`,
          title: ehBound.title,
          rating: ehBound.rating,
        })
      }
      if (method === 'POST' && pathname === `/api/books/${ids.bookEh}/match`) {
        ehBound = { gid: 3003, token: '1122334455', title: '重查 E-Hentai 画廊', rating: 4.7, method: 'auto' }
        return sendJson(res, 200, {
          matched: true,
          source: 'ehentai',
          url: `https://e-hentai.org/g/${ehBound.gid}/${ehBound.token}/`,
          title: ehBound.title,
          rating: ehBound.rating,
        })
      }
      if (method === 'DELETE' && pathname === `/api/books/${ids.bookEh}/binding`) {
        ehBound = null
        return sendJson(res, 200, { matched: false })
      }

      // Book DLsite
      if (pathname === `/api/books/${ids.bookEh}/dlsite`) {
        if (method === 'GET') {
          if (!dlBound) return sendJson(res, 200, { matched: false })
          return sendJson(res, 200, {
            matched: true,
            source: 'dlsite',
            workno: dlBound.workno,
            url: `https://www.dlsite.com/maniax/work/=/product_id/${dlBound.workno}.html`,
            title: dlBound.title,
            rating: dlBound.rating,
            dl_count: 520,
          })
        }
        if (method === 'DELETE') {
          dlBound = null
          return sendJson(res, 200, { matched: false })
        }
      }
      if (method === 'POST' && pathname === `/api/books/${ids.bookEh}/dlsite/bind`) {
        const work = String((body as { work?: string } | null)?.work ?? '')
        const m = work.match(/(RJ\d+|VJ\d+|BJ\d+)/i)
        const workno = m ? m[1].toUpperCase() : 'RJ01234567'
        dlBound = { workno, title: `已绑定 DLsite ${workno}`, rating: 4.8, method: 'manual' }
        return sendJson(res, 200, {
          matched: true,
          source: 'dlsite',
          workno,
          url: `https://www.dlsite.com/maniax/work/=/product_id/${workno}.html`,
          title: dlBound.title,
          rating: dlBound.rating,
        })
      }

      // Unmatched queue (for both bookEh, bookDl, seriesBgm)
      if (method === 'GET' && pathname === '/api/unmatched') {
        const queue: unknown[] = []
        if (!ehBound && ids.bookEh) {
          queue.push({
            source: 'ehentai',
            target_id: ids.bookEh,
            book_id: ids.bookEh,
            reason: 'needs_review',
            score: 0.74,
            trigger: 'idle',
            at: Math.floor(Date.now() / 1000) - 600,
            candidates: [
              {
                gid: 778899,
                token: 'cafe123456',
                url: 'https://e-hentai.org/g/778899/cafe123456/',
                title: '(C103) [某社团] 夏の終わりに [中国翻訳]',
                thumb: 'https://ehgt.org/t/77/88/778899.jpg',
                score: 0.74,
                evidence: { title: 0.82, pages: 0.1, cover: '近' },
              },
              {
                gid: 778900,
                token: 'beef654321',
                url: 'https://e-hentai.org/g/778900/beef654321/',
                title: '(C103) [某社团] 夏の終わりに [英訳]',
                thumb: 'https://ehgt.org/t/77/89/778900.jpg',
                score: 0.71,
                evidence: { title: 0.82, language: -0.2 },
              },
            ],
          })
        }
        if (!dlBound && ids.bookDl) {
          queue.push({
            source: 'dlsite',
            target_id: ids.bookDl,
            reason: 'no_results',
            score: 0,
            trigger: 'idle',
            at: Math.floor(Date.now() / 1000) - 1800,
            candidates: [],
          })
        }
        if (!bgmBound && ids.seriesBgm) {
          queue.push({
            source: 'bangumi',
            target_id: ids.seriesBgm,
            reason: 'needs_review',
            score: 0.68,
            trigger: 'view',
            at: Math.floor(Date.now() / 1000) - 1200,
            candidates: [
              {
                id: 555666,
                url: 'https://bgm.tv/subject/555666',
                title: '星屑郵便局',
                cover: 'https://lain.bgm.tv/pic/cover/l/55/56/555666.jpg',
                score: 0.68,
                evidence: { title: 0.71, platform: -0.2 },
              },
            ],
          })
        }
        return sendJson(res, 200, queue)
      }

      if (method === 'POST' && pathname === `/api/books/${ids.bookDl}/dlsite/bind`) {
        const work = String((body as { work?: string } | null)?.work ?? '')
        const m = work.match(/(RJ\d+|VJ\d+|BJ\d+)/i)
        const workno = m ? m[1].toUpperCase() : 'RJ999999'
        dlBound = { workno, title: `已绑定 DLsite ${workno}`, rating: 4.8, method: 'manual' }
        return sendJson(res, 200, { matched: true, workno, title: dlBound.title })
      }
      if (method === 'DELETE' && pathname === `/api/books/${ids.bookDl}/dlsite`) {
        dlBound = null
        return sendJson(res, 200, { matched: false })
      }

      // Idle match status & controls
      if (method === 'GET' && pathname === '/api/idle-match/status') {
        return sendJson(res, 200, {
          enabled: true,
          in_window: true,
          window: '01:00-09:00',
          today_done: todayDone,
          pending: (ehBound ? 0 : 1) + (dlBound ? 0 : 1) + (bgmBound ? 0 : 1),
          paused_until: pausedUntil,
          pause_reason: pauseReason,
        })
      }
      if (method === 'POST' && pathname === '/api/idle-match/pause') {
        const hours = Number((body as { hours?: number } | null)?.hours ?? 24)
        pausedUntil = Math.floor(Date.now() / 1000) + hours * 3600
        pauseReason = 'manual'
        return sendJson(res, 200, {
          enabled: true,
          window: '01:00-09:00',
          today_done: todayDone,
          pending: 2,
          paused_until: pausedUntil,
          pause_reason: pauseReason,
        })
      }
      if (method === 'POST' && pathname === '/api/idle-match/resume') {
        pausedUntil = null
        pauseReason = null
        return sendJson(res, 200, {
          enabled: true,
          window: '01:00-09:00',
          today_done: todayDone,
          pending: 2,
          paused_until: null,
          pause_reason: null,
        })
      }
      if (method === 'POST' && pathname === '/api/idle-match/run-now') {
        todayDone += 1
        return sendJson(res, 200, { triggered: true })
      }

      if (method === 'GET' && /^\/api\/(books\/[^/]+(\/dlsite)?|series\/[^/]+\/bangumi)$/.test(pathname)) {
        return sendJson(res, 200, { matched: false })
      }
      if (method === 'GET' && pathname === `/api/books/${ids.bookEh}/comments`) {
        return sendJson(res, 200, { comments: [] })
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
        requests,
        setIds(next) {
          ids = next
        },
        setOffline(val) {
          offline = val
        },
        setNextWriteError(status, detail) {
          nextError = { status, detail }
        },
        setBanPaused(banned) {
          if (banned) {
            pausedUntil = Math.floor(Date.now() / 1000) + 7200
            pauseReason = 'banned'
          } else {
            pausedUntil = null
            pauseReason = null
          }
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

async function apiHelper(request: APIRequestContext, baseUrl: string) {
  const claim = await request.post(baseUrl + '/api/v1/claim', {
    headers: { 'X-Komga-Email': adminEmail, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(adminEmail + ':' + password).toString('base64') }
  return async function call(path: string, method = 'GET', data?: unknown) {
    const response = await request.fetch(baseUrl + path, { headers, method, data })
    expect(response.ok(), `${method} ${path} -> ${response.status()}`).toBe(true)
    const text = await response.text()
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

test('G7c 外站资料管理按钮与外站配对页：权限、管理操作、队列绑定撤销与无入口红线', async ({
  page,
  browser,
  server,
  request,
  mockScraper,
}, info) => {
  test.setTimeout(90_000)
  const obs = observeG7c(page)
  const call = await apiHelper(request, server.url)
  const base = dirname(server.shelf)
  const mainShelf = join(base, 'g7c-main')
  const privShelf = join(base, 'g7c-priv')
  execFileSync('python3', [join(repo, 'web/e2e/generate-g7a.py'), 'init-home', mainShelf, privShelf])

  const mainLib = await call('/api/v1/libraries', 'POST', { name: 'G7c 书库', root: mainShelf })
  await expect.poll(async () => (await call('/api/v1/books?size=20&media_status=READY&deleted=false')).content.length, { timeout: 20_000 }).toBe(8)
  const allBooks = (await call('/api/v1/books?size=20&media_status=READY&deleted=false')).content as {
    id: string; seriesId: string; metadata: { title: string }
  }[]
  const bookEh = allBooks.find(b => b.metadata.title === '海港町物语 第 1 卷')!
  const bookDl = allBooks.find(b => b.metadata.title === '未读测试系列 第 1 卷')!
  const bgmBook = allBooks.find(b => b.metadata.title === '星屑邮局 第 1 卷')!
  mockScraper.setIds({ bookEh: bookEh.id, bookDl: bookDl.id, seriesBgm: bgmBook.seriesId })

  await call('/api/v2/users', 'POST', {
    email: limitedEmail,
    password,
    roles: ['PAGE_STREAMING'],
    sharedLibraries: { all: false, libraryIds: [mainLib.id] },
  })

  // 候选代理封面返回 1x1 PNG，其余 /api/ext/* 全程走真 Rust 后端 -> mockScraper
  await page.route('**/api/ext/img*', route => route.fulfill({ contentType: 'image/png', body: PNG_1X1 }))

  await login(page, server.url, adminEmail)

  // 0. 导航、我的菜单与管理侧栏没有任何「待确认」角标或 /admin/match 入口
  await expect(page.locator('a[href="/admin/match"]')).toHaveCount(0)
  await expect(page.getByText('待确认')).toHaveCount(0)
  const acctBtn = page.locator('.acct > button')
  if (await acctBtn.isVisible()) {
    await acctBtn.click()
    await expect(page.locator('#acct-menu a[href="/admin/match"]')).toHaveCount(0)
    await expect(page.locator('#acct-menu').getByText('待确认')).toHaveCount(0)
    await page.keyboard.press('Escape')
  }
  await page.goto(`${server.url}/admin`)
  await expect(page.locator('.admin-side')).toBeVisible()
  await expect(page.locator('.admin-side a[href="/admin/match"]')).toHaveCount(0)
  await expect(page.locator('.admin-side').getByText('待确认')).toHaveCount(0)

  // 1. 系列页 Bangumi 管理按钮与失败原样提示
  await page.goto(`${server.url}/series/${bgmBook.seriesId}`)
  const bgmSec = page.getByRole('region', { name: '外站资料' })
  await expect(bgmSec).toBeVisible()
  await expect(bgmSec.getByRole('link', { name: '后台配对' })).toHaveAttribute('href', '/admin/match')
  await expect(bgmSec.getByRole('button', { name: '重新查找' })).toBeVisible()
  await expect(bgmSec.getByRole('button', { name: '换绑' })).toBeVisible()
  await expect(bgmSec.getByRole('button', { name: '刷新' })).toBeVisible()
  await expect(bgmSec.getByRole('button', { name: '解绑' })).toBeVisible()
  await bgmSec.scrollIntoViewIfNeeded()
  await captureG7c(page, info, 'bangumi-admin')

  // 换绑失败原样提示 detail
  obs.allowStatus(422, '/api/ext/series/')
  mockScraper.setNextWriteError(422, '上游条目不存在：subject/0')
  await bgmSec.getByRole('button', { name: '换绑' }).click()
  await bgmSec.getByRole('textbox').fill('0')
  await bgmSec.getByRole('button', { name: '绑定', exact: true }).click()
  await expect(bgmSec.getByRole('alert')).toContainText('上游条目不存在：subject/0')
  obs.clearAllowed()

  // 换绑成功、刷新、重新查找、解绑（确认一次）
  await bgmSec.getByRole('textbox').fill('https://bgm.tv/subject/88888')
  await bgmSec.getByRole('button', { name: '绑定', exact: true }).click()
  await expect(bgmSec.getByText('换绑番组 #88888')).toBeVisible()

  await bgmSec.getByRole('button', { name: '刷新' }).click()
  await expect(bgmSec.getByText('换绑番组 #88888 · 已刷新')).toBeVisible()

  await bgmSec.getByRole('button', { name: '重新查找' }).click()
  await expect(bgmSec.getByText('重查匹配番组')).toBeVisible()

  await bgmSec.getByRole('button', { name: '解绑' }).click()
  await bgmSec.getByRole('button', { name: '确认解绑' }).click()
  await expect(bgmSec.getByText('未匹配')).toBeVisible()

  // 2. 单本页外站面板管理按钮与「后台配对」链接
  await page.goto(`${server.url}/books/${bookEh.id}`)
  const bookExt = page.getByRole('region', { name: '外站资料' })
  await expect(bookExt).toBeVisible()
  await expect(bookExt.getByRole('link', { name: '后台配对' })).toHaveAttribute('href', '/admin/match')
  await bookExt.getByRole('button', { name: '刷新' }).first().click()
  await expect(bookExt.getByText('已刷新 E-Hentai 画廊')).toBeVisible()
  await bookExt.getByRole('button', { name: '解绑' }).first().click()
  await bookExt.getByRole('button', { name: '确认解绑' }).first().click()
  await expect(bookExt.getByText('未匹配').first()).toBeVisible()

  // 3. 普通用户权限隔离：看不到管理按钮、「后台配对」，直访 /admin/match 被挡
  const readerCtx = await browser.newContext({
    viewport: page.viewportSize()!,
    colorScheme: info.project.use.colorScheme,
    hasTouch: info.project.use.hasTouch,
  })
  try {
    const rp = await readerCtx.newPage()
    const rObs = observeG7c(rp)
    await login(rp, server.url, limitedEmail)
    await rp.goto(`${server.url}/series/${bgmBook.seriesId}`)
    // bgm 已解绑，普通用户仍看不到任何管理按钮或后台配对链接
    await expect(rp.getByRole('link', { name: '后台配对' })).toHaveCount(0)
    await expect(rp.getByRole('button', { name: '重新查找' })).toHaveCount(0)
    await rp.goto(`${server.url}/books/${bookEh.id}`)
    await expect(rp.getByRole('link', { name: '后台配对' })).toHaveCount(0)
    await expect(rp.getByRole('button', { name: '换绑' })).toHaveCount(0)
    await rp.goto(`${server.url}/admin/match`)
    await expect(rp).toHaveURL(server.url + '/')
    expect(rObs.errors).toEqual([])
  } finally {
    await readerCtx.close()
  }

  // 4. 外站配对页 /admin/match（从详情页链接进入）
  await page.goto(`${server.url}/books/${bookEh.id}`)
  await page.getByRole('region', { name: '外站资料' }).getByRole('link', { name: '后台配对' }).click()
  await expect(page).toHaveURL(server.url + '/admin/match')
  await expect(page.getByRole('heading', { level: 1, name: '外站配对' })).toBeVisible()
  await expect(page.getByText('今日已处理')).toBeVisible()
  await expect(page.getByText('132')).toBeVisible()

  // 分页计数与「只看待确认」
  const tabs = page.locator('.em-tabs')
  await expect(tabs.getByRole('button', { name: /全部\s*3/ })).toBeVisible()
  await expect(tabs.getByRole('button', { name: /E-Hentai\s*1/ })).toBeVisible()
  await expect(tabs.getByRole('button', { name: /DLsite\s*1/ })).toBeVisible()
  await expect(tabs.getByRole('button', { name: /Bangumi\s*1/ })).toBeVisible()
  await expect(tabs.getByRole('button', { name: /只看待确认\s*2/ })).toBeVisible()
  await expect(page.locator('.em-cand .em-ev .bad').first()).toBeVisible()
  await captureG7c(page, info, 'admin-match')

  await tabs.getByRole('button', { name: /只看待确认/ }).click()
  await expect(page.locator('.em-rq')).toHaveCount(2)
  await tabs.getByRole('button', { name: /只看待确认/ }).click()
  await expect(page.locator('.em-rq')).toHaveCount(3)

  // 点「绑定这个」后原位出现「已绑定 · 撤销」，点撤销后恢复
  const ehRow = page.locator('.em-rq', { hasText: '海港町物语 第 1 卷' })
  await ehRow.getByRole('button', { name: '绑定这个' }).first().click()
  const ehBoundNotice = page.locator('.em-bound', { hasText: '已绑定' }).first()
  await expect(ehBoundNotice).toBeVisible()
  await ehBoundNotice.getByRole('button', { name: '撤销' }).click()
  await expect(page.locator('.em-rq', { hasText: '海港町物语 第 1 卷' })).toBeVisible()

  // 按链接绑定并验证 5 秒后收起
  const dlRow = page.locator('.em-rq', { hasText: '未读测试系列 第 1 卷' })
  await dlRow.getByRole('textbox').fill('RJ01234567')
  await dlRow.getByRole('button', { name: '按链接绑定' }).click()
  await expect(page.locator('.em-bound', { hasText: '已绑定' })).toBeVisible()
  await expect(page.locator('.em-bound')).toHaveCount(0, { timeout: 8_000 })

  // 暂停 24 小时 / 恢复 / 被封印章红 / 现在跑一本
  await page.getByRole('button', { name: '暂停 24 小时' }).click()
  await expect(page.getByText(/手动暂停/)).toBeVisible()
  await page.getByRole('button', { name: '恢复' }).click()
  await expect(page.getByRole('button', { name: '暂停 24 小时' })).toBeVisible()

  mockScraper.setBanPaused(true)
  await page.getByRole('button', { name: '现在跑一本' }).click()
  await expect(page.locator('.em-idle.banned')).toBeVisible()
  await expect(page.getByText(/疑似被封/)).toBeVisible()
  mockScraper.setBanPaused(false)

  // 5. 采集器离线整页显示「采集器离线」
  obs.allowStatus(503, '/api/ext/')
  mockScraper.setOffline(true)
  await page.reload()
  await expect(page.getByText('采集器离线')).toBeVisible()
  await expect(page.locator('.em-rq')).toHaveCount(0)
  obs.clearAllowed()

  // 6. 全程绝不请求 /api/unmatched/count
  expect(mockScraper.requests.some(r => r.path === '/api/unmatched/count')).toBe(false)
  expect(obs.errors).toEqual([])
})
