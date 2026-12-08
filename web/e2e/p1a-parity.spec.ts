import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { dirname, join } from 'node:path'
import type { Book } from '../src/api/books'
import { zh } from '../src/i18n/zh'
import { repo, test } from './server'

const email = 'p1a-fixture@example.test'
const password = 'Fixture-only-password-42'
const libraryName = 'P1a 合成书库'
const preferencesPath = '/api/rr/v1/preferences'

async function seed(request: APIRequestContext, server: { url: string; shelf: string }) {
  const claim = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': email, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(email + ':' + password).toString('base64') }
  async function call<T = void>(path: string, method = 'GET', data?: object): Promise<T> {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), path + ': ' + response.status()).toBe(true)
    return response.status() === 204 ? undefined as T : response.json()
  }

  const root = join(dirname(server.shelf), 'p1a')
  execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root])
  const library = await call<{ id: string }>('/api/v1/libraries', 'POST', { name: libraryName, root })
  let books: Book[] = []
  await expect.poll(async () => {
    const data = await call<{ content: Book[] }>('/api/v1/books?size=40&media_status=READY')
    books = data.content
    return books.map(book => book.metadata.title)
  }, { timeout: 20_000 }).toEqual(expect.arrayContaining(['潮汐手札', '灯塔来信']))
  const comic = books.find(book => book.metadata.title === '潮汐手札')!
  const other = books.find(book => book.metadata.title === '灯塔来信')!
  return { call, comic, other, library }
}

function button(page: Page, name: string) {
  return page.getByRole('button', { name, exact: true })
}

async function login(page: Page, url: string) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: zh.email, exact: true }).fill(email)
  await page.getByLabel(zh.password, { exact: true }).fill(password)
  await button(page, zh.loginTitle).click()
  await expect(page).toHaveURL(url + '/')
}

async function openReader(page: Page, url: string, comic: Book, number: number) {
  await page.goto(`${url}/books/${comic.id}/read?page=${number}`)
  await expect(page.locator(`.reader-image[data-page="${number}"][data-state="ready"] img`)).toBeVisible()
  return page.locator('.comic-reader')
}

test('#4 系列默认方向可临时覆盖，退出重开恢复且不写偏好', async ({ page, server, request }) => {
  const { comic, call } = await seed(request, server)
  const seriesPath = '/api/v1/series/' + comic.seriesId
  const saved = { comicReader: { direction: 'ltr' } }
  await call(preferencesPath, 'PATCH', saved)
  await call(seriesPath + '/metadata', 'PATCH', { readingDirection: 'RIGHT_TO_LEFT', readingDirectionLock: true })
  await login(page, server.url)
  const stage = await openReader(page, server.url, comic, 3)
  await expect(stage).toHaveAttribute('data-direction', 'rtl')
  const writes: string[] = []
  page.on('request', req => {
    const { pathname } = new URL(req.url())
    if (req.method() === 'PATCH' && [preferencesPath, seriesPath + '/metadata'].includes(pathname)) writes.push(pathname)
  })
  await button(page, zh.readerSettings).click()
  const direction = page.getByRole('combobox', { name: zh.readerDirection, exact: true })
  await expect(direction).toBeEnabled()
  await direction.selectOption('vertical')
  await button(page, zh.readerClose).click()
  await expect(stage).toHaveAttribute('data-direction', 'vertical')
  await page.keyboard.press('ArrowDown')
  await expect(stage).toHaveAttribute('data-current', '4')

  await button(page, zh.readerBack).click()
  await expect(page).toHaveURL(server.url + '/books/' + comic.id)
  await openReader(page, server.url, comic, 3)
  await expect(stage).toHaveAttribute('data-direction', 'rtl')
  expect(await call(preferencesPath)).toMatchObject(saved)
  expect(await call(seriesPath)).toMatchObject({ metadata: { readingDirection: 'RIGHT_TO_LEFT' } })
  expect(writes).toEqual([])
})

