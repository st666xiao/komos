import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { dirname, join } from 'node:path'
import type { Book } from '../src/api/books'
import { zh } from '../src/i18n/zh'
import { repo, test as withServer } from './server'

const email = 'p1b-admin@example.test'
const password = 'Fixture-only-password-42'
const headers = { Authorization: 'Basic ' + Buffer.from(email + ':' + password).toString('base64') }
type Server = { url: string; shelf: string }
type AnalyzedBook = Book & { media: { comment: string } }
type BookPage = { content: AnalyzedBook[] }

const test = withServer.extend<{
  scraper: { url: string; replies: Map<string, unknown>; writes: string[] }
}>({
  scraper: async ({}, use) => {
    const replies = new Map<string, unknown>([
      ['/health', { status: 'ok' }],
      ['/api/display-titles', { books: {}, series: {} }],
      ['/api/ratings', {}],
      ['/api/ratings/refresh/status', { running: false, forced: false }],
      ['/api/ratings/movers', { days: 7, dir: 'all', history_days: 7, items: [] }],
    ])
    const writes: string[] = []
    const server = createServer((req, res) => {
      const path = new URL(req.url ?? '/', 'http://127.0.0.1').pathname
      if (req.method !== 'GET' && path !== '/api/books/register') writes.push(path)
      res.setHeader('Content-Type', 'application/json')
      if (req.method === 'POST' && path === '/api/books/register') {
        req.resume()
        res.end('{}')
      } else if (replies.has(path)) {
        res.end(JSON.stringify(replies.get(path)))
      } else {
        res.statusCode = 404
        res.end('{}')
      }
    })
    await new Promise<void>((resolve, reject) => {
      server.once('error', reject).listen(0, '127.0.0.1', resolve)
    })
    try {
      const bound = server.address()
      if (!bound || typeof bound === 'string') throw new Error('合成采集器没有监听端口')
      await use({ url: 'http://127.0.0.1:' + bound.port, replies, writes })
    } finally {
      await new Promise<void>(resolve => server.close(() => resolve()))
    }
  },
})

const withScraper = test.extend({
  serverEnv: async ({ scraper }, use) => {
    await use({ KOMGA_RS_EXT_BASE_URL: scraper.url })
  },
})

async function claim(request: APIRequestContext, server: Server) {
  const response = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': email, 'X-Komga-Password': password },
  })
  expect(response.ok(), '认领合成实例').toBe(true)
  return async function call<T = void>(path: string, method = 'GET', data?: unknown): Promise<T> {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), `${method} ${path} → ${response.status()}`).toBe(true)
    const body = await response.text()
    return (body ? JSON.parse(body) : undefined) as T
  }
}

async function login(page: Page, server: Server) {
  await page.goto(server.url + '/login')
  await page.getByLabel(zh.email, { exact: true }).fill(email)
  await page.getByLabel(zh.password, { exact: true }).fill(password)
  await page.getByRole('button', { name: zh.loginTitle, exact: true }).click()
  await expect(page).toHaveURL(server.url + '/')
}

async function seedBooks(request: APIRequestContext, server: Server, {
  broken = false, doujin = false,
} = {}) {
  const call = await claim(request, server)
  const root = join(dirname(server.shelf), 'p1b-library')
  if (doujin) {
    execFileSync('python3', [
      join(repo, 'web/e2e/generate-g6b.py'), 'generate', root, join(dirname(root), 'unused-normal'),
    ])
  } else {
    execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root])
    if (broken) await writeFile(join(root, '海风来信', '04 坏卷.cbz'), Buffer.concat([Buffer.from('504b0304', 'hex'), Buffer.from('This is deliberately a broken ZIP.')]))
  }
  const library = await call<{ id: string }>('/api/v1/libraries', 'POST', { name: 'P1b 合成书库', root })
  if (doujin) await call('/api/rr/v1/libraries/' + library.id + '/kind', 'PATCH', { rrKind: 'doujin' })
  const list = () => call<BookPage>('/api/v1/books?size=20&deleted=false&library_id=' + library.id)
  await expect.poll(async () => (await list()).content.map(book => book.media.status).sort(), {
    timeout: 20_000,
  }).toEqual([
    ...(broken ? ['ERROR'] : []),
    ...Array<string>(doujin ? 7 : 4).fill('READY'),
  ])
  const { content } = await list()
  function find(predicate: (book: AnalyzedBook) => boolean) {
    const book = content.find(predicate)
    if (!book) throw new Error('合成书籍未找到')
    return book
  }
  return {
    call,
    byTitle: (title: string) => find(book => book.metadata.title === title),
    badBook: () => find(book => book.media.status === 'ERROR'),
    doujinBook: () => find(book => book.name.includes('雷電さんとお祭り')),
  }
}

