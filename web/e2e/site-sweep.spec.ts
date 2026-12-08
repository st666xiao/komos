import { expect, type APIRequestContext, type Request } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { join, dirname } from 'node:path'
import type { Book } from '../src/api/books'
import { zh } from '../src/i18n/zh'
import { repo, test } from './server'

const email = 'site-sweep@example.test'
const password = 'Fixture-only-password-42'
const libraryName = '巡检书库'
const collectionName = '巡检合集'
const readlistName = '巡检阅读列表'
const epubTitle = '灯塔与船票'

async function seed(request: APIRequestContext, server: { url: string; shelf: string }) {
  const claim = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': email, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(email + ':' + password).toString('base64') }
  async function call<T>(path: string, data?: object): Promise<T> {
    const response = await request.fetch(server.url + path, { headers, method: data ? 'POST' : 'GET', data })
    expect(response.ok(), path + ': ' + response.status()).toBe(true)
    return response.json()
  }

  const root = join(dirname(server.shelf), 'site-sweep')
  for (const name of ['find-read', 'epub']) {
    execFileSync('python3', [join(repo, 'web/e2e/generate-' + name + '.py'), root])
  }
  const library = await call<{ id: string }>('/api/v1/libraries', { name: libraryName, root })
  let comic: Book | undefined
  let epub: Book | undefined
  await expect.poll(async () => {
    const { content } = await call<{ content: Book[] }>('/api/v1/books?size=30&media_status=READY')
    comic = content.find(book => book.metadata.title === '灯塔来信' && book.media.pagesCount > 1)
    epub = content.find(book => book.metadata.title === epubTitle)
    return Boolean(comic && epub)
  }, { timeout: 20_000 }).toBe(true)
  if (!comic || !epub) throw new Error('未找到巡检漫画或 EPUB')
  const series = await call<{ metadata: { title: string } }>('/api/v1/series/' + comic.seriesId)
  const collection = await call<{ id: string }>('/api/v1/collections', {
    name: collectionName, ordered: true, seriesIds: [comic.seriesId],
  })
  const readlist = await call<{ id: string }>('/api/v1/readlists', {
    name: readlistName, ordered: true, bookIds: [comic.id, epub.id],
  })
  return { comic, epub, series, library, collection, readlist }
}