test('#4 长条开关返回进长条前的系列右翻方向', async ({ page, server, request }, info) => {
  test.skip(!!info.project.use.hasTouch, '手机工具栏没有长条按钮')
  const { comic, call } = await seed(request, server)
  await call('/api/v1/series/' + comic.seriesId + '/metadata', 'PATCH', { readingDirection: 'RIGHT_TO_LEFT' })
  await login(page, server.url)
  const stage = await openReader(page, server.url, comic, 3)
  await expect(stage).toHaveAttribute('data-direction', 'rtl')
  await button(page, zh.readerStrip).click()
  await expect(stage).toHaveAttribute('data-direction', 'strip')
  await button(page, zh.readerStrip).click()
  await expect(stage).toHaveAttribute('data-direction', 'rtl')
})

test('#9 竖屏自动单页，横屏恢复双页并保留封面和宽页规则', async ({ page, server, request }) => {
  const { comic, call } = await seed(request, server)
  await call(preferencesPath, 'PATCH', { comicReader: { direction: 'ltr', layout: 'spread' } })
  await page.setViewportSize({ width: 1440, height: 900 })
  await login(page, server.url)
  const stage = await openReader(page, server.url, comic, 1)
  const visible = stage.locator('.reader-image:not(.reader-preload)')
  const show = (numbers: string[]) => expect.poll(() =>
    visible.evaluateAll(images => images.map(image => image.getAttribute('data-page')))).toEqual(numbers)
  await show(['1'])
  await button(page, zh.readerNextPage).click()
  await show(['2'])
  await button(page, zh.readerNextPage).click()
  await show(['3', '4'])

  await page.setViewportSize({ width: 800, height: 1000 })
  await show(['3'])
  await page.setViewportSize({ width: 1440, height: 900 })
  await show(['3', '4'])
})

for (const input of ['点按', '方向键'] as const) {
  test(`#11 长条${input}向下和向上各滚约一屏`, async ({ page, server, request }) => {
    const { comic, call } = await seed(request, server)
    await call(preferencesPath, 'PATCH', { comicReader: { direction: 'strip', stripZoom: 'width' } })
    const viewport = { width: 1000, height: 800 }
    await page.setViewportSize(viewport)
    await login(page, server.url)
    const stage = await openReader(page, server.url, comic, 3)
    const strip = stage.locator('.reader-strip')
    const chrome = button(page, zh.readerSettings)
    const pageImage = strip.locator('.reader-image[data-page="3"]')
    expect((await pageImage.boundingBox())!.height).toBeGreaterThan(viewport.height * 1.5)
    const scrollTop = () => strip.evaluate(element => Math.round(element.scrollTop))
    const center = () => page.mouse.click(viewport.width / 2, viewport.height / 2)
    async function scrollOneScreen(start: number, action: () => Promise<void>, sign: number) {
      let last = start
      await action()
      // 取滚动结束后的位置，避免长距离动画途中刚好经过一屏时通过。
      await expect.poll(async () => {
        const current = await scrollTop()
        const stable = current !== start && current === last
        last = current
        return stable
      }, { intervals: [100, 200], message: '长条应滚动并停住' }).toBe(true)
      const percentage = Math.round(sign * (last - start) / viewport.height * 100)
      expect(percentage, '滚动距离占视口高度的百分比').toBeGreaterThanOrEqual(80)
      expect(percentage, '滚动距离占视口高度的百分比').toBeLessThanOrEqual(110)
      return last
    }
    await center()
    await expect(chrome).toBeHidden()
    const down = await scrollOneScreen(await scrollTop(), () => input === '点按'
      ? page.mouse.click(viewport.width / 2, viewport.height * .85)
      : page.keyboard.press('ArrowDown'), 1)
    await expect(chrome).toBeHidden()

    await scrollOneScreen(down, () => input === '点按'
      ? page.mouse.click(viewport.width / 2, viewport.height * .15)
      : page.keyboard.press('ArrowUp'), -1)
    await expect(chrome).toBeHidden()
    await center()
    await expect(chrome).toBeVisible()
  })
}

