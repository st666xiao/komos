import { expect, type APIRequestContext, type Browser, type Locator, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { dirname, join } from 'node:path'
import type { Book } from '../src/api/books'
import type { Series } from '../src/api/series'
import { zh } from '../src/i18n/zh'
import { repo, test } from './server'

const email = 'p2b-fixture@example.test'
const password = 'Fixture-only-password-42'
const auth = { Authorization: 'Basic ' + Buffer.from(email + ':' + password).toString('base64') }
const preferences = '/api/rr/v1/preferences'
const fixture = [
  { name: '合成漫画库', entries: [
    { series: '灯塔手札', title: '初抵灯塔', number: 1 },
    { series: '灯塔手札', title: '灯塔夜班', number: 3 },
    { series: '灯塔手札', title: '群星领航', number: 5 },
    { series: '晨潮短篇', title: '海港晨潮', number: 1 },
    { series: '海雾短篇', title: '雾海回音', number: 1 },
  ] },
  { name: '合成画集库', entries: [{ series: '北岸画集', title: '北岸速写', number: 1 }] },
  { name: '合成杂志库', entries: [{ series: '长夜杂志', title: '长夜选刊', number: 1 }] },
]

type Server = { url: string; shelf: string; dbPath: string }
type Rows<T> = { content: T[] }

async function seed(request: APIRequestContext, server: Server, broken = false) {
  const claimed = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': email, 'X-Komga-Password': password },
  })
  expect(claimed.ok(), '认领合成实例').toBe(true)

  async function call<T = void>(path: string, method = 'GET', data?: unknown): Promise<T> {
    const response = await request.fetch(server.url + path, { headers: auth, method, data })
    expect(response.ok(), method + ' ' + path + ' → ' + response.status()).toBe(true)
    const body = await response.text()
    return (body ? JSON.parse(body) : undefined) as T
  }

  const root = join(dirname(server.shelf), 'p2b')
  execFileSync('python3', ['-c', `
import json
import sys
from pathlib import Path
from runpy import run_path
from xml.etree.ElementTree import Element, SubElement, tostring
from zipfile import ZipFile

page_image = run_path(sys.argv[1])["page_image"]
for index, library in enumerate(json.loads(sys.argv[3])):
    images = [page_image(index, page) for page in range(1, 4)]
    for entry in library["entries"]:
        folder = Path(sys.argv[2]) / str(index) / entry["series"]
        folder.mkdir(parents=True, exist_ok=True)
        number = entry["number"]
        info = Element("ComicInfo")
        for key, value in {"Title": entry["title"], "Series": entry["series"],
                           "Number": str(number), "Writer": "合成作者", "Penciller": "合成画师",
                           "Summary": "卷册提供的合成简介"}.items():
            SubElement(info, key).text = value
        with ZipFile(folder / f"{number:02}.cbz", "w") as archive:
            archive.writestr("ComicInfo.xml", tostring(info, encoding="utf-8"))
            for page in range(1, number + 4):
                archive.writestr(f"{page:02}.png", images[(page - 1) % 3])
if sys.argv[4] == "true":
    (Path(sys.argv[2]) / "0" / "灯塔手札" / "06 坏卷.cbz").write_bytes(b"PK\\x03\\x04broken ZIP")
`, join(repo, 'web/e2e/generate-daily.py'), root, JSON.stringify(fixture), String(broken)])
  const libraries: { id: string; name: string }[] = []
  for (const [index, { name }] of fixture.entries()) {
    libraries.push(await call('/api/v1/libraries', 'POST', { name, root: join(root, String(index)) }))
  }
  let books: Book[] = []
  await expect.poll(async () => {
    books = (await call<Rows<Book>>('/api/v1/books?size=20&deleted=false')).content
    return books.map(book => book.media.status).sort()
  }, { timeout: 20_000 }).toEqual([...(broken ? ['ERROR'] : []), ...Array<string>(7).fill('READY')])

  function book(title: string) {
    const result = books.find(book => book.metadata.title === title)
    if (!result) throw new Error('找不到合成书 ' + title)
    return result
  }
  const pin = (ids: string[]) => call('/api/v1/client-settings/user', 'PATCH', {
    'webui.libraries': { value: JSON.stringify(Object.fromEntries(
      libraries.map(({ id }, order) => [id, { order, unpinned: !ids.includes(id) }]),
    )) },
  })
  const read = (book: Book, progress: { page: number } | { completed: true }) =>
    call('/api/v1/books/' + book.id + '/read-progress', 'PATCH', progress)
  const series = (book: Book) => call<Series>('/api/v1/series/' + book.seriesId)
  return {
    call, pin, read, series, libraries,
    first: book('初抵灯塔'), second: book('灯塔夜班'), third: book('群星领航'),
    short: book('海港晨潮'), fog: book('雾海回音'),
    art: book('北岸速写'), magazine: book('长夜选刊'),
    bad: books.find(book => book.media.status === 'ERROR'),
  }
}

