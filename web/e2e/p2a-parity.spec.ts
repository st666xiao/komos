import { errors, expect, type APIRequestContext, type Locator, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { writeFile } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import type { Book } from '../src/api/books'
import type { RawWebPubManifest } from '../src/lib/epub'
import { zh } from '../src/i18n/zh'
import { repo, test } from './server'

type Server = { url: string; shelf: string }
type BookPage = { content: Book[] }

const email = 'p2a-fixture@example.test'
const password = 'Fixture-only-password-42'
const preferences = '/api/rr/v1/preferences'
const desktop = { width: 1440, height: 900 }
const mobile = { width: 390, height: 844 }
const activeEpubFrame = '.epub-stage iframe:not([aria-hidden="true"])'

function button(scope: Page | Locator, name: string) {
  return scope.getByRole('button', { name, exact: true })
}

async function claim(request: APIRequestContext, server: Server) {
  const response = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': email, 'X-Komga-Password': password },
  })
  expect(response.ok(), '认领合成实例').toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(email + ':' + password).toString('base64') }
  return async function call<T = void>(path: string, method = 'GET', data?: object): Promise<T> {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), method + ' ' + path + ' → ' + response.status()).toBe(true)
    const body = await response.text()
    return (body ? JSON.parse(body) : undefined) as T
  }
}

async function login(page: Page, server: Server) {
  await page.goto(server.url + '/login')
  await page.getByLabel(zh.email, { exact: true }).fill(email)
  await page.getByLabel(zh.password, { exact: true }).fill(password)
  await button(page, zh.loginTitle).click()
  await expect(page).toHaveURL(server.url + '/')
}

async function seed(request: APIRequestContext, server: Server, kind: 'comics' | 'broken-comics' | 'epub' | 'rtl-epub') {
  const call = await claim(request, server)
  const root = join(dirname(server.shelf), 'p2a-' + kind)
  const comics = kind === 'comics' || kind === 'broken-comics'
  const broken = kind === 'broken-comics'
  if (comics) {
    execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root])
    if (broken) {
      await writeFile(join(root, '海风来信', '04 坏卷.cbz'),
        Buffer.concat([Buffer.from('504b0304', 'hex'), Buffer.from('Deliberately broken ZIP')]))
      await writeFile(join(root, '海风来信', '05 不支持.cbz'), 'this is definitely not a zip\x00\x01')
    }
  } else if (kind === 'epub') {
    execFileSync('python3', [join(repo, 'web/e2e/generate-epub.py'), root])
  } else {
    // 保持中文和明确的横排 CSS，只将 spine 的翻页方向设为 RTL。
    execFileSync('python3', ['-c', `
from pathlib import Path
from runpy import run_path
import sys

epub = run_path(sys.argv[1])
folder = Path(sys.argv[2]) / "HorizontalRtl"
folder.mkdir(parents=True)
epub["write_epub"](folder / "HorizontalRtl.epub", title="横排右翻手札", direction="rtl", chapters=[
    {"id": "ch0", "title": "横排序章", "body":
        '<div style="writing-mode: horizontal-tb">' + epub["para"]("灯塔海面始终平静。", 100) + '</div>'},
    {"id": "ch1", "title": "横排第二章", "body": epub["para"]("港口的船已经归来。", 30)},
])
`, join(repo, 'web/e2e/generate-epub.py'), root])
  }

  const library = await call<{ id: string }>('/api/v1/libraries', 'POST', { name: 'P2a 合成书库', root })
  const list = () => call<BookPage>('/api/v1/books?size=20&deleted=false&library_id=' + library.id)
  const ready = Array<string>(comics ? 4 : kind === 'epub' ? 2 : 1).fill('READY')
  const statuses = broken ? ['ERROR', ...ready, 'UNSUPPORTED'] : ready
  await expect.poll(async () => (await list()).content.map(book => book.media.status).sort(), { timeout: 20_000 })
    .toEqual(statuses)
  const { content } = await list()
  return {
    call,
    byTitle(title: string) {
      const book = content.find(row => row.metadata.title === title)
      if (!book) throw new Error('缺少合成书籍 ' + title)
      return book
    },
    byStatus(status: 'ERROR' | 'UNSUPPORTED') {
      const book = content.find(row => row.media.status === status)
      if (!book) throw new Error('缺少合成卷册 ' + status)
      return book
    },
  }
}

async function moveComic(page: Page, direction: 'next' | 'previous') {
  await button(page, zh.readerManage).click()
  await button(page, direction === 'next' ? zh.readerNextBook : zh.readerPreviousBook).click()
}

