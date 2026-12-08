import { expect, type APIRequestContext, type Locator, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { copyFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { dirname, join } from 'node:path'
import type { Book } from '../src/api/books'
import { zh } from '../src/i18n/zh'
import { repo, test } from './server'

const adminEmail = 'p2c-admin@example.test'
const readerEmail = 'p2c-reader@example.test'
const password = 'Fixture-only-password-42'
const libraryName = 'P2c 合成书库'
const headers = { Authorization: 'Basic ' + Buffer.from(adminEmail + ':' + password).toString('base64') }
type Server = { url: string; shelf: string; dbPath: string }
type Library = { id: string; scanDirectoryExclusions: string[]; scanForceModifiedTime: boolean }
type ScraperCall = { method: string; path: string; body: Record<string, unknown> }
type ScraperReply = { json: unknown; status?: number }
type ScraperHandler = (call: ScraperCall) => ScraperReply

const withScraper = test.extend<{
  scraper: { url: string; calls: ScraperCall[]; handlers: Map<string, ScraperHandler> }
}>({
  scraper: async ({}, use) => {
    const calls: ScraperCall[] = []
    const handlers = new Map<string, ScraperHandler>([
      ['GET /health', () => ({ json: { status: 'ok' } })],
      ['GET /api/ratings', () => ({ json: {} })],
      ['GET /api/motion', () => ({ json: {} })],
      ['GET /api/display-titles', () => ({ json: { version: 'initial', books: {}, series: {} } })],
      ['POST /api/books/register', () => ({ json: {} })],
    ])
    const upstream = createServer((req, res) => {
      let input = ''
      req.setEncoding('utf8')
      req.on('data', (chunk: string) => { input += chunk })
      req.on('end', () => {
        const method = req.method ?? 'GET'
        const path = new URL(req.url ?? '/', 'http://127.0.0.1').pathname
        const call = { method, path, body: input ? JSON.parse(input) : {} }
        calls.push(call)
        const reply = handlers.get(method + ' ' + path)?.(call)
        res.writeHead(reply?.status ?? (reply ? 200 : 404), { 'Content-Type': 'application/json' })
        res.end(JSON.stringify(reply?.json ?? {}))
      })
    })
    await new Promise<void>((resolve, reject) => upstream.once('error', reject).listen(0, '127.0.0.1', resolve))
    try {
      const address = upstream.address()
      if (!address || typeof address === 'string') throw new Error('合成采集器没有监听端口')
      await use({ url: 'http://127.0.0.1:' + address.port, calls, handlers })
    } finally {
      await new Promise<void>(resolve => upstream.close(() => resolve()))
    }
  },
  serverEnv: async ({ scraper }, use) => {
    await use({ KOMGA_RS_EXT_BASE_URL: scraper.url, KOMGA_RS_EXT_SYNC_INTERVAL_SECS: '3600' })
  },
})

async function seed(request: APIRequestContext, server: Server, { extraBooks = 0, doujin = false } = {}) {
  const claim = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': adminEmail, 'X-Komga-Password': password },
  })
  expect(claim.ok(), '认领合成实例').toBe(true)
  async function call<T = void>(path: string, method = 'GET', data?: unknown): Promise<T> {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), method + ' ' + path + ' → ' + response.status()).toBe(true)
    const body = await response.text()
    return (body ? JSON.parse(body) : undefined) as T
  }

  const root = join(dirname(server.shelf), 'p2c-library')
  execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root, '--one-page'])
  for (let i = 0; i < extraBooks; i++) {
    const folder = join(root, '海风来信')
    await copyFile(join(folder, '01.cbz'), join(folder, '新到夹具-' + i + '.cbz'))
  }
  const library = await call<Library>('/api/v1/libraries', 'POST', { name: libraryName, root })
  if (doujin) await call('/api/rr/v1/libraries/' + library.id + '/kind', 'PATCH', { rrKind: 'doujin' })
  const books = () => call<{ content: Book[] }>('/api/v1/books?size=50&deleted=false&library_id=' + library.id)
  await expect.poll(async () => (await books()).content.map(book => book.media.status), { timeout: 20_000 })
    .toEqual(Array<string>(5 + extraBooks).fill('READY'))
  const { content } = await books()
  function book(title: string) {
    const found = content.find(row => row.metadata.title === title)
    if (!found) throw new Error('缺少合成书籍 ' + title)
    return found
  }
  return { call, library, book, books: content }
}