function setCatalogAge(server: Server, book: Book, days: number, updateSeries = false) {
  // 只给临时实例里的合成数据补日期，应用仍经真实 HTTP 查询。
  execFileSync('python3', ['-c', `
import sqlite3
import sys
with sqlite3.connect(sys.argv[1], timeout=10) as db:
    db.execute("UPDATE book SET created_at = strftime('%Y-%m-%dT%H:%M:%SZ','now',?) WHERE id = ?", (sys.argv[2], sys.argv[3]))
    if sys.argv[5] == 'true':
        db.execute("UPDATE series SET created_at = strftime('%Y-%m-%dT%H:%M:%SZ','now',?) WHERE id = ?", (sys.argv[2], sys.argv[4]))
`, server.dbPath, '-' + days + ' days', book.id, book.seriesId, String(updateSeries)])
}

async function login(page: Page, server: Server) {
  await page.goto(server.url + '/login')
  await page.getByLabel(zh.email, { exact: true }).fill(email)
  await page.getByLabel(zh.password, { exact: true }).fill(password)
  await page.getByRole('button', { name: zh.loginTitle, exact: true }).click()
  await expect(page).toHaveURL(server.url + '/')
}

async function freshSession(browser: Browser, server: Server, run: (page: Page) => Promise<void>) {
  const context = await browser.newContext()
  try {
    const page = await context.newPage()
    await login(page, server)
    await run(page)
  } finally {
    await context.close()
  }
}

const seriesWall = (id = 'all') => '/libraries/' + id
const bookWall = (id: string) => seriesWall(id) + '/books'
const main = (page: Page) => page.getByRole('main')
const browse = (page: Page) => main(page).getByRole('navigation', { name: zh.browseCatalog })
const pinnedLink = (page: Page) => browse(page).getByRole('link', { name: '固定的', exact: true })
const seriesCard = (page: Page, book: Book) => main(page).locator('a[href="/series/' + book.seriesId + '"]').filter({ hasText: book.seriesTitle })
const bookCard = (root: Page | Locator, book: Book) =>
  root.locator('a[href="/books/' + book.id + '"], a[href^="/books/' + book.id + '?"]').filter({ hasText: book.metadata.title })
const volumes = (page: Page) => page.getByRole('region', { name: zh.volumes })
const button = (root: Page | Locator, name: string | RegExp) => root.getByRole('button', { name, exact: typeof name === 'string' })
const filter = (page: Page) => page.getByRole('complementary', { name: zh.shelfFilters })

async function pinnedWall(page: Page, server: Server) {
  await page.goto(server.url + seriesWall())
  await expect(pinnedLink(page)).toBeVisible()
  await pinnedLink(page).click()
  await expect(main(page).getByRole('heading', { level: 1, name: '固定的书库' })).toBeVisible()
}

async function expectBefore(first: Locator, second: Locator) {
  await expect(first).toBeVisible()
  await expect(second).toBeVisible()
  const firstElement = await first.elementHandle()
  expect(await second.evaluate((element, before) =>
    Boolean(element.compareDocumentPosition(before) & Node.DOCUMENT_POSITION_PRECEDING), firstElement)).toBe(true)
}