test('逐路由巡检标题、浏览器错误和横向滚动', async ({ page, server, request }, info) => {
  const consoleErrors: { url: string; message: string }[] = []
  const pageErrors: string[] = []
  const seen503 = new Set<string>()
  const allowed503 = new Set([
    server.url + '/api/ext/display-titles',
    server.url + '/api/ext/ratings',
  ])
  const pending = new Set<Request>()
  let lastActivity = 0
  page.on('request', req => {
    // 管理区保留 SSE 长连接，其失败仍由控制台断言捕捉。
    if (req.url() === server.url + '/sse/v1/events') return
    pending.add(req)
    lastActivity = Date.now()
  })
  function finished(req: Request) {
    if (pending.delete(req)) lastActivity = Date.now()
  }
  page.on('requestfinished', finished)
  page.on('requestfailed', finished)
  page.on('response', response => {
    if (response.status() === 503) seen503.add(response.url())
  })
  page.on('console', entry => {
    if (entry.type() === 'error') consoleErrors.push({ url: entry.location().url, message: entry.text() })
  })
  page.on('pageerror', error => pageErrors.push(error.message))

  async function visit(path: string, title: string, options: {
    destination?: string; selector?: string; level?: number; ready?: () => Promise<void>
  } = {}) {
    await test.step(path, async () => {
      consoleErrors.length = 0
      pageErrors.length = 0
      seen503.clear()
      const response = await page.goto(server.url + path)
      expect(response?.ok()).toBe(true)
      await expect(page).toHaveURL(server.url + (options.destination ?? path))
      const heading = options.selector
        ? page.locator(options.selector)
        : page.getByRole('heading', { level: options.level ?? 1, name: title, exact: true })
      await expect(heading).toBeVisible()
      await expect(page.locator('html')).toHaveAttribute('data-theme',
        info.project.use.colorScheme === 'dark' ? 'ink' : 'paper')
      await options.ready?.()
      await expect.poll(() => pending.size === 0 && Date.now() - lastActivity >= 200,
        { intervals: [50, 100, 200], timeout: 8_000 }).toBe(true)

      const width = await page.evaluate(() => ({
        scroll: document.documentElement.scrollWidth,
        client: document.documentElement.clientWidth,
      }))
      expect.soft(width.scroll, path + ' 页面宽度').toBeLessThanOrEqual(width.client)
      expect.soft(pageErrors, path + ' 未捕获异常').toEqual([])
      // 测试服未接采集器。只允许已列出的同源完整 URL 返回 503 的浏览器资源错误。
      expect.soft(consoleErrors.filter(({ url, message }) =>
        !(allowed503.has(url) && seen503.has(url) && /^Failed to load resource: .*\b503\b/.test(message))),
      path + ' 控制台错误').toEqual([])
    })
  }

  // 初始化页只对未认领的实例开放。认领后再以管理员走其余路由。
  await visit('/setup', zh.accountTitle, { level: 2 })
  const { comic, epub, series, library, collection, readlist } = await seed(request, server)
  const bookPath = '/books/' + comic.id
  const seriesPath = '/series/' + comic.seriesId
  for (const suffix of ['', '/dlsite', '/comments']) {
    allowed503.add(server.url + '/api/ext' + bookPath + suffix)
  }
  allowed503.add(server.url + '/api/ext' + seriesPath + '/bangumi')

  await visit('/login', zh.loginTitle)
  await page.getByRole('textbox', { name: zh.email, exact: true }).fill(email)
  await page.getByLabel(zh.password, { exact: true }).fill(password)
  await page.getByRole('button', { name: zh.loginTitle, exact: true }).click()
  await expect(page).toHaveURL(server.url + '/')
  const me = await page.request.get(server.url + '/api/v2/users/me')
  expect(me.ok()).toBe(true)
  expect(await me.json()).toMatchObject({ email, roles: expect.arrayContaining(['ADMIN']) })

  await visit('/', zh.today)
  await visit('/libraries', zh.allLibraries, { destination: '/libraries/all' })
  await visit('/libraries/' + library.id, libraryName)
  await visit('/collections', zh.collections)
  await visit('/collections/' + collection.id, collectionName)
  await visit(seriesPath, series.metadata.title)
  await visit(bookPath, comic.metadata.title || comic.name)
  await visit(bookPath + '/read', comic.metadata.title || comic.name, {
    ready: async () => {
      await expect.poll(() => page.locator('img').evaluateAll(images => images.some(image =>
        image instanceof HTMLImageElement && image.complete && image.naturalWidth > 0))).toBe(true)
    },
  })
  await visit('/books/' + epub.id + '/read/epub', epubTitle, {
    ready: async () => {
      const frame = page.frameLocator('.epub-stage iframe:not([aria-hidden="true"])').first()
      await expect(frame.locator('body')).not.toBeEmpty()
    },
  })
  await visit('/search', zh.searchCatalog, { selector: '.search-box [type=search]' })
  await visit('/readlists', zh.readingLists)
  await visit('/readlists/' + readlist.id, readlistName)

  for (const [section, title] of [
    ['', zh.meOverview], ['/devices', zh.meDevices], ['/api-keys', zh.meKeys],
    ['/logins', zh.meLogins], ['/account', zh.meAccount], ['/reading', zh.meReading],
    ['/display', zh.meDisplay], ['/appearance', zh.meAppearance],
  ]) await visit('/me' + section, title, { level: 2 })

  for (const [section, title] of [
    ['', zh.adminDuty], ['/libraries', zh.libraries], ['/users', zh.adminUsers],
    ['/duplicates', zh.adminDuplicates], ['/import', zh.adminImport],
    ['/tasks', zh.adminTasks], ['/appearance', zh.adminAppearance],
    ['/settings', zh.adminSettings], ['/updates', zh.adminUpdates],
  ]) await visit('/admin' + section, title)

  await visit('/rank', zh.rank)
  await visit('/sieve', zh.triageSieve)
  await visit('/hidden', zh.triageList)
  await visit('/site-sweep-unknown', zh.pageNotFound)
})