async function login(page: Page, server: Server, email = adminEmail) {
  await page.goto(server.url + '/login')
  await page.getByLabel(zh.email, { exact: true }).fill(email)
  await page.getByLabel(zh.password, { exact: true }).fill(password)
  await page.getByRole('button', { name: zh.loginTitle, exact: true }).click()
  await expect(page).toHaveURL(server.url + '/')
}

function exactButton(scope: Page | Locator, name: string) {
  return scope.getByRole('button', { name, exact: true })
}

for (const target of ['单本', '同人单本', '系列'] as const) {
  withScraper('#45 ' + target + '详情可取消、保存译名并恢复自动翻译', async ({ page, server, request, scraper }) => {
    const { book } = await seed(request, server, { doujin: target === '同人单本' })
    const volume = book('灯塔来信')
    const entity = target === '系列' ? 'series' : 'books'
    const id = target === '系列' ? volume.seriesId : volume.id
    const detail = '/' + entity + '/' + id
    const titlePath = '/api' + detail + '/display-title'
    const automatic = { zh: '合成自动译名', source: 'ehentai' }
    let shown = automatic
    scraper.handlers.set('GET /api/display-titles', () => ({
      json: { version: shown.zh, books: {}, series: {}, [entity]: { [id]: shown } },
    }))
    scraper.handlers.set('PUT ' + titlePath, ({ body }) => {
      shown = { zh: String(body.zh), source: 'manual' }
      return { json: { display_title: shown } }
    })
    scraper.handlers.set('DELETE ' + titlePath, () => {
      shown = automatic
      return { json: { display_title: shown } }
    })

    await login(page, server)
    await page.goto(server.url + detail)
    const heading = page.getByRole('heading', { level: 1 })
    await expect(heading).toBeVisible()
    if (target === '同人单本') await expect(page.locator('.dj-dhead h1')).toBeVisible()
    const edit = exactButton(page, '改译名')
    const input = page.getByRole('textbox', { name: /中文名|译名/ })
    await expect(edit).toBeVisible({ timeout: 3_000 })
    await expect(heading).toHaveText(automatic.zh)
    await expect(input).toBeHidden()

    await edit.click()
    await expect(input).toHaveValue(automatic.zh)
    await input.fill('这次取消的译名')
    await exactButton(page, '取消').click()
    await expect(input).toBeHidden()
    await expect(heading).toHaveText(automatic.zh)
    const writes = () => scraper.calls.filter(call => call.path === titlePath)
    expect(writes()).toEqual([])

    await edit.click()
    await input.fill('手改后的中文译名')
    await exactButton(page, '保存').click()
    await expect(heading).toHaveText('手改后的中文译名')
    await page.reload()
    await expect(heading).toHaveText('手改后的中文译名')

    await edit.click()
    await exactButton(page, '恢复自动翻译').click()
    await expect(heading).toHaveText(automatic.zh)
    expect(writes()).toEqual([
      { method: 'PUT', path: titlePath, body: { zh: '手改后的中文译名' } },
      { method: 'DELETE', path: titlePath, body: {} },
    ])
  })
}