test('20 固定书库合墙显示每张卡的所属书库', async ({ page, request, server }) => {
  const { pin, libraries: [comics, art], first, art: artBook, magazine } = await seed(request, server)
  await pin([comics.id, art.id])
  await login(page, server)
  await pinnedWall(page, server)
  for (const [book, library] of [[first, comics], [artBook, art]] as const) {
    const card = seriesCard(page, book)
    await expect(card).toBeVisible()
    await expect(card.getByText(library.name, { exact: true })).toBeVisible()
  }
  await expect(seriesCard(page, magazine)).toHaveCount(0)
  await page.reload()
  await expect(seriesCard(page, artBook)).toBeVisible()
})

test('20 取消全部固定后书库二级栏隐藏固定入口', async ({ page, request, server }) => {
  const { pin, libraries: [comics], first } = await seed(request, server)
  await pin([comics.id])
  await login(page, server)
  await page.goto(server.url + seriesWall())
  await expect(pinnedLink(page)).toBeVisible()
  await pin([])
  await page.reload()
  await expect(seriesCard(page, first)).toBeVisible()
  await expect(browse(page).getByRole('link', { name: comics.name, exact: true })).toBeVisible()
  await expect(pinnedLink(page)).toHaveCount(0)
})

function overview(page: Page, name: string) {
  return main(page).getByRole('link', { name: new RegExp('^' + name + '\\s*\\d+$') })
}

for (const scope of ['单库', '全部', '固定的'] as const) {
  test('19 ' + scope + '书墙概览带计数并以可重开的地址筛新到', async ({ page, request, server }) => {
    const data = await seed(request, server)
    const [comics, art] = data.libraries
    await data.pin([comics.id, art.id])
    await data.read(data.first, { completed: true })
    await data.read(data.fog, { completed: true })
    setCatalogAge(server, data.magazine, 8, true)
    await login(page, server)
    if (scope === '固定的') await pinnedWall(page, server)
    else await page.goto(server.url + seriesWall(scope === '单库' ? comics.id : 'all'))

    await expect(seriesCard(page, data.first)).toBeVisible()
    const original = new URL(page.url())
    const arrivals = overview(page, '新到')
    await expect(arrivals).toHaveText(scope === '单库' ? /新到\s*1$/ : /新到\s*2$/)
    await arrivals.click()
    await expect.poll(() => new URL(page.url()).search).not.toBe(original.search)
    expect(new URL(page.url()).pathname).toBe(original.pathname)
    const saved = page.url()
    await page.goto(saved)
    await expect(seriesCard(page, data.short)).toBeVisible()
    if (scope !== '单库') await expect(seriesCard(page, data.art)).toBeVisible()
    else await expect(seriesCard(page, data.art)).toHaveCount(0)
    for (const book of [data.first, data.fog, data.magazine]) await expect(seriesCard(page, book)).toHaveCount(0)
  })
}

for (const name of ['待续', '近更新', '近读过'] as const) {
  test('19 ' + name + '概览筛选在原书墙生效', async ({ page, request, server }) => {
    const { call, read, first, second, short, art, libraries: [comics] } = await seed(request, server)
    await read(first, { completed: true })
    if (name === '待续') {
      const deck = await call<Rows<Book>>('/api/v1/books/ondeck?library_id=' + comics.id)
      expect(deck.content.map(book => book.id)).toEqual([second.id])
    }
    let recent: Series[] = []
    if (name === '近更新') {
      const query = new URLSearchParams({ library_id: comics.id, sort: 'lastModifiedDate,desc', size: '20' })
      recent = (await call<Rows<Series>>('/api/v1/series?' + query)).content
      expect(recent.length).toBe(3)
    }
    await login(page, server)
    await page.goto(server.url + seriesWall(comics.id))
    await expect(seriesCard(page, short)).toBeVisible()
    const original = new URL(page.url())
    const entry = overview(page, name)
    await expect(entry).toHaveText(name === '近更新' ? /近更新\s*[1-9]\d*$/ : new RegExp(name + '\\s*1$'))
    const count = Number((await entry.innerText()).trim().match(/\d+$/)?.[0])
    await entry.click()
    await expect.poll(() => new URL(page.url()).search).not.toBe(original.search)
    expect(new URL(page.url()).pathname).toBe(original.pathname)
    await page.reload()
    if (name === '近更新') {
      const links = main(page).locator('a[href^="/series/"]')
      await expect(links).toHaveCount(count)
      expect(await links.evaluateAll(items => items.map(item => item.getAttribute('href'))))
        .toEqual(recent.slice(0, count).map(series => '/series/' + series.id))
    } else {
      await expect(seriesCard(page, first)).toBeVisible()
      await expect(seriesCard(page, short)).toHaveCount(0)
    }
    await expect(seriesCard(page, art)).toHaveCount(0)
  })
}