test('#12 P 调两侧留白、N 调页间距，分别提示新值并更新帮助', async ({ page, server, request }) => {
  const { comic, call } = await seed(request, server)
  await call(preferencesPath, 'PATCH', { comicReader: { direction: 'strip', margin: 0, gap: 5 } })
  await login(page, server.url)
  const stage = await openReader(page, server.url, comic, 3)
  const strip = stage.locator('.reader-strip')
  const spacing = () => strip.evaluate(element => {
    const css = getComputedStyle(element)
    return { margin: Number.parseFloat(css.paddingInlineStart), gap: Number.parseFloat(css.rowGap) }
  })
  const initial = await spacing()
  expect(initial).toEqual({ margin: 0, gap: 5 })

  await page.keyboard.press('p')
  await expect.poll(async () => (await spacing()).margin).toBeGreaterThan(initial.margin)
  const afterP = await spacing()
  expect(afterP.gap).toBe(initial.gap)
  const toast = stage.getByRole('status').filter({ hasText: zh.readerMargin })
  await expect.soft(toast).toHaveText(/两侧留白.*\d+\s*%/)

  await page.keyboard.press('n')
  await expect.soft.poll(async () => (await spacing()).gap).not.toBe(initial.gap)
  expect.soft((await spacing()).margin).toBe(afterP.margin)
  await expect.soft(stage.getByRole('status').filter({ hasText: zh.readerGap })).toHaveText(/页间距.*\d+\s*px/i)
  await button(page, zh.readerHelp).click()
  const help = page.getByRole('dialog')
  await expect.soft(help).toContainText(/\bP\s*(?:键|[:：·—-])?\s*(?:调整?|切换)?\s*两侧留白/i)
  await expect.soft(help).toContainText(/\bN\s*(?:键|[:：·—-])?\s*(?:调整?|切换)?\s*页间距/i)
})