async function expectComicPage(page: Page, number: number) {
  await expect(page.locator('.comic-reader')).toHaveAttribute('data-current', String(number))
  await expect(page.locator('.reader-image:not(.reader-preload)[data-page="' + number + '"][data-state="ready"] img')).toBeVisible()
}

test('#6 换卷后浏览器后退回原卷原页，前进和关闭仍有效', async ({ page, request, server }) => {
  const { call, byTitle } = await seed(request, server, 'comics')
  const original = byTitle('潮汐手札')
  const next = byTitle('远海回声')
  await call(preferences, 'PATCH', { comicReader: { direction: 'ltr', layout: 'single' } })
  await login(page, server)
  const source = server.url + '/books/' + original.id
  await page.goto(source)
  await page.getByRole('link', { name: zh.startReading, exact: true }).click()
  await expectComicPage(page, 1)
  await button(page, zh.readerNextPage).click()
  await expectComicPage(page, 2)
  const originalUrl = source + '/read?page=2'
  await expect(page).toHaveURL(originalUrl)

  await moveComic(page, 'next')
  const nextUrl = server.url + '/books/' + next.id + '/read?page=1'
  await expect(page).toHaveURL(nextUrl)
  await expectComicPage(page, 1)
  await page.goBack()
  await expect(page).toHaveURL(originalUrl)
  await expectComicPage(page, 2)
  await page.goForward()
  await expect(page).toHaveURL(nextUrl)
  await expectComicPage(page, 1)
  await button(page, zh.readerBack).click()
  await expect(page).toHaveURL(source)
})

test('#6 按书单顺序前后换卷均跳过不可读卷', async ({ page, request, server }) => {
  const { call, byTitle, byStatus } = await seed(request, server, 'broken-comics')
  const first = byTitle('远海回声')
  const last = byTitle('灯塔来信')
  // 反着排，排除回退到系列顺序也能通过的情况。
  const bookIds = [first.id, byStatus('ERROR').id, byStatus('UNSUPPORTED').id, last.id]
  const list = await call<{ id: string; bookIds: string[] }>('/api/v1/readlists', 'POST', {
    name: 'P2a 跳过坏卷', ordered: true, bookIds,
  })
  expect(list.bookIds).toEqual(bookIds)
  await login(page, server)
  await page.goto(server.url + '/readlists/' + list.id)
  await page.locator('.toc-link[href="/books/' + first.id + '"]').click()
  const source = server.url + '/books/' + first.id
  await expect(page).toHaveURL(source)
  await page.getByRole('link', { name: zh.startReading, exact: true }).click()
  await expect(page).toHaveURL(url => url.pathname === '/books/' + first.id + '/read'
    && url.searchParams.get('context') === 'readlist:' + list.id)
  await expectComicPage(page, 1)

  await moveComic(page, 'next')
  await expect(page).toHaveURL(url => url.pathname === '/books/' + last.id + '/read'
    && url.searchParams.get('context') === 'readlist:' + list.id)
  await expectComicPage(page, 1)
  await moveComic(page, 'previous')
  await expect(page).toHaveURL(url => url.pathname === '/books/' + first.id + '/read'
    && url.searchParams.get('context') === 'readlist:' + list.id)
  await expectComicPage(page, 1)
})

async function openEpub(page: Page, server: Server, book: Book) {
  await page.goto(server.url + '/books/' + book.id + '/read/epub')
  const reader = page.locator('.epub-reader')
  await expect(reader).toHaveAttribute('data-ready', 'true', { timeout: 12_000 })
  await expect(page.frameLocator(activeEpubFrame).first().locator('body')).toBeVisible()
  return reader
}

function epubProgress(reader: Locator) {
  return async () => Number(await reader.getAttribute('data-progression'))
}