test('19 零条待续和近读过入口隐藏，有新到时仍显示新到', async ({ page, request, server }) => {
  const { art, libraries: [, library] } = await seed(request, server)
  await login(page, server)
  await page.goto(server.url + seriesWall(library.id))
  await expect(seriesCard(page, art)).toBeVisible()
  await expect(overview(page, '新到')).toHaveText(/新到\s*1$/)
  for (const name of ['待续', '近读过']) {
    await expect(main(page).getByRole('link', { name: new RegExp('^' + name) })).toHaveCount(0)
  }
})

const layout = (page: Page) => page.getByRole('group', { name: '书墙样式' })
function saveLayout(page: Page, name: string) {
  return Promise.all([
    page.waitForResponse(response => new URL(response.url()).pathname === preferences
      && response.request().method() === 'PATCH' && response.ok(), { timeout: 8_000 }),
    button(layout(page), name).click({ timeout: 5_000 }),
  ])
}

test('21 书墙三档按库保存到账号，列表一行一部并展示资料', async ({ browser, page, request, server }) => {
  const { read, first, second, short, art, libraries: [comics, artLibrary] } = await seed(request, server)
  await read(second, { page: 2 })
  await login(page, server)
  await page.goto(server.url + seriesWall(comics.id))
  await expect(seriesCard(page, first)).toBeVisible()
  for (const name of ['大封面', '封面', '列表']) await expect(button(layout(page), name)).toBeVisible()
  await saveLayout(page, '列表')

  const row = seriesCard(page, first)
  await expect(row.locator('img')).toBeVisible()
  await expect(row).toContainText('合成作者')
  await expect(row).toContainText(/3\s*卷/)
  await expect(row.getByText(/读到|在读|阅读中|\d+%/).first()).toBeVisible()
  const firstBox = await row.boundingBox()
  const shortBox = await seriesCard(page, short).boundingBox()
  expect(firstBox).not.toBeNull()
  expect(shortBox).not.toBeNull()
  expect(firstBox!.y).not.toBe(shortBox!.y)

  await browse(page).getByRole('link', { name: artLibrary.name, exact: true }).click()
  await expect(seriesCard(page, art)).toBeVisible()
  await expect(button(layout(page), '列表')).toHaveAttribute('aria-pressed', 'false')
  await saveLayout(page, '大封面')
  await freshSession(browser, server, async sameAccount => {
    await sameAccount.goto(server.url + seriesWall(comics.id))
    await expect(button(layout(sameAccount), '列表')).toHaveAttribute('aria-pressed', 'true')
    await sameAccount.goto(server.url + seriesWall(artLibrary.id))
    await expect(button(layout(sameAccount), '大封面')).toHaveAttribute('aria-pressed', 'true')
  })
})

test('21 手机大封面两列、封面三列', async ({ page, request, server }) => {
  const { first, libraries: [comics] } = await seed(request, server)
  await page.setViewportSize({ width: 390, height: 844 })
  await login(page, server)
  await page.goto(server.url + seriesWall(comics.id))
  await expect(seriesCard(page, first)).toBeVisible()
  for (const [mode, columns] of [['大封面', 2], ['封面', 3]] as const) {
    await button(layout(page), mode).click({ timeout: 5_000 })
    await expect(button(layout(page), mode)).toHaveAttribute('aria-pressed', 'true')
    await expect.poll(() => seriesCard(page, first).evaluate(card => {
      // 看安放卡片的网格轨道，从而允许两档复用同一个网格组件。
      for (let parent = card.parentElement; parent; parent = parent.parentElement) {
        const style = getComputedStyle(parent)
        if (style.display === 'grid' && parent.querySelectorAll('a[href^="/series/"]').length >= 3) {
          return style.gridTemplateColumns.split(/\s+/).length
        }
      }
      return 0
    })).toBe(columns)
  }
})