withScraper('#45 关闭中文书名时隐藏译名行，普通读者仍看得到已保存的译名', async ({
  page, browser, server, request, scraper,
}) => {
  const { book, call, library } = await seed(request, server)
  const volume = book('灯塔来信')
  const setTitle = { zh: '所有账号可见的译名', source: 'manual' }
  scraper.handlers.set('GET /api/display-titles', () => ({
    json: { version: 'manual', books: { [volume.id]: setTitle }, series: { [volume.seriesId]: setTitle } },
  }))
  await call('/api/v2/users', 'POST', {
    email: readerEmail, password, roles: ['PAGE_STREAMING'],
    sharedLibraries: { all: false, libraryIds: [library.id] },
  })
  const paths = ['/books/' + volume.id, '/series/' + volume.seriesId]
  await login(page, server)
  await page.goto(server.url + paths[0])
  await expect(page.getByRole('heading', { level: 1, name: setTitle.zh })).toBeVisible()
  await expect(exactButton(page, '改译名')).toBeVisible({ timeout: 3_000 })
  await call('/api/rr/v1/preferences', 'PATCH', { localizedTitles: false })
  for (const path of paths) {
    await page.goto(server.url + path)
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible()
    await expect(page.getByRole('heading', { level: 1 })).not.toHaveText(setTitle.zh)
    await expect(exactButton(page, '改译名')).toHaveCount(0)
    await expect(page.getByText('自动翻译', { exact: true })).toHaveCount(0)
  }

  const reader = await browser.newContext()
  try {
    const tab = await reader.newPage()
    await login(tab, server, readerEmail)
    for (const path of paths) {
      await tab.goto(server.url + path)
      await expect(tab.getByRole('heading', { level: 1, name: setTitle.zh })).toBeVisible()
      await expect(exactButton(tab, '改译名')).toHaveCount(0)
    }
  } finally {
    await reader.close()
  }
})

const oldGallery = 'https://e-hentai.org/g/10001/abcdef0123/'
const newGallery = 'https://e-hentai.org/g/10002/abcdef4567/'

withScraper('#46 读者可在新标签看新版，管理员改绑后刷新外站资料', async ({
  page, browser, request, server, scraper,
}) => {
  const { book, call, library } = await seed(request, server)
  const volume = book('灯塔来信')
  const detail = '/books/' + volume.id
  const upstream = '/api' + detail
  const entry = {
    matched: true, gid: 10001, token: 'abcdef0123', title: '旧版合成画廊', url: oldGallery,
  }
  let oldEntry: object = { ...entry, current_gid: 10002, current_key: 'abcdef4567' }
  const newEntry = {
    matched: true, gid: 10002, token: 'abcdef4567', title: '新版合成画廊', url: newGallery,
    fetched_at: Math.floor(Date.now() / 1000), stale: false,
  }
  let bound = false
  scraper.handlers.set('GET ' + upstream, () => ({ json: bound ? newEntry : oldEntry }))
  scraper.handlers.set('POST ' + upstream + '/bind', ({ body }) => {
    bound = typeof body.gallery === 'string' && /^(https:\/\/e-hentai\.org\/g\/)?10002\/abcdef4567\/?$/.test(body.gallery)
    return bound ? { json: newEntry } : { status: 400, json: { detail: '不是新版画廊' } }
  })
  scraper.handlers.set('POST ' + upstream + '/refresh', () => ({ json: bound ? newEntry : oldEntry }))
  await call('/api/v2/users', 'POST', {
    email: readerEmail, password, roles: ['PAGE_STREAMING'],
    sharedLibraries: { all: false, libraryIds: [library.id] },
  })

  const reader = await browser.newContext()
  try {
    const tab = await reader.newPage()
    await login(tab, server, readerEmail)
    await tab.goto(server.url + detail)
    const card = tab.locator('[data-source="ehentai"]')
    await expect(card.getByRole('link', { name: /旧版合成画廊/ })).toBeVisible()
    await expect(card.getByText('有新版', { exact: true })).toBeVisible({ timeout: 3_000 })
    const view = card.getByRole('link', { name: /看新版/ })
    await expect(view).toHaveAttribute('href', newGallery)
    await expect(view).toHaveAttribute('target', '_blank')
    await expect(exactButton(card, '换成新版')).toHaveCount(0)
  } finally {
    await reader.close()
  }

  // 当前采集器把外站原始的 current_gid/current_key 整理为 newer_version。
  oldEntry = { ...entry, newer_version: { gid: 10002, token: 'abcdef4567', url: newGallery } }
  await login(page, server)
  await page.goto(server.url + detail)
  const card = page.locator('[data-source="ehentai"]')
  await exactButton(card, '换成新版').click({ timeout: 3_000 })
  await expect(card.getByRole('link', { name: /新版合成画廊/ })).toHaveAttribute('href', newGallery)
  await expect(card.getByText('有新版', { exact: true })).toHaveCount(0)
  expect(bound, '采集器收到新版画廊地址').toBe(true)
  await page.reload()
  await expect(card.getByRole('link', { name: /新版合成画廊/ })).toHaveAttribute('href', newGallery)
})