function volumeCard(page: Page, book: Book) {
  return page.locator('#volume-' + book.id)
}

test('27 系列卷册卡直接续读到已保存页', async ({ page, request, server }, info) => {
  test.skip(!!info.project.use.hasTouch, '直接读只在可悬停的设备上出现，和普通书墙一致')
  const { call, byTitle } = await seedBooks(request, server)
  const book = byTitle('潮汐手札')
  await call('/api/v1/books/' + book.id + '/read-progress', 'PATCH', { page: 3 })
  await login(page, server)
  await page.goto(server.url + '/series/' + book.seriesId)
  const card = volumeCard(page, book)
  await expect(card).toContainText(book.metadata.title)
  await card.hover()
  const read = card.getByRole('link', { name: zh.shelfDirectRead, exact: true })
  await expect(read, '卷册卡应有直接读入口').toBeVisible()
  await read.click()
  await expect(page).toHaveURL(server.url + '/books/' + book.id + '/read?page=3')
  await expect(page.locator('.comic-reader')).toHaveAttribute('data-current', '3')
})

test('27 系列卷册卡显示坏档标记', async ({ page, request, server }) => {
  const { byTitle, badBook } = await seedBooks(request, server, { broken: true })
  const book = badBook()
  expect(book.seriesId).toBe(byTitle('灯塔来信').seriesId)
  await login(page, server)
  await page.goto(server.url + '/series/' + book.seriesId)
  const card = volumeCard(page, book)
  await expect(card).toBeVisible()
  await expect(card.getByRole('img', { name: zh.shelfBadArchive, exact: true })).toBeVisible()
})

withScraper('30 同人详情展示共用外站资料并能展开评论', async ({ page, request, server, scraper }) => {
  const { doujinBook } = await seedBooks(request, server, { doujin: true })
  const book = doujinBook()
  scraper.replies.set('/api/books/' + book.id, {
    matched: true, gid: 123456, token: 'abcdef1234', title: '合成外站条目',
    rating: 4.6, summary: '合成外站资料摘要',
  })
  scraper.replies.set('/api/books/' + book.id + '/comments', {
    comments: [{ user: '合成读者', text: '合成外站评论' }],
  })
  await login(page, server)
  await page.goto(server.url + '/books/' + book.id)
  await expect(page.getByTestId('doujin-other-lang')).toBeVisible()
  const panel = page.getByRole('region', { name: zh.externalSources })
  await expect(panel.getByText('合成外站资料摘要', { exact: true })).toBeVisible()
  await panel.getByRole('button', { name: zh.extComments, exact: true }).click()
  await expect(panel.getByText('合成外站评论', { exact: true })).toBeVisible()
})

for (const source of ['搜索', '榜单'] as const) {
  withScraper(`32 从${source}进书页后可返回原来源及筛选`, async ({ page, request, server, scraper }) => {
    const { byTitle } = await seedBooks(request, server)
    const book = byTitle('潮汐手札')
    scraper.replies.set('/api/ratings', { [book.id]: { eh: 4.8 } })
    await login(page, server)
    const path = source === '搜索'
      ? '/search?' + new URLSearchParams({ q: book.metadata.title })
      : '/rank?by=eh&order=asc&read=unread'
    await page.goto(server.url + path)
    const sourceUrl = page.url()
    const link = source === '搜索'
      ? page.getByRole('main').getByRole('link', { name: book.metadata.title, exact: true }).first()
      : page.getByRole('list', { name: zh.rankResults }).getByRole('link', { name: book.metadata.title, exact: true })
    await link.click()
    await expect(page.getByRole('heading', { name: book.metadata.title, exact: true, level: 1 })).toBeVisible()
    await page.getByRole('link', { name: /返回来源/ }).click({ timeout: 5_000 })
    await expect(page).toHaveURL(sourceUrl)
    await expect(link).toBeVisible()
  })
}

test('32 坏档书页显示后端返回的分析原因', async ({ page, request, server }) => {
  const { badBook } = await seedBooks(request, server, { broken: true })
  const book = badBook()
  expect(book.media.comment.trim(), '后端已生成坏档原因').not.toBe('')
  await login(page, server)
  await page.goto(server.url + '/books/' + book.id)
  await expect(page.getByRole('heading', { level: 1, name: book.metadata.title })).toBeVisible()
  await expect(page.locator('main')).toContainText(book.media.comment)
})