test('21 单本列表行显示小封面、作者、页数和阅读进度', async ({ page, request, server }) => {
  const { read, second, libraries: [comics] } = await seed(request, server)
  await read(second, { page: 2 })
  await login(page, server)
  await page.goto(server.url + bookWall(comics.id))
  const row = bookCard(main(page), second)
  await expect(row).toBeVisible()
  await button(layout(page), '列表').click({ timeout: 5_000 })
  await expect(row.locator('img')).toBeVisible()
  await expect(row).toContainText('合成作者')
  await expect(row).toContainText(new RegExp(second.media.pagesCount + '\\s*页'))
  await expect(row.getByText(/读到|在读|阅读中|\d+%/).first()).toBeVisible()
})

test('缎带 七天内未读单本和从未读过的新系列挂新，旧书与已读不挂', async ({ page, request, server }) => {
  const { read, first, second, third, short, fog, magazine, libraries: [comics] } = await seed(request, server)
  await read(first, { completed: true })
  await read(fog, { completed: true })
  setCatalogAge(server, third, 8)
  setCatalogAge(server, magazine, 8, true)
  await login(page, server)
  await page.goto(server.url + bookWall(comics.id))
  const ribbon = (card: Locator) => card.getByTestId('new-arrival-ribbon')
  for (const book of [first, third, fog]) {
    await expect(bookCard(main(page), book)).toBeVisible()
    await expect(ribbon(bookCard(main(page), book))).toHaveCount(0)
  }
  const fresh = bookCard(main(page), second)
  await expect(ribbon(fresh)).toHaveText('新')
  await expect(ribbon(fresh)).toBeVisible()
  await read(second, { page: 2 })
  await page.reload()
  await expect(bookCard(main(page), second)).toBeVisible()
  await expect(ribbon(bookCard(main(page), second))).toHaveCount(0)

  await page.goto(server.url + seriesWall())
  for (const book of [first, fog, magazine]) {
    await expect(seriesCard(page, book)).toBeVisible()
    await expect(ribbon(seriesCard(page, book))).toHaveCount(0)
  }
  await expect(ribbon(seriesCard(page, short))).toBeVisible()
  await button(layout(page), '列表').click()
  await expect(ribbon(seriesCard(page, short))).toBeVisible()
})

for (const surface of ['系列卷册', '今日刊', '搜索结果'] as const) {
  test('缎带 ' + surface + '的新入库未读封面复用缎带', async ({ page, request, server }) => {
    const { second } = await seed(request, server)
    // 两天前入库仍在七天内，今日刊原有的「今天」气泡不会误通过。
    setCatalogAge(server, second, 2)
    await login(page, server)
    let card: Locator
    if (surface === '系列卷册') {
      await page.goto(server.url + '/series/' + second.seriesId)
      card = bookCard(volumes(page), second)
    } else if (surface === '今日刊') {
      await page.goto(server.url + '/')
      card = bookCard(main(page).getByRole('region', { name: zh.newArrivals }), second)
    } else {
      await page.goto(server.url + '/search?' + new URLSearchParams({ q: second.metadata.title }))
      card = bookCard(main(page).getByRole('region', { name: zh.searchBooksGroup }), second)
    }
    await expect(card).toBeVisible()
    await expect(card.getByTestId('new-arrival-ribbon')).toHaveText('新')
  })
}

test('22 单本隐藏已读时保留已读收藏、未读和在读', async ({ page, request, server }) => {
  const { call, read, first, second, third, short, libraries: [comics] } = await seed(request, server)
  await read(first, { completed: true })
  await read(short, { completed: true })
  await read(second, { page: 2 })
  await call('/api/rr/v1/books/' + short.id + '/state', 'PATCH', { favorite: true })
  await login(page, server)
  await page.goto(server.url + bookWall(comics.id))
  await expect(bookCard(main(page), first)).toBeVisible()
  await button(main(page), zh.shelfFilters).click()
  const name = '隐藏已读但保留收藏'
  await filter(page).getByRole('button', { name, exact: true }).or(filter(page).getByRole('checkbox', { name })).click({ timeout: 5_000 })
  await button(filter(page), zh.shelfCloseFilters).click()
  await expect(bookCard(main(page), first)).toHaveCount(0)
  for (const book of [short, second, third]) await expect(bookCard(main(page), book)).toBeVisible()
})