withScraper('#46 按资料时间显示天数，过期卡可重试，缺字段的卡不显示提示', async ({
  page, request, server, scraper,
}) => {
  const { book } = await seed(request, server)
  const detail = '/books/' + book('灯塔来信').id
  const upstream = '/api' + detail
  const now = Math.floor(Date.now() / 1000)
  const entry = { matched: true, gid: 10001, token: 'abcdef0123', title: '合成外站资料', url: oldGallery }
  let refreshed = false
  const fresh = { ...entry, title: '刷新后的外站资料', fetched_at: now, stale: false }
  scraper.handlers.set('GET ' + upstream, () => ({
    json: refreshed ? fresh : { ...entry, fetched_at: now - 3 * 86400, stale: true },
  }))
  scraper.handlers.set('POST ' + upstream + '/refresh', () => {
    refreshed = true
    return { json: fresh }
  })
  scraper.handlers.set('GET ' + upstream + '/dlsite', () => ({
    json: { matched: true, workno: 'RJ123456', title: '未提供时间的资料' },
  }))
  await login(page, server)
  await page.goto(server.url + detail)
  const unavailable = page.locator('[data-source="dlsite"]')
  await expect(unavailable.getByText('未提供时间的资料')).toBeVisible()
  await expect(unavailable.getByText(/有新版|资料取于|资料可能过期/)).toHaveCount(0)
  await expect(exactButton(unavailable, '重试')).toHaveCount(0)
  const card = page.locator('[data-source="ehentai"]')
  await expect(card.getByText(/资料取于\s*3\s*天前/)).toBeVisible({ timeout: 3_000 })
  const warning = card.getByText(/资料可能过期/)
  await expect(warning).toBeVisible()
  const gold = await warning.evaluate(node => {
    const sample = document.createElement('span')
    sample.style.color = 'var(--gold)'
    node.append(sample)
    const color = getComputedStyle(sample).color
    sample.remove()
    return color
  })
  await expect(warning).toHaveCSS('color', gold)
  await exactButton(card, '重试').click()
  await expect(card.getByRole('link', { name: /刷新后的外站资料/ })).toBeVisible()
  await expect(warning).toHaveCount(0)
  await expect(exactButton(card, '重试')).toHaveCount(0)
  expect(refreshed).toBe(true)
})