for (const vertical of ['auto', 'off'] as const) {
  test('#17 横排 RTL EPUB 保持分页且向左前进（竖排偏好 ' + vertical + '）', async ({ page, request, server }) => {
    const { call, byTitle } = await seed(request, server, 'rtl-epub')
    const book = byTitle('横排右翻手札')
    const manifest = await call<RawWebPubManifest>('/api/v1/books/' + book.id + '/manifest/epub')
    expect(manifest.metadata.readingProgression).toBe('rtl')
    await call(preferences, 'PATCH', { epubReader: { vertical, columns: 'single', flow: 'paginated' } })
    await page.setViewportSize(desktop)
    await login(page, server)
    const reader = await openEpub(page, server, book)
    await expect(reader).toHaveAttribute('data-vertical', 'false')
    await expect(reader).toHaveAttribute('data-flow', 'paginated')
    await expect(page.frameLocator(activeEpubFrame).first().locator('p').first()).toHaveCSS('writing-mode', 'horizontal-tb')

    const progression = epubProgress(reader)
    const start = await progression()
    await page.keyboard.press('ArrowLeft')
    await expect.poll(progression, { message: '左方向键应在当前章向前翻页' }).toBeGreaterThan(start)
    await expect(reader).toHaveAttribute('data-href', 'OPS/ch0.xhtml')
    const next = await progression()
    await page.keyboard.press('ArrowRight')
    await expect.poll(progression, { message: '右方向键应回到前一页' }).toBeLessThan(next)
    const beforeTap = await progression()
    await tapEpub(page, .2)
    await expect.poll(progression, { message: '点正文左侧也应向前翻页' }).toBeGreaterThan(beforeTap)
  })
}

function edge(reader: Locator, side: 'left' | 'right') {
  // 已有页脚也有同名箭头。这里检查页脚之外独立存在的边缘按钮。
  const label = side === 'left' ? zh.readerPreviousPage : zh.readerNextPage
  return reader.getByRole('button', { name: label, exact: true }).and(reader.locator('button:not(footer button)'))
}

async function tapEpub(page: Page, fraction: number) {
  const frame = await page.locator(activeEpubFrame).first().boundingBox()
  expect(frame, '可点按的 EPUB 正文').not.toBeNull()
  await page.mouse.click(frame!.x + frame!.width * fraction, frame!.y + frame!.height / 2)
}

test('#18 EPUB 翻页方式与章内页脚随账号保存，窄屏隐藏边缘选项和按钮', async ({ page, browser, request, server }) => {
  test.setTimeout(60_000)
  const { call, byTitle } = await seed(request, server, 'epub')
  const book = byTitle('灯塔与船票')
  await page.setViewportSize(desktop)
  await login(page, server)
  const reader = await openEpub(page, server, book)
  const left = edge(reader, 'left')
  const right = edge(reader, 'right')
  const footer = reader.locator('.epub-ruler')
  const chapterPages = /本章\s*(\d+)\s*\/\s*(\d+)\s*页/
  const progression = epubProgress(reader)
  const drawer = page.locator('.epub-drawer')
  const openSettings = () => button(page, zh.epubTypography).click()
  const closeSettings = () => button(drawer, zh.readerClose).click()
  async function chooseSetting(name: string) {
    const saved = page.waitForResponse(response => new URL(response.url()).pathname === preferences
      && response.request().method() === 'PATCH')
    await button(drawer, name).click()
    expect((await saved).ok(), '应保存 EPUB 偏好 ' + name).toBe(true)
  }

  await expect(footer).toContainText(/位置\s+\d+\s*\/\s*\d+/)
  await expect(left).toBeHidden()
  await expect(right).toBeHidden()
  await openSettings()
  await expect(drawer.getByText('翻页方式', { exact: true })).toBeVisible()
  await expect(button(drawer, '点屏幕')).toHaveAttribute('aria-pressed', 'true')
  await expect(button(drawer, '全书位置')).toHaveAttribute('aria-pressed', 'true')
  await chooseSetting('边缘按钮')
  await chooseSetting('本章页数')
  await closeSettings()

  await expect(left).toBeVisible()
  await expect(right).toBeVisible()
  await expect(footer).toContainText(chapterPages)
  const chapterPage = async () => Number(chapterPages.exec(await footer.innerText())?.[1])
  const initialChapterPage = await chapterPage()
  const initial = await progression()
  const leftBox = (await left.boundingBox())!
  const rightBox = (await right.boundingBox())!
  expect(leftBox.height).toBeGreaterThan(leftBox.width)
  expect(rightBox.height).toBeGreaterThan(rightBox.width)
  expect(leftBox.x + leftBox.width).toBeLessThan(desktop.width / 4)
  expect(rightBox.x).toBeGreaterThan(desktop.width * 3 / 4)

  await tapEpub(page, .8)
  // 给 iframe 消息和翻页回调留出时间，避免立即读取而漏掉误翻。
  await expect(page.waitForFunction(start => {
    const reader = document.querySelector('.epub-reader')
    return Number(reader?.getAttribute('data-progression')) !== start
  }, initial, { timeout: 750 }), '仅边缘按钮模式下，点正文不翻页').rejects.toBeInstanceOf(errors.TimeoutError)
  await right.click()
  await expect.poll(progression).toBeGreaterThan(initial)
  await expect.poll(chapterPage).toBeGreaterThan(initialChapterPage)
  await left.click()
  await expect.poll(chapterPage).toBe(initialChapterPage)

  await openSettings()
  await chooseSetting('两者')
  await closeSettings()
  const beforeTap = await progression()
  await tapEpub(page, .8)
  await expect.poll(progression).toBeGreaterThan(beforeTap)
  await tapEpub(page, .5)
  await expect(footer).not.toBeInViewport()
  await expect(left).toBeVisible()
  await expect(right).toBeVisible()

  const fresh = await browser.newContext({ viewport: desktop })
  try {
    const second = await fresh.newPage()
    await login(second, server)
    const reopened = await openEpub(second, server, book)
    const settings = second.locator('.epub-drawer')
    await button(second, zh.epubTypography).click()
    await expect(button(settings, '两者')).toHaveAttribute('aria-pressed', 'true')
    await expect(button(settings, '本章页数')).toHaveAttribute('aria-pressed', 'true')
    await expect(edge(reopened, 'right')).toBeVisible()

    await second.setViewportSize(mobile)
    await expect(settings.getByText('翻页方式', { exact: true })).toBeHidden()
    for (const name of ['点屏幕', '边缘按钮', '两者']) await expect(button(settings, name)).toBeHidden()
    await expect(edge(reopened, 'left')).toBeHidden()
    await expect(edge(reopened, 'right')).toBeHidden()
    await expect(button(settings, '本章页数')).toBeVisible()
  } finally {
    await fresh.close()
  }
})