test('23 系列读态可同时选未读和在读，反选后只显示已读', async ({ page, request, server }) => {
  const { read, second, short, fog, series, libraries: [comics] } = await seed(request, server)
  await read(second, { page: 2 })
  await read(fog, { completed: true })
  expect(await series(second)).toMatchObject({ booksInProgressCount: 1 })
  expect(await series(fog)).toMatchObject({ booksReadCount: 1, booksCount: 1 })
  await login(page, server)
  await page.goto(server.url + seriesWall(comics.id))
  await expect(seriesCard(page, fog)).toBeVisible()
  const pick = (name: string) => main(page).getByRole('button', { name, exact: true })
    .or(main(page).getByRole('checkbox', { name, exact: true }))
    .or(main(page).locator('[role="option"]').and(main(page).getByRole('option', { name, exact: true })))
  const selection = main(page).getByRole('button', { name: zh.readStatus, exact: true })
  const nativeMultiple = main(page).locator('select[multiple]')
    .and(main(page).getByRole('listbox', { name: zh.readStatus }))
  if (await nativeMultiple.isVisible()) {
    await nativeMultiple.selectOption(['UNREAD', 'IN_PROGRESS'])
  } else {
    if (await selection.isVisible()) await selection.click()
    await pick(zh.unread).click({ timeout: 5_000 })
    if (await selection.isVisible() && await selection.getAttribute('aria-expanded') === 'false') await selection.click()
    await pick(zh.reading).click({ timeout: 5_000 })
  }
  await expect(seriesCard(page, fog)).toHaveCount(0)
  await expect(seriesCard(page, second)).toBeVisible()
  await expect(seriesCard(page, short)).toBeVisible()
  if (await selection.isVisible() && await selection.getAttribute('aria-expanded') === 'false') await selection.click()
  await button(main(page), '反选').click({ timeout: 5_000 })
  await expect(seriesCard(page, fog)).toBeVisible()
  await expect(seriesCard(page, short)).toHaveCount(0)
  await expect(seriesCard(page, second)).toHaveCount(0)
})

test('24 单本排序分别记住两个书库的选择', async ({ page, request, server }) => {
  const { first, third, art, libraries: [comics, artLibrary] } = await seed(request, server)
  await login(page, server)
  await page.goto(server.url + bookWall(comics.id))
  await expect(bookCard(main(page), first)).toBeVisible()
  const pages = button(main(page), zh.booksSortPages)
  await pages.click()
  await expect(main(page).locator('.bk-link').first()).toContainText(third.metadata.title)
  await browse(page).getByRole('link', { name: artLibrary.name, exact: true }).click()
  await expect(bookCard(main(page), art)).toBeVisible()
  const title = button(main(page), zh.booksSortTitle)
  await title.click()
  await browse(page).getByRole('link', { name: comics.name, exact: true }).click()
  await expect(pages).toHaveAttribute('aria-pressed', 'true')
  await page.reload()
  await expect(pages).toHaveAttribute('aria-pressed', 'true')
  await expect(main(page).locator('.bk-link').first()).toContainText(third.metadata.title)
  await browse(page).getByRole('link', { name: artLibrary.name, exact: true }).click()
  await expect(title).toHaveAttribute('aria-pressed', 'true')
})

test('24 单本标签与读态写入地址，刷新和新会话打开可恢复', async ({ browser, page, request, server }) => {
  const { call, read, first, second, third, libraries: [comics] } = await seed(request, server)
  const tag = '灯塔校对组'
  for (const book of [first, second]) await call('/api/v1/books/' + book.id + '/metadata', 'PATCH', { tags: [tag], tagsLock: true })
  await read(first, { completed: true })
  await login(page, server)
  await page.goto(server.url + bookWall(comics.id))
  await expect(bookCard(main(page), first)).toBeVisible()
  await button(main(page), zh.triageUnread).click()
  await button(main(page), zh.shelfFilters).click()
  await button(filter(page), new RegExp('^' + tag)).click()
  await button(filter(page), zh.shelfCloseFilters).click()
  const filtered = async (target: Page) => {
    await expect(bookCard(main(target), second)).toBeVisible()
    for (const book of [first, third]) await expect(bookCard(main(target), book)).toHaveCount(0)
  }
  await filtered(page)
  expect(new URL(page.url()).search, '分享链接需要同时保留单本标签和读态条件').not.toBe('')
  const shared = page.url()
  await page.reload()
  await filtered(page)
  await freshSession(browser, server, async sameAccount => {
    await sameAccount.goto(shared)
    await filtered(sameAccount)
  })
})