test('34 同人文件名标签先预览，确认才与原标签合并保存', async ({ page, request, server }) => {
  const { call, doujinBook } = await seedBooks(request, server, { doujin: true })
  const book = doujinBook()
  const path = '/api/v1/books/' + book.id
  const existing = '既有馆藏标签'
  const author = '青空ミナト'
  const circle = '某某工房'
  await call(path + '/metadata', 'PATCH', { tags: [existing], tagsLock: true })
  const tags = async () => (await call<Book>(path)).metadata.tags
  await login(page, server)
  await page.goto(server.url + '/books/' + book.id)
  await expect(page.getByTestId('doujin-other-lang')).toBeVisible()

  const propose = page.getByRole('button', { name: /(?:文件名.*标签|合并.*标签|补成标签)/ })
  await propose.click({ timeout: 5_000 })
  const preview = page.getByRole('dialog')
  await expect(preview).toContainText(author)
  await expect(preview).toContainText(circle)
  expect(await tags()).toEqual([existing])
  await preview.getByRole('button', { name: zh.cancel, exact: true }).click()
  await expect(preview).toBeHidden()
  expect(await tags()).toEqual([existing])

  await propose.click()
  await preview.getByRole('button', { name: /确认|写入|合并/ }).click()
  await expect.poll(async () => {
    const saved = await tags()
    return [saved.includes(existing), saved.some(tag => tag.includes(author)), saved.some(tag => tag.includes(circle))]
  }).toEqual([true, true, true])
})

test('41 合集索引优先显示自有封面，无封面时退回首作', async ({ page, request, server }) => {
  const { call, byTitle } = await seedBooks(request, server)
  const first = byTitle('灯塔来信')
  const make = (name: string) => call<{ id: string }>('/api/v1/collections', 'POST', {
    name, ordered: true, seriesIds: [first.seriesId],
  })
  const custom = await make('有自有封面的合集')
  const fallback = await make('无自有封面的合集')
  const customPath = `/api/v1/collections/${custom.id}/thumbnail`
  const fallbackPath = `/api/v1/collections/${fallback.id}/thumbnail`
  const seriesPath = `/api/v1/series/${first.seriesId}/thumbnail`
  const image = async (path: string) => {
    const response = await request.get(server.url + path, { headers })
    expect(response.ok(), path + ' 图片请求成功').toBe(true)
    return response.body()
  }
  const png = Buffer.from(
    '89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489' +
    '0000000d49444154789c6360180500000800010b0e7d6e0000000049454e44ae426082', 'hex',
  )
  const upload = await request.post(server.url + `/api/v1/collections/${custom.id}/thumbnails?selected=true`, {
    headers, multipart: { file: { name: 'cover.png', mimeType: 'image/png', buffer: png } },
  })
  expect(upload.ok(), '上传合成合集封面').toBe(true)
  const customImage = await image(customPath)
  const seriesImage = await image(seriesPath)
  expect(customImage.equals(seriesImage), '两张合成封面的内容不同').toBe(false)
  expect((await image(fallbackPath)).equals(seriesImage), '兼容接口回退到首作').toBe(true)

  await login(page, server)
  await page.goto(server.url + '/collections')
  for (const [name, paths, expected] of [
    ['无自有封面的合集', [seriesPath, fallbackPath], seriesImage],
    ['有自有封面的合集', [customPath], customImage],
  ] as const) {
    const cover = page.getByRole('link', { name: new RegExp(name) }).locator('img')
    await expect.poll(() => cover.evaluate(img => (img as HTMLImageElement).naturalWidth)).toBeGreaterThan(0)
    const path = new URL(await cover.evaluate(img => (img as HTMLImageElement).currentSrc)).pathname
    expect(paths, name + '实际使用的封面地址').toContain(path)
    expect((await image(path)).equals(expected), name + '实际使用的封面内容').toBe(true)
  }
})