test('#18 EPUB 加减键更新排版字号，顶部短提示并保存到账号', async ({ page, request, server }) => {
  const { call, byTitle } = await seed(request, server, 'epub')
  await call(preferences, 'PATCH', { epubReader: { fontSize: 19 } })
  await page.setViewportSize(desktop)
  await login(page, server)
  const reader = await openEpub(page, server, byTitle('灯塔与船票'))
  const toast = reader.getByRole('status').filter({ hasText: zh.epubFontSize })
  const drawer = page.locator('.epub-drawer')
  const slider = drawer.getByRole('slider', { name: zh.epubFontSize, exact: true })
  const savedSize = async () => (await call<{ epubReader?: { fontSize: number } }>(preferences)).epubReader?.fontSize

  await page.keyboard.press('Shift+Equal')
  await expect(toast).toContainText(/字号.*\b20\b/)
  expect((await toast.boundingBox())!.y).toBeLessThan(desktop.height / 3)
  await expect(toast).toBeHidden({ timeout: 5_000 })
  await expect.poll(savedSize).toBe(20)
  await button(page, zh.epubTypography).click()
  await expect(slider).toHaveValue('20')
  await button(drawer, zh.readerClose).click()

  await page.keyboard.press('Minus')
  await expect(toast).toContainText(/字号.*\b19\b/)
  await expect.poll(savedSize).toBe(19)
  await button(page, zh.epubTypography).click()
  await expect(slider).toHaveValue('19')
  await button(drawer, zh.readerClose).click()
  await button(page, zh.readerHelp).click()
  const help = page.getByRole('dialog', { name: zh.readerHelp, exact: true })
  await expect(help.getByText(/\+.*字号.*大一号/)).toBeVisible()
  await expect(help.getByText(/[−-].*字号.*小一号/)).toBeVisible()
})

function topSearch(page: Page) {
  return page.getByRole('searchbox', { name: zh.searchPlaceholder, exact: true })
}

function detailHits(scope: Page | Locator, path?: string) {
  const href = path ? 'a[href="' + path + '"], a[href^="' + path + '?"]' : 'a[href^="/series/"], a[href^="/books/"]'
  return scope.getByRole('link').and(scope.locator(href))
}

async function expectDirectFirst(scope: Page | Locator) {
  const direct = scope.getByText('直达', { exact: true })
  const words = scope.getByText('搜索词', { exact: true })
  await expect(direct).toBeVisible()
  await expect(words).toBeVisible()
  await expect.poll(async () => (await direct.boundingBox())!.y < (await words.boundingBox())!.y).toBe(true)
}