for (const source of ['ehentai', 'dlsite'] as const) {
  withScraper('#47 ' + source + ' 详情原地更换搜索词、选候选、撤回绑定', async ({
    page, request, server, scraper,
  }) => {
    const { book } = await seed(request, server)
    const detail = '/books/' + book('灯塔来信').id
    const upstream = '/api' + detail + (source === 'dlsite' ? '/dlsite' : '')
    const unbind = upstream + (source === 'ehentai' ? '/binding' : '')
    const term = '用于原地重搜的新关键词'
    const unmatched = { matched: false, attempted: true, reason: 'no_results', candidates: [] }
    const data = source === 'ehentai'
      ? { gid: 10001, token: 'abcdef0123', url: oldGallery }
      : { workno: 'RJ123456', url: 'https://www.dlsite.com/maniax/work/=/product_id/RJ123456.html' }
    const candidate = { ...data, title: '新关键词命中的候选', score: 0.75 }
    let entry: unknown = unmatched
    scraper.handlers.set('GET ' + upstream, () => ({ json: entry }))
    scraper.handlers.set('POST ' + upstream + '/match', ({ body }) => {
      const titles = body.titles
      entry = Array.isArray(titles) && titles[0] === term
        ? { ...unmatched, reason: 'needs_review', candidates: [candidate] }
        : unmatched
      return { json: entry }
    })
    scraper.handlers.set('POST ' + upstream + '/bind', ({ body }) => {
      const value = source === 'ehentai' ? body.gallery : body.work
      const valid = source === 'ehentai'
        ? value === oldGallery || value === '10001/abcdef0123'
        : value === data.workno || value === data.url
      if (!valid) return { status: 400, json: { detail: '合成候选引用不匹配' } }
      entry = { ...data, matched: true, title: '已绑定的合成资料' }
      return { json: entry }
    })
    scraper.handlers.set('DELETE ' + unbind, () => {
      entry = unmatched
      return { json: entry }
    })

    await login(page, server)
    await page.goto(server.url + detail)
    const card = page.locator('[data-source="' + source + '"]')
    await expect(card.getByText(zh.extUnmatchedLabel, { exact: true })).toBeVisible()
    await card.getByRole('button', { name: /重新搜索|重新搜|重新查找/ }).click()
    const search = card.getByRole('textbox', { name: /搜索|书名|作品名/ })
      .or(card.getByPlaceholder(/换一个书名|搜索词|关键词/))
    await expect(search).toBeVisible({ timeout: 3_000 })
    await search.fill(term)
    await exactButton(card, '搜索').click()
    await expect(card.getByText(candidate.title, { exact: true })).toBeVisible()
    await card.getByRole('button', { name: /^(就是这个|绑定)$/ }).click()
    await expect(card.getByRole('link', { name: /已绑定的合成资料/ })).toBeVisible()
    await expect(page).toHaveURL(server.url + detail)
    await exactButton(page, '撤回').click({ timeout: 3_000 })
    await expect(card.getByText(zh.extUnmatchedLabel, { exact: true })).toBeVisible()
    expect(scraper.calls.filter(call => call.path === unbind && call.method === 'DELETE')).toHaveLength(1)
    await expect(page).toHaveURL(server.url + detail)
  })
}

test.describe('#31 页预览分析标记', () => {
  test.use({ serverEnv: { KOMGA_RS_ART_ENABLED: 'false' } })

  test('#31 页预览按已有分析给彩页金边并标出疑似广告，未分析页无标记', async ({
    page, request, server,
  }) => {
    const { book } = await seed(request, server)
    const volume = book('灯塔来信')
    execFileSync('python3', ['-c', `
import sqlite3, sys
with sqlite3.connect(sys.argv[1], timeout=10) as db:
    changed = db.execute("""
        UPDATE book_page
        SET is_color = CASE page_number WHEN 1 THEN 1 WHEN 2 THEN 0 END,
            is_ad_suspect = CASE page_number WHEN 1 THEN 0 WHEN 2 THEN 1 END
        WHERE book_id = ? AND page_number IN (1, 2, 3)
    """, (sys.argv[2],))
    assert changed.rowcount == 3, changed.rowcount
`, server.dbPath, volume.id])
    await login(page, server)
    await page.goto(server.url + '/books/' + volume.id)
    const preview = page.locator('section').filter({ has: page.getByRole('heading', { name: zh.previewPages, exact: true }) })
    function previewPage(number: number) {
      return preview.locator('.page-card').filter({
        has: page.getByRole('link', { name: zh.pageLabel.replace('{page}', String(number)), exact: true }),
      })
    }
    const color = previewPage(1)
    const advertisement = previewPage(2)
    const unknown = previewPage(3)
    for (const card of [color, advertisement, unknown]) await expect(card).toBeVisible()
    function hasGoldBorder(card: Locator) {
      return card.evaluate(node => {
        const sample = document.createElement('span')
        sample.style.color = 'var(--gold)'
        node.append(sample)
        const gold = getComputedStyle(sample).color
        sample.remove()
        return [node, ...node.querySelectorAll('*')].some(element => {
          const style = getComputedStyle(element)
          return style.borderTopColor === gold && parseFloat(style.borderTopWidth) > 0
        })
      })
    }
    await expect.soft.poll(() => hasGoldBorder(color), { timeout: 3_000 }).toBe(true)
    await expect.soft(advertisement.getByText('疑似广告', { exact: false })).toBeVisible({ timeout: 3_000 })
    await expect(unknown.getByText(/彩页|疑似广告/)).toHaveCount(0)
    expect(await hasGoldBorder(unknown)).toBe(false)
  })
})