for (const dimension of ['标签', '坏档'] as const) {
  test('28 系列卷册用' + dimension + '筛出匹配卷', async ({ page, request, server }) => {
    const { call, first, second, third, bad } = await seed(request, server, true)
    expect(bad?.seriesId).toBe(first.seriesId)
    const tag = '唯一卷册标签'
    await call('/api/v1/books/' + second.id + '/metadata', 'PATCH', { tags: [tag], tagsLock: true })
    await login(page, server)
    await page.goto(server.url + '/series/' + first.seriesId)
    const section = volumes(page)
    await expect(bookCard(section, first)).toBeVisible()
    await expect(bookCard(section, bad!)).toBeVisible()
    await button(section, zh.shelfFilters).click({ timeout: 5_000 })
    const option = dimension === '标签' ? new RegExp('^' + tag) : /^(坏档|分析失败)/
    await button(filter(page), option).click()
    await button(filter(page), zh.shelfCloseFilters).click()
    const matched = dimension === '标签' ? second : bad!
    await expect(bookCard(section, matched)).toBeVisible()
    for (const book of [first, second, third, bad!].filter(book => book !== matched)) {
      await expect(bookCard(section, book)).toHaveCount(0)
    }
  })
}

test('33 应有卷数缺卷按卷号补位，没填应有卷数时省略', async ({ page, request, server }) => {
  const { call, first, second, third, short, series } = await seed(request, server)
  await call('/api/v1/series/' + first.seriesId + '/metadata', 'PATCH', { totalBookCount: 17, totalBookCountLock: true })
  expect((await series(first)).metadata.totalBookCount).toBe(17)
  expect((await series(short)).metadata.totalBookCount).toBeNull()
  await login(page, server)
  await page.goto(server.url + '/series/' + first.seriesId)
  await expect(main(page).getByText(/应有\s*17\s*卷/)).toBeVisible()
  await expect(main(page).getByText(/^缺\s*14\s*卷$/)).toBeVisible()
  const gaps = main(page).getByText(/缺第/).filter({ hasText: /等/ })
  await expect(gaps).toContainText(/缺第\s*2[、，,]\s*4[、，,]\s*6[、，,]\s*7[、，,]\s*8[、，,]\s*9[、，,]\s*10[、，,]\s*11[、，,]\s*12[、，,]\s*13\s*等/)
  const section = volumes(page)
  const missing = section.getByText(/^第\s*2\s*卷$/)
  await expect(missing).toBeVisible()
  expect(await missing.evaluate(element => element.closest('a, button, [role="link"], [role="button"]') === null)).toBe(true)
  await expectBefore(bookCard(section, first), missing)
  await expectBefore(missing, bookCard(section, second))
  await expect(bookCard(section, third)).toBeVisible()

  await page.goto(server.url + '/series/' + short.seriesId)
  await expect(bookCard(volumes(page), short)).toBeVisible()
  await expect(main(page).getByText(/应有|缺\s*\d+\s*卷/)).toHaveCount(0)
})

