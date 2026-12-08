import { expect, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir, readFile } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { repo, test } from './server'

const admin = 'g3-admin@example.test'
const reader = 'g3-reader@example.test'
const password = 'Fixture-only-password-42'
const names = ['水母与玻璃', '夜光水槽', '天文台来客', '彗星信号']

async function login(page: Page, url: string, email: string) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
}

test('G3 阅读列表管理和 ComicRack 导入使用真后端', async ({ page, browser, server, request }, info) => {
  test.setTimeout(120_000)
  const { url } = server
  const claim = await request.post(url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': admin, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(admin + ':' + password).toString('base64') }
  async function call<T = unknown>(path: string, method = 'GET', data?: unknown): Promise<T> {
    const response = await request.fetch(url + path, { headers, method, data })
    expect(response.ok(), path + ' ' + response.status()).toBe(true)
    return (response.status() === 204 ? undefined : response.json()) as T
  }

  const root = join(dirname(server.shelf), 'g3-library')
  execFileSync('python3', ['-c', `
import sys
from pathlib import Path
sys.path.insert(0, "web/e2e")
from importlib import import_module
write = import_module("generate-g1b").write_cbz
root = Path(sys.argv[1])
for folder, series, title, number, color in [
    ("水族馆", "夏日水族馆", "水母与玻璃", 1, 0),
    ("水族馆", "夏日水族馆", "夜光水槽", 2, 0),
    ("天文台", "星降之夜", "天文台来客", 1, 1),
    ("天文台", "星降之夜", "彗星信号", 2, 1),
    ("再版", "星降之夜", "天文台再版", 1, 2),
]:
    write(root / folder, f"{number:02}.cbz", series, title, number, 2, "合成作者", "日常", color)
`, root], { cwd: repo, env: { ...process.env, PYTHONDONTWRITEBYTECODE: '1' } })
  const library = await call<{ id: string }>('/api/v1/libraries', 'POST', { name: '海风馆藏', root })
  type FixtureBook = { id: string; metadata: { title: string } }
  const booksPath = '/api/v1/books?size=20&media_status=READY'
  await expect.poll(async () => (await call<{ totalElements: number }>(booksPath)).totalElements, { timeout: 30_000 }).toBe(5)
  const { content } = await call<{ content: FixtureBook[] }>(booksPath)
  const byTitle = new Map(content.map(book => [book.metadata.title, book.id]))
  const ids = names.map(name => byTitle.get(name)!)
  expect(ids.every(Boolean)).toBe(true)
  for (const [index, id] of ids.entries()) {
    await call('/api/v1/books/' + id + '/metadata', 'PATCH', {
      releaseDate: `2024-01-0${index + 1}`, releaseDateLock: true,
    })
  }
  await call('/api/v1/books/' + ids[0] + '/read-progress', 'PATCH', { completed: true })
  await call('/api/v2/users', 'POST', { email: reader, password, roles: ['PAGE_STREAMING', 'FILE_DOWNLOAD'] })

  const errors: string[] = []
  async function observe(target: Page) {
    target.on('console', message => {
      if (message.type() === 'error') errors.push(message.text() + ' ' + message.location().url)
    })
    target.on('pageerror', error => errors.push(error.message))
    // The optional scraper isn't configured in the synthetic environment.
    await target.route('**/api/ext/display-titles', route => route.fulfill({ json: { books: {}, series: {} } }))
    await target.route('**/api/ext/ratings', route => route.fulfill({ json: {} }))
  }
  await observe(page)
  async function capture(name: string) {
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    if (process.env.G3_CAPTURE !== '1') return
    const shots = join(repo, 'docs/progress/shots/g3')
    await mkdir(shots, { recursive: true })
    await page.evaluate(async () => {
      await document.fonts.ready
      const visible = [...document.images].filter(image => image.getBoundingClientRect().bottom > 0)
      await Promise.all(visible.map(image => image.decode().catch(() => {})))
    })
    await page.screenshot({ path: join(shots, `${info.project.name}-${name}.jpg`), type: 'jpeg', quality: 80, animations: 'disabled' })
  }

  await login(page, url, admin)
  await page.goto(url + '/readlists')
  const createButton = page.getByRole('button', { name: '新建阅读列表', exact: true })
  await expect(createButton).toBeVisible()
  await createButton.click()
  const create = page.getByRole('dialog', { name: '新建阅读列表' })
  await create.getByLabel('名字', { exact: true }).fill('校园入门')
  await create.getByLabel('加书', { exact: true }).fill(names[0])
  await create.getByRole('button', { name: new RegExp(names[0]) }).click()
  await create.getByRole('button', { name: '创建阅读列表', exact: true }).click()
  await expect(page.getByRole('heading', { name: '校园入门' })).toBeVisible()
  const listUrl = page.url()
  const listPath = '/api/v1' + new URL(listUrl).pathname

  const edit = page.getByRole('button', { name: '编辑', exact: true })
  const finish = page.getByRole('button', { name: '完成', exact: true })
  const rows = page.locator('.toc-item:not(.withheld)')
  const titles = rows.locator('.toc-title b')
  const handles = rows.getByRole('button', { name: /调整.*顺序/ })
  await edit.click()
  for (const name of names.slice(1)) {
    const input = page.getByLabel('加书', { exact: true })
    await input.fill(name)
    await input.press('Enter')
    await expect(titles).toContainText([name])
  }
  await expect(titles).toHaveText(names)
  await page.getByRole('button', { name: '没读过', exact: true }).click()
  await expect(titles).toHaveText(names.slice(1))
  await expect(handles).toHaveCount(0)
  await expect(page.getByText('筛选时不能拖动', { exact: true })).toBeVisible()
  await page.getByLabel('书库', { exact: true }).selectOption(library.id)
  await page.getByLabel('标签', { exact: true }).selectOption('日常')
  await expect(titles).toHaveText(names.slice(1))
  await page.getByLabel('书库', { exact: true }).selectOption('')
  await page.getByLabel('标签', { exact: true }).selectOption('')
  await page.getByRole('button', { name: '全部', exact: true }).click()
  await handles.nth(1).focus()
  await page.keyboard.press('ArrowUp')
  await expect(titles).toHaveText([names[1], names[0], names[2], names[3]])
  await rows.nth(1).evaluate(row => row.scrollIntoView({ block: 'center' }))
  if (info.project.use.hasTouch) {
    const session = await page.context().newCDPSession(page)
    const source = (await handles.first().boundingBox())!
    const target = (await rows.nth(3).boundingBox())!
    const from = { x: source.x + source.width / 2, y: source.y + source.height / 2 }
    const to = { x: target.x + target.width / 2, y: target.y + target.height / 2 }
    await session.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [from] })
    await session.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [to] })
    await session.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    await session.detach()
  } else {
    await handles.first().dragTo(rows.nth(3), { targetPosition: { x: 60, y: 20 } })
  }
  const reordered = [names[0], names[2], names[3], names[1]]
  await expect(titles).toHaveText(reordered)
  await capture('edit')
  const saving = page.waitForResponse(response => response.url() === url + listPath && response.request().method() === 'PATCH')
  await finish.click()
  expect((await saving).ok()).toBe(true)
  await expect(edit).toBeVisible()
  await page.reload()
  await expect(titles).toHaveText(reordered)

  await edit.click()
  await rows.nth(1).getByRole('button', { name: /移除/ }).click()
  await expect(titles).toHaveCount(3)
  await page.getByRole('button', { name: '撤销', exact: true }).click()
  await expect(titles).toHaveText(reordered)
  await edit.click()
  await rows.nth(1).getByRole('button', { name: /移除/ }).click()
  await finish.click()
  await expect(edit).toBeVisible()
  await expect(titles).toHaveText([names[0], names[3], names[1]])

  const download = page.waitForEvent('download')
  await page.getByRole('link', { name: '下载整个列表 ZIP' }).click()
  const zip = await download
  expect(zip.url()).toBe(url + listPath + '/file')
  expect((await readFile((await zip.path())!)).subarray(0, 4).toString('hex')).toBe('504b0304')

  await page.getByRole('button', { name: '改属性', exact: true }).click()
  const properties = page.getByRole('dialog', { name: '改阅读列表属性' })
  await properties.getByLabel('名字', { exact: true }).fill('校园选集')
  await properties.getByLabel('简介', { exact: true }).fill('合成馆藏的精选目录。')
  await properties.getByRole('radio', { name: /按发行日/ }).check()
  await capture('properties')
  async function uploadCover(bookId: string) {
    const cover = await request.get(url + '/api/v1/books/' + bookId + '/thumbnail', { headers })
    expect(cover.ok()).toBe(true)
    const mimeType = cover.headers()['content-type']
    await properties.locator('input[type=file]').setInputFiles({
      name: 'cover.' + mimeType.split('/')[1], mimeType, buffer: await cover.body(),
    })
    await properties.getByRole('button', { name: '保存', exact: true }).click()
    await expect(properties).toBeHidden()
  }
  const propertyButton = page.getByRole('button', { name: '改属性', exact: true })
  const uploadedCovers = () => call<{ id: string; selected: boolean }[]>(listPath + '/thumbnails')
  await uploadCover(ids[1])
  const [firstCover] = await uploadedCovers()
  expect(firstCover.selected).toBe(true)
  await expect(page.getByRole('heading', { name: '校园选集' })).toBeVisible()
  await expect(page.getByText('合成馆藏的精选目录。')).toBeVisible()
  await expect(titles).toHaveText([names[0], names[1], names[3]])
  await edit.click()
  await expect(handles).toHaveCount(0)
  await page.getByRole('button', { name: '撤销', exact: true }).click()
  expect((await call<{ ordered: boolean }>(listPath)).ordered).toBe(false)
  await propertyButton.click()
  await uploadCover(ids[3])
  expect((await uploadedCovers()).find(cover => cover.selected)?.id).not.toBe(firstCover.id)
  await propertyButton.click()
  const coverButtons = properties.getByRole('button', { name: /已上传封面/ })
  await expect(coverButtons).toHaveCount(2)
  await properties.getByRole('button', { name: /已上传封面/, pressed: false }).click()
  await properties.getByRole('button', { name: '保存', exact: true }).click()
  await expect(properties).toBeHidden()
  expect((await uploadedCovers()).find(cover => cover.selected)?.id).toBe(firstCover.id)
  await propertyButton.click()
  const bookCovers = properties.getByRole('button', { name: /^第 \d 本$/ })
  await expect(bookCovers).toHaveCount(3)
  await expect(bookCovers.nth(0)).toHaveAttribute('aria-pressed', 'false')
  await bookCovers.nth(1).click()
  await expect(bookCovers.nth(1)).toHaveAttribute('aria-pressed', 'true')
  await properties.getByRole('button', { name: '保存', exact: true }).click()
  await expect(properties).toBeHidden()
  const afterBook = await uploadedCovers()
  expect(afterBook).toHaveLength(3)
  expect(afterBook.find(cover => cover.selected)?.id).not.toBe(firstCover.id)

  const readerPage = await browser.newPage({ viewport: page.viewportSize()!, colorScheme: info.project.use.colorScheme })
  try {
    await observe(readerPage)
    await login(readerPage, url, reader)
    await readerPage.goto(url + '/readlists')
    await expect(readerPage.getByRole('link', { name: /校园选集/ })).toBeVisible()
    await expect(readerPage.getByRole('button', { name: '新建阅读列表' })).toHaveCount(0)
    await expect(readerPage.getByRole('button', { name: '导入 ComicRack 列表' })).toHaveCount(0)
    await readerPage.goto(listUrl)
    await expect(readerPage.getByRole('link', { name: '下载整个列表 ZIP' })).toBeVisible()
    await expect(readerPage.getByRole('button', { name: '编辑', exact: true })).toHaveCount(0)
    await expect(readerPage.getByRole('button', { name: '改属性' })).toHaveCount(0)
  } finally {
    await readerPage.close()
  }

  await page.getByRole('button', { name: '改属性', exact: true }).click()
  await properties.getByRole('button', { name: '删除这个列表' }).click()
  await expect(page.getByText(/只删除.*列表.*书/)).toBeVisible()
  await page.getByRole('button', { name: '确认删除', exact: true }).click()
  await expect(page).toHaveURL(url + '/readlists')
  expect((await call<{ totalElements: number }>(booksPath)).totalElements).toBe(5)

  await page.getByRole('button', { name: '导入 ComicRack 列表', exact: true }).click()
  await page.getByLabel('选择 .cbl 文件', { exact: true }).setInputFiles({
    name: 'fixture.cbl',
    mimeType: 'application/xml',
    buffer: Buffer.from('<ReadingList><Name>星海顺读</Name><Books>' +
      '<Book Series="夏日水族馆" Number="2"/><Book Series="星降之夜" Number="1"/>' +
      '<Book Series="海上不存在" Number="7"/><Book Series="夏日水族馆" Number="1"/>' +
      '</Books></ReadingList>'),
  })
  await expect(page.getByText('有几本像，选一个', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: /要处理\s*2/ })).toHaveAttribute('aria-pressed', 'true')
  await expect(page.getByRole('button', { name: /全部\s*4/ })).toBeVisible()
  await expect(page.getByText('对上了', { exact: true }).first().locator('..')).toContainText('2')
  await expect(page.getByText('有几本像，选一个', { exact: true }).locator('..')).toContainText('1')
  await expect(page.getByText('没找到', { exact: true }).first().locator('..')).toContainText('1')
  await capture('import')
  await page.getByRole('button', { name: /全部\s*4/ }).click()
  await expect(page.getByRole('list', { name: '书目匹配结果' }).getByRole('listitem')).toHaveCount(4)
  await page.getByRole('combobox', { name: /星降之夜/ }).selectOption(byTitle.get('天文台再版')!)
  await page.getByRole('searchbox', { name: /海上不存在/ }).fill(names[2])
  await page.getByRole('list', { name: '书目匹配结果' }).getByRole('button', { name: '搜索', exact: true }).click()
  await page.getByRole('list', { name: '搜书结果' }).getByRole('button', { name: new RegExp(names[2]) }).click()
  await page.getByRole('button', { name: /跳过/ }).click()
  await page.getByRole('button', { name: '下一步：命名' }).click()
  await expect(page.getByLabel('名字', { exact: true })).toHaveValue('星海顺读')
  await page.getByLabel('简介', { exact: true }).fill('来自 ComicRack')
  await page.getByRole('button', { name: '创建阅读列表', exact: true }).click()
  await expect(page.getByRole('heading', { name: '星海顺读' })).toBeVisible()
  await expect(titles).toHaveText([names[1], '天文台再版', names[0]])
  expect(errors).toEqual([])
})