for (const kind of ['series', 'books'] as const) {
  test('#38 ' + (kind === 'series' ? '系列' : '单本') + '书墙一次撤销本批所有隐藏成功项', async ({
    page, request, server,
  }) => {
    const { call, library, book } = await seed(request, server)
    const volumes = ['灯塔来信', '受限测试原名', '只有一页'].map(book)
    const ids = volumes.map(volume => kind === 'series' ? volume.seriesId : volume.id)
    expect(new Set(ids).size).toBe(3)
    const [first, second, rejected] = ids
    const state = (id: string) => '/api/rr/v1/' + kind + '/' + id + '/state'
    const restored: string[] = []
    page.on('request', req => {
      if (req.method() !== 'PATCH' || !ids.some(id => req.url() === server.url + state(id))) return
      if (req.postDataJSON().hidden === false) restored.push(new URL(req.url()).pathname)
    })
    // 只注入一条失败，成功隐藏和撤销仍由真实的个人状态接口处理。
    await page.route(server.url + state(rejected), route => route.request().method() === 'PATCH'
      ? route.fulfill({ status: 503, json: { detail: '合成夹具拒绝隐藏' } })
      : route.continue())

    await login(page, server)
    await page.goto(server.url + '/libraries/' + library.id + (kind === 'books' ? '/books' : ''))
    const cover = (id: string) => page.locator(`a[href="/${kind}/${id}"]`)
    for (const id of ids) await expect(cover(id)).toBeVisible()
    await exactButton(page, zh.triageEdit).click()
    if (kind === 'series') {
      await exactButton(page, zh.bulkSelectPage).click()
    } else {
      for (const volume of volumes) {
        await exactButton(page, zh.bulkSelectItem.replace('{title}', volume.metadata.title)).click()
      }
    }
    const actions = page.getByTestId(kind === 'series' ? 'shelf-selbar' : 'books-selbar')
    await exactButton(actions, zh.bulkHideAction).click()
    for (const id of [first, second]) {
      await expect.poll(() => call(state(id))).toMatchObject({ hidden: true })
      await expect(cover(id)).toHaveCount(0)
    }
    await expect(cover(rejected)).toBeVisible()
    expect(await call(state(rejected))).toMatchObject({ hidden: false })

    await exactButton(page, zh.triageUndoHide).click({ timeout: 3_000 })
    for (const id of [first, second]) {
      await expect.poll(() => call(state(id))).toMatchObject({ hidden: false })
      await expect(cover(id)).toBeVisible()
    }
    expect(restored.sort()).toEqual([state(first), state(second)].sort())
  })
}

test('#39 不想看按隐藏时间跨类型倒序，常驻找回可直接恢复', async ({ page, request, server }) => {
  const { call, library, book } = await seed(request, server)
  const older = book('灯塔来信').seriesId
  const newer = book('只有一页').id
  const seriesState = '/api/rr/v1/series/' + older + '/state'
  const bookState = '/api/rr/v1/books/' + newer + '/state'
  await call(seriesState, 'PATCH', { hidden: true })
  await call(bookState, 'PATCH', { hidden: true })
  execFileSync('python3', ['-c', `
import sqlite3, sys
with sqlite3.connect(sys.argv[1], timeout=10) as db:
    assert db.execute("UPDATE user_series_state SET updated_at='2026-01-01T00:00:00.000Z' WHERE series_id=?", (sys.argv[2],)).rowcount == 1
    assert db.execute("UPDATE user_book_state SET updated_at='2026-01-02T00:00:00.000Z' WHERE book_id=?", (sys.argv[3],)).rowcount == 1
`, server.dbPath, older, newer])
  await login(page, server)
  await page.goto(server.url + '/hidden?library=' + library.id)
  const cards = page.locator('.list-grid .list-cell')
  await expect(cards).toHaveCount(2)
  await expect.soft(cards.locator('strong')).toHaveText(['只有一页', '海风来信'], { timeout: 3_000 })
  const selected = cards.filter({ has: page.getByText('只有一页', { exact: true }) })
  await selected.getByRole('button', { name: /找回/ }).click({ timeout: 3_000 })
  await expect(selected).toHaveCount(0)
  expect(await call(bookState)).toMatchObject({ hidden: false })
  expect(await call(seriesState)).toMatchObject({ hidden: true })
  await expect(cards.getByRole('button', { name: /找回/ })).toBeVisible()
})