withScraper('44 普通榜单条目显示作者、页数和三种读态', async ({ page, request, server, scraper }) => {
  const { call, byTitle } = await seedBooks(request, server)
  const unread = byTitle('灯塔来信')
  const reading = byTitle('潮汐手札')
  const read = byTitle('远海回声')
  await call(`/api/v1/books/${reading.id}/read-progress`, 'PATCH', { page: 3 })
  await call(`/api/v1/books/${read.id}/read-progress`, 'PATCH', { completed: true })
  scraper.replies.set('/api/ratings', {
    [unread.id]: { eh: 4.9 }, [reading.id]: { eh: 4.8 }, [read.id]: { eh: 4.7 },
  })
  await login(page, server)
  await page.goto(server.url + '/rank?by=eh')
  const rows = page.getByRole('list', { name: zh.rankResults }).getByRole('listitem')
  await expect(rows).toHaveCount(3)
  for (const [book, status] of [
    [unread, /没读过|未读/], [reading, /读到一半|在读|阅读中/], [read, /(?<!没)读过|已读/],
  ] as const) {
    const row = rows.filter({ has: page.getByRole('link', { name: book.metadata.title, exact: true }) })
    await expect(row).toBeVisible()
    await expect.soft(row, book.metadata.title + ' 作者').toContainText('合成作者', { timeout: 1_500 })
    await expect.soft(row, book.metadata.title + ' 页数').toContainText(
      new RegExp(`\\b${book.media.pagesCount}\\s*页`), { timeout: 1_500 },
    )
    await expect.soft(row, book.metadata.title + ' 读态').toContainText(status, { timeout: 1_500 })
  }
})

test('44 采集器离线的榜单显示离线提示', async ({ page, request, server }) => {
  await seedBooks(request, server)
  await login(page, server)
  await page.route(server.url + '/api/ext/ratings', route => route.fulfill({
    status: 502, json: { detail: 'Scraper request failed' },
  }))
  const ratings = page.waitForResponse(res => res.url() === server.url + '/api/ext/ratings')
  await page.goto(server.url + '/rank?by=eh')
  expect((await ratings).status(), '已配置但连不上的采集器返回 502').toBe(502)
  await expect(page.getByText(/采集器.*离线|离线.*采集器/).first()).toBeVisible()
  await expect(page.getByText(zh.rankExternalEmpty, { exact: true })).toBeHidden()
})

async function openReviewQueue(page: Page, request: APIRequestContext, server: Server, replies: Map<string, unknown>) {
  const { call, byTitle } = await seedBooks(request, server)
  const titles = ['灯塔来信', '潮汐手札', '远海回声']
  const now = Math.floor(Date.now() / 1000)
  replies.set('/api/idle-match/status', { enabled: true, running: false })
  replies.set('/api/unmatched', titles.map((title, index) => ({
    source: 'ehentai', target_id: byTitle(title).id, reason: 'needs_review', at: now - index,
  })))
  await login(page, server)
  await page.goto(server.url + '/admin/match')
  const queue = page.locator('main article.em-rq')
  await expect(queue.getByRole('heading', { level: 2 })).toHaveText(titles)
  return { call, titles, queue }
}

withScraper('48 审核队列可用上下键在待审条目间移动', async ({ page, request, server, scraper }) => {
  const { queue } = await openReviewQueue(page, request, server, scraper.replies)
  const focused = queue.filter({ has: page.locator(':focus') }).or(queue.and(page.locator(':focus')))
  await queue.nth(0).getByRole('heading').getByRole('link').focus()
  await page.keyboard.press('ArrowDown')
  await expect(focused.getByRole('heading')).toHaveText('潮汐手札')
  await page.keyboard.press('ArrowUp')
  await expect(focused.getByRole('heading')).toHaveText('灯塔来信')
})

withScraper('48 本轮跳过移到末尾，后端待审状态不变', async ({ page, request, server, scraper }) => {
  const { call, titles, queue } = await openReviewQueue(page, request, server, scraper.replies)
  const queuePath = '/api/ext/unmatched?source=all&limit=500'
  const before = await call(queuePath)
  await queue.first().getByRole('heading').getByRole('link').focus()
  await page.getByRole('button', { name: '本轮跳过', exact: true }).first().click({ timeout: 5_000 })
  await expect(queue.getByRole('heading', { level: 2 })).toHaveText([titles[1], titles[2], titles[0]])
  expect(await call(queuePath)).toEqual(before)
  expect(scraper.writes).toEqual([])
  await page.reload()
  await expect(queue.getByRole('heading', { level: 2 })).toHaveText(titles)
})