test('#52 下载原页的文件名包含安全书名和三位页码', async ({ page, server, request }) => {
  const { comic, call } = await seed(request, server)
  await call('/api/v1/books/' + comic.id + '/metadata', 'PATCH', { title: '潮汐:手札/试读?', titleLock: true })
  await login(page, server.url)
  await openReader(page, server.url, comic, 12)
  await expect(page.getByRole('heading', { name: '潮汐:手札/试读?' })).toBeVisible()
  await button(page, zh.readerManage).click()
  const downloaded = page.waitForEvent('download')
  await button(page, zh.readerDownload).click()
  const filename = (await downloaded).suggestedFilename()
  expect(filename).toMatch(/^潮汐.*手札.*试读.* - p012\.png$/)
  expect(filename).not.toMatch(/[<>:"/\\|?*]/)
})

async function setTabVisibility(page: Page, visible: boolean) {
  // 有头和无头 Chrome 对背景标签页的渲染策略不同，固定事件及其可见状态。
  await page.evaluate(isVisible => {
    Object.defineProperties(document, {
      hidden: { configurable: true, value: !isVisible },
      visibilityState: { configurable: true, value: isVisible ? 'visible' : 'hidden' },
    })
    document.dispatchEvent(new Event('visibilitychange'))
  }, visible)
}

test('#53 切回阅读标签页刷新另一标签页修改后的当前页收藏', async ({ page, server, request }) => {
  const { comic } = await seed(request, server)
  await login(page, server.url)
  await openReader(page, server.url, comic, 3)
  await expect(button(page, zh.readerPin)).toBeEnabled()
  await setTabVisibility(page, false)

  const second = await page.context().newPage()
  await openReader(second, server.url, comic, 3)
  await button(second, zh.readerPin).click()
  await expect(button(second, zh.readerUnpin)).toBeEnabled()
  await expect(button(page, zh.readerPin)).toBeEnabled()
  await setTabVisibility(page, true)
  await expect(button(page, zh.readerUnpin)).toBeEnabled()

  await setTabVisibility(page, false)
  await button(second, zh.readerUnpin).click()
  await expect(button(second, zh.readerPin)).toBeEnabled()
  await setTabVisibility(page, true)
  await expect(button(page, zh.readerPin)).toBeEnabled()
})

test('#1 旧书库概览分类详情链接落到对应书库', async ({ page, server, request }) => {
  const { library } = await seed(request, server)
  await login(page, server.url)
  await page.goto(`${server.url}/libraries/${library.id}/overview/recently_added_books`)
  await expect(page.getByRole('heading', { level: 1, name: libraryName, exact: true })).toBeVisible()
  expect(new URL(page.url()).pathname.split('/').slice(0, 3)).toEqual(['', 'libraries', library.id])
})

test('#26 旧 language:Japanese 按语言标签命中单本', async ({ page, server, request }) => {
  const { comic, other, call } = await seed(request, server)
  await call('/api/v1/books/' + comic.id + '/metadata', 'PATCH', { tags: ['language:Japanese'], tagsLock: true })
  await call('/api/v1/books/' + other.id + '/metadata', 'PATCH', { tags: ['language:English'], tagsLock: true })
  await login(page, server.url)
  const search = (q: string) => page.goto(server.url + '/search?' + new URLSearchParams({ q }))
  const books = page.getByRole('region', { name: zh.searchBooksGroup, exact: true })
  const match = books.getByRole('link', { name: new RegExp(comic.metadata.title) })
  const nonMatch = books.getByRole('link', { name: new RegExp(other.metadata.title) })
  await search('tag:"language:Japanese"')
  await expect(match).toHaveAttribute('href', new RegExp('^/books/' + comic.id + '(\\?|$)'))
  await expect(nonMatch).toHaveCount(0)

  await search('language:Japanese')
  await expect(match).toHaveAttribute('href', new RegExp('^/books/' + comic.id + '(\\?|$)'))
  await expect(nonMatch).toHaveCount(0)
})

test('#26 搜索系列请求失败可在原地重试并恢复结果', async ({ page, server, request }) => {
  const { comic } = await seed(request, server)
  await login(page, server.url)
  const seriesSearch = (url: URL) => url.origin === server.url && url.pathname === '/api/v1/series/list'
  await page.route(seriesSearch, route => route.fulfill({
    status: 503, json: { status: 503, message: '合成的搜索系列接口故障' },
  }), { times: 1 })
  const failed = page.waitForResponse(response => seriesSearch(new URL(response.url()))
    && response.request().method() === 'POST' && response.status() === 503)
  const url = server.url + '/search?' + new URLSearchParams({ q: comic.metadata.title })
  await page.goto(url)
  await failed
  const retry = page.locator('article.find-read').getByRole('button', { name: '重试', exact: true })
  await expect(retry).toBeVisible()

  let reloads = 0
  page.on('request', req => { if (req.isNavigationRequest() && req.frame() === page.mainFrame()) reloads++ })
  const recovered = page.waitForResponse(response => seriesSearch(new URL(response.url()))
    && response.request().method() === 'POST' && response.ok())
  await retry.click()
  await recovered
  await expect(page.getByRole('region', { name: zh.searchSeriesGroup, exact: true })
    .locator(`a[href="/series/${comic.seriesId}"]`)).toBeVisible()
  await expect(page.getByRole('region', { name: zh.searchBooksGroup, exact: true })
    .locator(`a[href^="/books/${comic.id}"]`)).toBeVisible()
  await expect(retry).toBeHidden()
  await expect(page).toHaveURL(url)
  expect(reloads).toBe(0)
})

test('#63 未知地址显示找不到页面及可用的回首页入口', async ({ page, server, request }) => {
  const { library } = await seed(request, server)
  await login(page, server.url)
  await page.goto(`${server.url}/libraries/${library.id}/series`)
  await expect(page).toHaveURL(`${server.url}/libraries/${library.id}`)

  const missing = server.url + '/p1a-unknown/path'
  await page.goto(missing)
  await expect(page.getByText('找不到这个页面', { exact: true })).toBeVisible()
  await expect(page).toHaveURL(missing)
  const home = page.getByRole('link', { name: /^(返回|回到|回)首页$/ })
    .or(page.getByRole('button', { name: /^(返回|回到|回)首页$/ }))
  await home.click()
  await expect(page).toHaveURL(server.url + '/')
  await expect(page.getByRole('heading', { level: 1, name: zh.today, exact: true })).toBeVisible()
})