test('#39 想读清单点书封直接进入阅读器', async ({ page, request, server }) => {
  const { call, library, book } = await seed(request, server)
  const volume = book('灯塔来信')
  await call('/api/rr/v1/books/' + volume.id + '/state', 'PATCH', { want: true })
  await login(page, server)
  await page.goto(server.url + '/hidden?library=' + library.id)
  await exactButton(page, zh.triageWantCount.replace('{count}', '1')).click()
  await page.locator('.list-grid .list-cell').filter({
    has: page.getByText(volume.metadata.title, { exact: true }),
  }).locator('img').click()
  await expect(page).toHaveURL(url => url.pathname === '/books/' + volume.id + '/read', { timeout: 3_000 })
})

test('#36 新到筛完首组后换一组，出现尚未处理的新书', async ({ page, request, server }) => {
  const { call, library } = await seed(request, server, { extraBooks: 20 })
  const path = '/api/rr/v1/search?sort=createdDate&want=false&size=24&libraryId=' + library.id
  const result = await call<{ content: { id: string }[]; totalElements: number }>(path)
  expect(result.totalElements).toBe(25)
  const last = await call<{ content: { id: string }[] }>(path + '&page=1')
  await login(page, server)
  await page.goto(server.url + '/sieve?library=' + library.id)
  const card = page.getByTestId('sieve-card')
  const reject = exactButton(page.locator('.sieve .actions'), zh.hidden)
  await expect(exactButton(page, zh.newArrivals)).toHaveAttribute('aria-pressed', 'true')
  for (const { id } of result.content) {
    await expect(card).toHaveAttribute('data-book-id', id)
    await reject.click()
  }
  await expect(page.getByText(zh.triageFinished, { exact: true })).toBeVisible()
  await exactButton(page, '换一组').click({ timeout: 3_000 })
  await expect(card).toHaveAttribute('data-book-id', last.content[0].id)
  const state = '/api/rr/v1/books/' + last.content[0].id + '/state'
  await exactButton(page.locator('.sieve .actions'), zh.want).click()
  await expect.poll(() => call(state)).toMatchObject({ want: true, hidden: false })
})

test('#37 单本筛书卡标出作者与页数', async ({ page, request, server }) => {
  const { library, books } = await seed(request, server)
  await login(page, server)
  await page.goto(server.url + '/sieve?library=' + library.id)
  const card = page.getByTestId('sieve-card')
  await expect(card).toBeVisible()
  const id = await card.getAttribute('data-book-id')
  const volume = books.find(row => row.id === id)
  if (!volume) throw new Error('筛书卡未取自合成书库')
  const info = page.locator('.sieve .card-info')
  await expect(info).toContainText(volume.metadata.title)
  await expect.soft(info).toContainText('合成作者', { timeout: 3_000 })
  await expect(info).toContainText(new RegExp('\\b' + volume.media.pagesCount + '\\s*页'), { timeout: 3_000 })
})