test('58 缩略图尺寸旁可确认提交全量重建', async ({ page, request, server }) => {
  await claim(request, server)
  await login(page, server)
  await page.goto(server.url + '/admin/settings')
  const performance = page.locator('section').filter({
    has: page.getByRole('heading', { name: zh.adminPerformance, exact: true }),
  }).last()
  await expect(performance.getByLabel(zh.adminThumbnailSize, { exact: true })).toBeVisible()
  const rebuild = performance.getByRole('button', { name: /(?:全量|全部).*重建.*缩略图|重建全部缩略图/ })
  await expect(rebuild).toBeVisible()
  const submissions: string[] = []
  const path = '/api/v1/books/thumbnails'
  page.on('request', req => {
    if (req.method() === 'PUT' && new URL(req.url()).pathname === path) submissions.push(req.url())
  })
  const cancelled = page.waitForEvent('dialog', { timeout: 5_000 }).then(dialog => dialog.dismiss())
  await Promise.all([rebuild.click(), cancelled])
  expect(submissions).toHaveLength(0)
  const accepted = page.waitForEvent('dialog', { timeout: 5_000 }).then(dialog => dialog.accept())
  const submitted = page.waitForResponse(res =>
    res.request().method() === 'PUT' && new URL(res.url()).pathname === path, { timeout: 5_000 })
  const [response] = await Promise.all([submitted, rebuild.click(), accepted])
  expect(response.status()).toBe(202)
  expect(new URL(response.url()).searchParams.get('for_bigger_result_only')).not.toBe('true')
  expect(submissions).toHaveLength(1)
})

test('59 值班台查看更多可追查另一账号的较早安全事件', async ({ page, request, server }) => {
  const call = await claim(request, server)
  const olderUser = 'older-p1b@example.test'
  await call('/api/v2/users', 'POST', { email: olderUser, password, roles: ['PAGE_STREAMING'] })
  for (const loginEmail of [olderUser, ...Array<string>(17).fill(email)]) {
    const response = await request.post(server.url + '/api/rr/v1/auth/login', { data: { email: loginEmail, password } })
    expect(response.ok(), '生成合成安全事件').toBe(true)
  }
  const olderPage = await call<{ content: { email: string }[] }>(
    '/api/v2/users/authentication-activity?sort=dateTime,desc&size=16&page=1',
  )
  expect(olderPage.content.some(event => event.email === olderUser), '后端第二页已有较早事件').toBe(true)
  await login(page, server)
  await page.goto(server.url + '/admin')
  const feed = page.locator('#security')
  await expect(feed.getByRole('listitem').first()).toContainText(email)
  await expect(feed.getByText(olderUser, { exact: false })).toHaveCount(0)
  await feed.getByRole('button', { name: /查看更多/ }).or(
    feed.getByRole('link', { name: /查看更多/ }),
  ).click({ timeout: 5_000 })
  await expect(page.getByRole('listitem').filter({ hasText: olderUser })).toBeVisible()
})

test('60 设备页的管理密钥链接打开 API 密钥页', async ({ page, request, server }) => {
  const call = await claim(request, server)
  await call('/api/v2/users/me/api-keys', 'POST', { comment: 'Kobo 设备 · 合成设备' })
  await login(page, server)
  await page.goto(server.url + '/me/devices')
  const manage = page.getByRole('link', { name: zh.meManageKeys, exact: true })
  await expect(manage).toHaveAttribute('href', '/me/api-keys')
  await manage.click()
  await expect(page).toHaveURL(server.url + '/me/api-keys')
  await expect(page.getByRole('row', { name: /合成设备/ })).toBeVisible()
})

test('60 Kobo 全量重同步可选没有 Kobo 备注的已有密钥', async ({ page, request, server }) => {
  const call = await claim(request, server)
  const comment = '旧阅读器'
  const old = await call<{ id: string; createdDate: string }>('/api/v2/users/me/api-keys', 'POST', { comment })
  await login(page, server)
  await page.goto(server.url + '/me/devices')
  const reset = page.getByRole('button', { name: zh.meKoboReset, exact: true })
  await expect(reset).toBeVisible()
  await reset.click()
  const dialog = page.getByRole('dialog')
  const keys = dialog.getByRole('combobox')
  const option = keys.locator('option').filter({
    hasText: new RegExp(comment + '|' + old.createdDate.slice(0, 4)),
  })
  await expect(option).toHaveAttribute('value', old.id)
  await keys.selectOption(old.id)
  const submitted = page.waitForResponse(res => res.request().method() === 'DELETE' &&
    new URL(res.url()).pathname === '/api/v1/syncpoints/me')
  await dialog.getByRole('button', { name: zh.meKoboResetConfirm, exact: true }).click()
  const response = await submitted
  expect(response.status()).toBe(204)
  expect(new URL(response.url()).searchParams.get('key_id')).toBe(old.id)
  await expect(page.getByText(zh.meKoboResetDone, { exact: true })).toBeVisible()
})