test('33 别名和系列资料按实际字段展开并记住开合', async ({ page, request, server }) => {
  const { call, first, short, series } = await seed(request, server)
  const metadata = {
    alternateTitles: [
      { label: '原名', title: 'Lighthouse Notes' },
      { label: '日文', title: '灯台の手帖' },
      { label: '别名', title: '守塔笔记' },
    ],
    publisher: '合成出版社',
    language: 'zh',
    ageRating: 0,
    readingDirection: 'RIGHT_TO_LEFT',
    links: [{ label: '出版社页面', url: 'https://example.test/publisher' }],
  }
  await call('/api/v1/series/' + first.seriesId + '/metadata', 'PATCH', metadata)
  const saved = await series(first)
  expect(saved.metadata).toMatchObject(metadata)
  expect(saved.booksMetadata.summary).toBeTruthy()
  await login(page, server)
  await page.goto(server.url + '/series/' + first.seriesId)
  await expect(main(page).getByText(/另有\s*2\s*个别名/)).toBeVisible()
  const details = main(page).locator('details').filter({ has: page.getByText('资料', { exact: true }) })
  const summary = details.locator('summary')
  await expect(summary).toBeVisible()
  await expect(details).toHaveJSProperty('open', false)
  await summary.click()
  await expect(details).toHaveJSProperty('open', true)
  for (const text of ['Lighthouse Notes', '灯台の手帖', '守塔笔记', '合成出版社', '中文', '全年龄',
    '从右往左', '合成作者', '合成画师']) await expect(details).toContainText(text)
  await expect(details).toContainText(/合成作者.*作者/)
  await expect(details).toContainText(/合成画师.*作画/)
  await expect(details).toContainText(/简介来自.*第\s*1\s*卷/)
  await expect(details).toContainText(saved.url)
  await expect(details).toContainText(/入库.*最后修改/)
  await expect(details.getByRole('link', { name: /出版社页面/ })).toHaveAttribute('href', metadata.links[0].url)
  await page.reload()
  await expect(details).toHaveJSProperty('open', true)
  await summary.click()
  await page.reload()
  await expect(details).toHaveJSProperty('open', false)

  await page.goto(server.url + '/series/' + short.seriesId)
  await summary.click()
  await expect(details).not.toContainText('出版社')
  await expect(details).not.toContainText('别名')
})

for (const index of [
  { noun: '合集', path: '/collections', key: 'seriesIds', heading: zh.collections },
  { noun: '书单', path: '/readlists', key: 'bookIds', heading: zh.readingLists },
] as const) {
  test('40 ' + index.noun + '索引按任一成员书库筛选并写入地址', async ({ page, request, server }) => {
    const { call, first, art, libraries: [comics] } = await seed(request, server)
    const firstId = index.key === 'seriesIds' ? first.seriesId : first.id
    const artId = index.key === 'seriesIds' ? art.seriesId : art.id
    for (const [name, ids] of [['只含画集', [artId]], ['跨库作品', [artId, firstId]]] as const) {
      await call('/api/v1' + index.path, 'POST', { name, ordered: true, [index.key]: ids })
    }
    await login(page, server)
    await page.goto(server.url + index.path)
    const onlyArt = main(page).getByRole('link', { name: /只含画集/ })
    const shared = main(page).getByRole('link', { name: /跨库作品/ })
    await expect(onlyArt).toBeVisible()
    await expect(shared).toBeVisible()
    const library = main(page).getByRole('combobox', { name: '书库', exact: true })
    await library.selectOption(comics.id, { timeout: 5_000 })
    await expect.poll(() => new URL(page.url()).searchParams.get('library')).toBe(comics.id)
    await expect(shared).toBeVisible()
    await expect(onlyArt).toHaveCount(0)
    await page.reload()
    await expect(library).toHaveValue(comics.id)
    await expect(shared).toBeVisible()
    await expect(onlyArt).toHaveCount(0)
  })

  test('40 从单库进入' + index.noun + '索引默认选此书库', async ({ page, request, server }) => {
    const { first, libraries: [comics] } = await seed(request, server)
    await login(page, server)
    await page.goto(server.url + seriesWall(comics.id))
    await expect(seriesCard(page, first)).toBeVisible()
    const name = index.path === '/readlists' ? /^(书单|列表|阅读列表)$/ : /^合集$/
    const withinLibrary = main(page).getByRole('link', { name })
    const link = await withinLibrary.count() ? withinLibrary.first() : page.getByRole('link', { name }).first()
    await link.click({ timeout: 5_000 })
    await expect(main(page).getByRole('heading', { name: index.heading, exact: true })).toBeVisible()
    await expect.poll(() => new URL(page.url()).searchParams.get('library')).toBe(comics.id)
    await expect(main(page).getByRole('combobox', { name: '书库', exact: true })).toHaveValue(comics.id)
  })
}