test('#25 顶栏直达最多三条，带封面、作者、类型和坏档标记并打开详情', async ({ page, server, request }) => {
  const { call, byTitle, byStatus } = await seed(request, server, 'broken-comics')
  const seriesId = byTitle('灯塔来信').seriesId
  const bad = byStatus('ERROR')
  const badTitle = '故障试读样本'
  await call('/api/v1/books/' + bad.id + '/metadata', 'PATCH', {
    title: badTitle, titleLock: true, authors: [{ name: '测试作者', role: 'writer' }], authorsLock: true,
  })
  await page.setViewportSize(desktop)
  await login(page, server)
  const input = topSearch(page)
  const search = page.getByRole('search').filter({ has: input })

  await input.fill('海风')
  await expectDirectFirst(search)
  const hits = detailHits(search)
  await expect(hits).toHaveCount(3)
  const series = detailHits(search, '/series/' + seriesId)
  await expect(series).toContainText('海风来信')
  await expect(series).toContainText('合成作者')
  await expect(series).toContainText('系列')
  await expect(series.locator('img')).toBeVisible()
  await series.click()
  await expect(page).toHaveURL(url => url.pathname === '/series/' + seriesId)

  await input.fill(badTitle)
  const broken = detailHits(search, '/books/' + bad.id)
  await expect(broken).toContainText(badTitle)
  await expect(broken).toContainText('测试作者')
  await expect(broken).toContainText('读不了')
  await broken.click()
  await expect(page).toHaveURL(url => url.pathname === '/books/' + bad.id)
})

test('#25 顶栏上下键跨直达和搜索词，未选时回车搜索原词', async ({ page, server, request }) => {
  await seed(request, server, 'comics')
  await page.setViewportSize(desktop)
  await login(page, server)
  const query = '海风'
  const input = topSearch(page)
  const search = page.getByRole('search').filter({ has: input })
  const hits = detailHits(search)

  async function suggest() {
    await page.goto(server.url + '/')
    await input.fill(query)
    await expectDirectFirst(search)
    await expect(hits).toHaveCount(3)
  }

  await suggest()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(url => url.pathname === '/search' && url.searchParams.get('q') === query)

  await suggest()
  for (let step = 0; step < 4; step++) await page.keyboard.press('ArrowDown')
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(url => url.pathname === '/search' && !!url.searchParams.get('q'))

  await suggest()
  const lastDetail = await hits.last().getAttribute('href')
  for (let step = 0; step < 4; step++) await page.keyboard.press('ArrowDown')
  await page.keyboard.press('ArrowUp')
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(server.url + lastDetail)
})

test('#25 斜杠聚焦顶栏搜索，编辑控件内保留正常输入', async ({ page, server, request }) => {
  await claim(request, server)
  await page.setViewportSize(desktop)
  await login(page, server)
  const input = topSearch(page)
  await expect(input).toBeVisible()
  await page.keyboard.press('/')
  await expect(input).toBeFocused()
  await expect(input).toHaveValue('')

  // 在同一真实页面放置三种可编辑焦点，直接操作浏览器的键盘事件。
  await page.evaluate(() => {
    const fixtures = document.createElement('section')
    fixtures.id = 'p2a-editable-fixtures'
    fixtures.innerHTML = '<input><textarea></textarea><div contenteditable="true"><span>编辑内容</span></div>'
    document.body.append(fixtures)
  })
  const fixtures = page.locator('#p2a-editable-fixtures')
  for (const field of [input, fixtures.locator('input'), fixtures.locator('textarea')]) {
    await field.focus()
    await page.keyboard.press('/')
    await expect(field).toBeFocused()
    await expect(field).toHaveValue('/')
  }
  // 按 End 让插入发生在有文字的子节点里。
  const editable = fixtures.locator('[contenteditable]')
  await editable.focus()
  await page.keyboard.press('End')
  await page.keyboard.press('/')
  await expect(editable).toBeFocused()
  await expect(editable).toHaveText('编辑内容/')
})

test('#25 手机搜索页从图标进入后先列直达，点单本打开详情', async ({ page, server, request }) => {
  const { byTitle } = await seed(request, server, 'comics')
  const book = byTitle('潮汐手札')
  await page.setViewportSize(mobile)
  await login(page, server)
  await page.getByRole('banner').getByRole('link', { name: zh.search, exact: true }).click()
  await expect(page).toHaveURL(server.url + '/search')
  await page.getByRole('searchbox', { name: zh.searchCatalog, exact: true }).fill(book.metadata.title)
  const direct = page.getByText('直达', { exact: true })
  await expect(direct).toBeVisible()
  const hit = detailHits(page, '/books/' + book.id)
  await expect(hit).toContainText(book.metadata.title)
  await expect(hit).toContainText('单本')
  await expect(hit).toContainText('合成作者')
  await expect(hit.locator('img')).toBeVisible()
  await hit.click()
  await expect(page).toHaveURL(url => url.pathname === '/books/' + book.id)
})