test('#37 同样位移的短慢划回弹，短快划记入想读', async ({ page, request, server, context }) => {
  const { library, call } = await seed(request, server)
  await login(page, server)
  await page.goto(server.url + '/sieve?library=' + library.id)
  const card = page.getByTestId('sieve-card')
  await expect(card).toBeVisible()
  const id = await card.getAttribute('data-book-id')
  if (!id) throw new Error('筛书卡缺少单本 ID')
  const path = '/api/rr/v1/books/' + id + '/state'
  const input = await context.newCDPSession(page)
  try {
    await card.scrollIntoViewIfNeeded()
    const box = await card.boundingBox()
    if (!box) throw new Error('筛书卡未显示')
    const x = Math.round(box.x + box.width / 2)
    const y = Math.round(box.y + box.height / 2)
    // 使用 Chromium 输入事件真实触发指针捕获，两个手势都只有 36 px。
    async function swipe(segmentSeconds: number) {
      const start = await page.evaluate(() => (performance.timeOrigin + performance.now()) / 1000)
      await input.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y })
      await input.send('Input.dispatchMouseEvent', {
        type: 'mousePressed', x, y, button: 'left', buttons: 1, clickCount: 1, timestamp: start,
      })
      for (const step of [1, 2, 3]) {
        await input.send('Input.dispatchMouseEvent', {
          type: 'mouseMoved', x: x + step * 12, y, buttons: 1, timestamp: start + step * segmentSeconds,
        })
      }
      await input.send('Input.dispatchMouseEvent', {
        type: 'mouseReleased', x: x + 36, y, button: 'left', buttons: 0, clickCount: 1,
        timestamp: start + 4 * segmentSeconds,
      })
    }
    await swipe(0.15)
    await expect(card).toHaveAttribute('data-book-id', id)
    expect(await call(path)).toMatchObject({ want: false, hidden: false })
    await swipe(0.01)
    await expect.poll(() => call(path), { timeout: 3_000 }).toMatchObject({ want: true, hidden: false })
    await expect(card).not.toHaveAttribute('data-book-id', id)
  } finally {
    await input.detach()
  }
})

test('#54 书库扫描抽屉回填并保存目录排除规则与强制检查修改时间', async ({
  page, request, server,
}) => {
  const { call, library } = await seed(request, server)
  const path = '/api/v1/libraries/' + library.id
  const previous = 'p2c-old-exclusion'
  const added = 'p2c-new-exclusion'
  await call(path, 'PATCH', { scanDirectoryExclusions: [previous], scanForceModifiedTime: true })
  expect(await call<Library>(path)).toMatchObject({ scanDirectoryExclusions: [previous], scanForceModifiedTime: true })
  await login(page, server)
  await page.goto(server.url + '/admin/libraries')
  const dialog = page.getByRole('dialog')
  async function openScan() {
    await exactButton(page, libraryName).click()
    await exactButton(dialog, zh.adminScan).click()
  }
  await openScan()
  const exclusions = dialog.getByRole('textbox', { name: /目录排除规则|目录排除/ })
  const force = dialog.getByRole('checkbox', { name: /强制检查修改时间|强制检查目录修改时间/ })
  await expect.soft(force).toBeChecked({ timeout: 3_000 })
  await expect(exclusions).toBeVisible({ timeout: 3_000 })
  // 旧端是可输入的规则列表，抽屉也可用文本框编辑同样的数据。
  if (await exclusions.inputValue()) {
    await expect(exclusions).toHaveValue(previous)
    await exclusions.fill(added)
  } else {
    await expect(dialog.getByText(previous, { exact: true })).toBeVisible()
    await exclusions.fill(added)
    await exclusions.press('Enter')
  }
  const after = await dialog.getByText(previous, { exact: true }).isVisible() ? [added, previous] : [added]
  await force.uncheck()
  await exactButton(dialog, zh.adminSaveAndScan).click()
  await expect(dialog).toHaveCount(0)
  await expect.poll(async () => (await call<Library>(path)).scanDirectoryExclusions.slice().sort()).toEqual(after)
  expect(await call<Library>(path)).toMatchObject({ scanForceModifiedTime: false })
  await page.reload()
  await openScan()
  await expect(force).not.toBeChecked()
  await expect(exclusions).toBeVisible()
  if (await exclusions.inputValue()) await expect(exclusions).toHaveValue(added)
  else await expect(dialog.getByText(added, { exact: true })).toBeVisible()
})
