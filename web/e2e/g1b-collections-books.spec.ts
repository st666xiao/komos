import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { repo, test } from './server'

const admin = 'g1b-admin@example.test'
const reader = 'g1b-reader@example.test'
const password = 'Fixture-only-password-42'

async function seed(request: APIRequestContext, server: { url: string; shelf: string }) {
  const claimed = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': admin, 'X-Komga-Password': password },
  })
  expect(claimed.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(admin + ':' + password).toString('base64') }
  async function call<T = unknown>(path: string, method = 'GET', data?: unknown): Promise<T> {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), path + ' ' + response.status()).toBe(true)
    return (response.status() === 204 ? undefined : response.json()) as T
  }

  const root = join(dirname(server.shelf), 'g1b-library')
  execFileSync('python3', [join(repo, 'web/e2e/generate-g1b.py'), root])
  const library = await call<{ id: string }>('/api/v1/libraries', 'POST', { name: '海风馆藏', root })
  await expect.poll(
    async () => (await call<{ totalElements: number }>('/api/v1/books?size=1&media_status=READY')).totalElements,
    { timeout: 30_000 },
  ).toBe(65)

  const seriesPage = await call<{ content: { id: string; name: string; metadata: { title: string } }[] }>(
    '/api/v1/series?size=20&deleted=false',
  )
  const booksPage = await call<{ content: { id: string; seriesId: string; metadata: { title: string }; media: { pagesCount: number } }[] }>(
    '/api/v1/books?size=80&media_status=READY',
  )
  await call('/api/v2/users', 'POST', {
    email: reader,
    password,
    roles: ['PAGE_STREAMING'],
  })
  return {
    libraryId: library.id,
    series: seriesPage.content,
    books: booksPage.content,
    call,
  }
}

async function login(page: Page, url: string, email: string) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
}

test('G1b 合集维护、书墙多选动作与按单本浏览使用真后端', async ({ page, browser, server, request }, info) => {
  test.setTimeout(120_000)
  const { libraryId, series, books, call } = await seed(request, server)
  const byTitle = (title: string) => series.find(item => item.metadata.title === title)!
  const aquarium = byTitle('夏日水族馆')
  const starNight = byTitle('星降之夜')
  const studio = byTitle('海边画室')
  const longRun = byTitle('长篇连载')
  const topBook = books.find(item => item.media.pagesCount === 20)!

  // Mark one 20-page book read so read_status=UNREAD filters it out cleanly.
  await call('/api/v1/books/' + topBook.id + '/read-progress', 'PATCH', { completed: true })

  const errors: string[] = []
  function observe(target: Page) {
    target.on('console', message => {
      if (message.type() === 'error' && !(
        /\b503\b/.test(message.text()) && /\/api\/ext\//.test(message.location().url)
      )) errors.push(message.text() + ' ' + message.location().url)
    })
    target.on('pageerror', error => errors.push(error.message))
  }
  observe(page)

  const shots = join(repo, 'docs/progress/shots/g1b')
  async function capture(name: string, target = page) {
    expect(await target.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    if (process.env.G1B_CAPTURE !== '1') return
    await mkdir(shots, { recursive: true })
    await target.evaluate(() => document.fonts.ready.then(() => undefined))
    await target.evaluate(async () => {
      const visible = [...document.images].filter(image => {
        const rect = image.getBoundingClientRect()
        return rect.top < innerHeight && rect.bottom > 0
      })
      await Promise.all(visible.map(image => image.decode().catch(() => {})))
    })
    await target.screenshot({
      path: join(shots, `${info.project.name}-${name}.jpg`),
      type: 'jpeg',
      quality: 80,
      animations: 'disabled',
    })
  }

  await login(page, server.url, admin)

  // 1. Create collection from /collections page (start with 1 series: longRun)
  await page.goto(server.url + '/collections')
  await page.getByRole('button', { name: '新建合集', exact: true }).click()
  const createDialog = page.getByRole('dialog', { name: '新建合集' })
  await expect(createDialog).toBeVisible()
  await createDialog.getByLabel('合集名称', { exact: true }).fill('初夏合集')
  await createDialog.getByLabel(longRun.metadata.title).check()
  await createDialog.getByRole('button', { name: '创建合集', exact: true }).click()
  await expect(createDialog).toBeHidden()
  await expect(page.getByRole('link', { name: /初夏合集/ })).toBeVisible()

  // Rename collection in detail edit mode
  await page.getByRole('link', { name: /初夏合集/ }).click()
  await expect(page.getByRole('heading', { name: '初夏合集', exact: true })).toBeVisible()
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await page.getByRole('button', { name: '改名', exact: true }).click()
  await page.getByLabel('合集新名称', { exact: true }).fill('夏日特辑')
  await page.getByRole('button', { name: '保存名称', exact: true }).click()
  await expect(page.getByRole('heading', { name: '夏日特辑', exact: true })).toBeVisible()
  const createdColl = (await call<{ content: { id: string; name: string; seriesIds: string[]; ordered: boolean }[] }>('/api/v1/collections?unpaged=true'))
    .content.find(c => c.name === '夏日特辑')!
  expect(createdColl).toBeTruthy()

  // 2. Shelf management mode: multi-select 3 series -> bulk edit metadata, then multi-select 1 series -> add to collection
  await page.goto(server.url + '/libraries/' + encodeURIComponent(libraryId))
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  for (const item of [aquarium, starNight, studio]) {
    await page.getByRole('button', { name: `选择 ${item.metadata.title}`, exact: true }).click()
  }
  const selBar = page.getByTestId('shelf-selbar')
  await expect(selBar).toContainText('已选 3 部')

  await selBar.getByRole('button', { name: '编辑元数据', exact: true }).click()
  const bulkDrawer = page.getByRole('dialog', { name: /批量编辑系列/ })
  await expect(bulkDrawer).toBeVisible()
  await bulkDrawer.getByLabel('状态', { exact: true }).selectOption('ENDED')
  await bulkDrawer.getByRole('tab', { name: /标签与类型/ }).click()
  const tagInput = bulkDrawer.getByLabel('标签', { exact: true })
  await tagInput.fill('精选')
  await tagInput.press('Enter')
  await bulkDrawer.getByRole('button', { name: '保存', exact: true }).click()
  await expect(bulkDrawer).toBeHidden()

  for (const item of [aquarium, starNight, studio]) {
    const updated = await call<{ metadata: { status: string; statusLock: boolean; tags: string[]; tagsLock: boolean } }>(
      '/api/v1/series/' + item.id,
    )
    expect(updated.metadata.status).toBe('ENDED')
    expect(updated.metadata.statusLock).toBe(true)
    expect(updated.metadata.tags).toContain('精选')
    expect(updated.metadata.tagsLock).toBe(true)
  }

  // Add series #1 (夏日水族馆) from shelf selection to collection + capture add-to-collection
  await page.getByRole('button', { name: `选择 ${aquarium.metadata.title}`, exact: true }).click()
  await expect(selBar).toContainText('已选 1 部')
  await selBar.getByRole('button', { name: '加入合集', exact: true }).click()
  const addPop = page.getByRole('dialog', { name: '加入合集' })
  await expect(addPop).toBeVisible()
  await addPop.getByLabel(/夏日特辑/).check()
  await capture('add-to-collection')
  await addPop.getByRole('button', { name: '加入 1 部', exact: true }).click()
  await expect(addPop).toBeHidden()

  // 3. Add series #2 (星降之夜) via SeriesDetail management menu
  await page.goto(server.url + '/series/' + starNight.id)
  await page.getByRole('button', { name: '⋯ 管理' }).click()
  await page.getByRole('button', { name: '加入合集', exact: true }).click()
  await expect(addPop).toBeVisible()
  await addPop.getByLabel(/夏日特辑/).check()
  await addPop.getByRole('button', { name: /加入 .* 部/ }).click()
  await expect(addPop).toBeHidden()

  // 4. Collection maintenance: add 3rd series by typing in addbar, drag & keyboard reorder, reload, switch sort, remove, reader check, delete
  await page.goto(server.url + '/collections/' + createdColl.id)
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  const addInput = page.getByLabel('加系列', { exact: true })
  await addInput.fill(studio.metadata.title)
  await addInput.press('Enter')
  await expect(page.locator('.mgrid .m')).toHaveCount(4)

  // Switch to manual ordering, reorder via keyboard and capture edit state
  await page.getByRole('button', { name: '手动排序', exact: true }).click()
  const thirdCard = page.locator('.mgrid .m').nth(2)
  await thirdCard.locator('.handle').focus()
  await page.keyboard.press('ArrowUp')
  await capture('collection-edit')
  await page.getByRole('button', { name: '完成', exact: true }).click()

  const orderBeforeReload = await page.locator('.mgrid .m .t').allTextContents()
  await page.reload()
  await expect(page.locator('.mgrid .m .t')).toHaveText(orderBeforeReload)

  // Drag handle test + name sort hiding handles + remove one series
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  const beforeDrag = await page.locator('.mgrid .m .t').allTextContents()
  await page.locator('.mgrid .m').nth(0).locator('.handle').dragTo(page.locator('.mgrid .m').nth(2))
  await expect(page.locator('.mgrid .m .t').nth(2)).toContainText(beforeDrag[0].replace(/^\d+\.\s*/, ''))
  await page.getByRole('button', { name: '按名字', exact: true }).click()
  await expect(page.locator('.mgrid .m .handle')).toHaveCount(0)
  await page.locator('.mgrid .m').first().locator('.rm').click()
  await expect(page.locator('.mgrid .m')).toHaveCount(3)
  await page.getByRole('button', { name: '完成', exact: true }).click()

  // Non-admin user sees no edit or create controls
  const readerCtx = await browser.newContext({
    viewport: page.viewportSize()!,
    colorScheme: info.project.name.endsWith('-dark') ? 'dark' : 'light',
  })
  try {
    const readerPage = await readerCtx.newPage()
    observe(readerPage)
    await login(readerPage, server.url, reader)
    await readerPage.goto(server.url + '/collections')
    await expect(readerPage.getByRole('link', { name: /夏日特辑/ })).toBeVisible()
    await expect(readerPage.getByRole('button', { name: '新建合集' })).toHaveCount(0)
    await readerPage.goto(server.url + '/collections/' + createdColl.id)
    await expect(readerPage.getByRole('heading', { name: '夏日特辑', exact: true })).toBeVisible()
    await expect(readerPage.getByRole('button', { name: '编辑' })).toHaveCount(0)
  } finally {
    await readerCtx.close()
  }

  // Admin deletes collection
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await page.getByRole('button', { name: '删除合集', exact: true }).click()
  await page.getByRole('button', { name: '确认删除', exact: true }).click()
  await expect(page).toHaveURL(server.url + '/collections')
  await expect(page.getByRole('link', { name: /夏日特辑/ })).toHaveCount(0)

  // 5. Library books tab: count badge 65, sort by pagesCount, unread filter, scroll load 60 -> 65, multi-select add to readlist
  await page.goto(server.url + '/libraries/' + encodeURIComponent(libraryId))
  const booksTab = page.getByRole('navigation', { name: '书墙与筛选' }).getByRole('link', { name: /单本/ })
  await expect(booksTab).toContainText('65')
  await booksTab.click()
  await expect(page).toHaveURL(server.url + '/libraries/' + encodeURIComponent(libraryId) + '/books')
  await expect(page.locator('.books .bk')).toHaveCount(60)
  await capture('library-books')

  await page.getByRole('button', { name: '页数', exact: true }).click()
  await expect(page.locator('.books .bk').first()).toContainText('第 59 卷')

  await page.getByRole('button', { name: '没读过', exact: true }).click()
  await expect(page.locator('.books .bk')).toHaveCount(60)
  await expect(page.locator('.books .bk').first()).not.toContainText('第 59 卷')

  // Scroll to load remaining 4 unread books (total 64 unread)
  await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight))
  await expect(page.locator('.books .bk')).toHaveCount(64, { timeout: 15_000 })

  // Multi-select 2 books and add to new readlist
  await page.evaluate(() => window.scrollTo(0, 0))
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await page.locator('.books .bk').nth(0).getByRole('button', { name: /选择/ }).click()
  await page.locator('.books .bk').nth(1).getByRole('button', { name: /选择/ }).click()
  const bookSelBar = page.getByTestId('books-selbar')
  await expect(bookSelBar).toContainText('已选 2 本')
  await bookSelBar.getByRole('button', { name: '加入阅读列表', exact: true }).click()
  const rlPop = page.getByRole('dialog', { name: '加入阅读列表' })
  await expect(rlPop).toBeVisible()
  await rlPop.getByPlaceholder('新列表名').fill('单本测试清单')
  await rlPop.getByRole('button', { name: '新建并加入', exact: true }).click()
  await expect(rlPop).toBeHidden()

  const readlists = (await call<{ content: { id: string; name: string; bookIds: string[] }[] }>('/api/v1/readlists?unpaged=true')).content
  const createdRl = readlists.find(rl => rl.name === '单本测试清单')
  expect(createdRl?.bookIds.length).toBe(2)

  // Ensure longRun series is referenced to avoid unused warning
  expect(longRun.id).toBeTruthy()
  expect(errors).toEqual([])
})

test('S4 §9 登录页的忘记密码打开旧端官方帮助', async ({ page, server, request }) => {
  const claimed = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': admin, 'X-Komga-Password': password },
  })
  expect(claimed.ok()).toBe(true)
  await page.goto(server.url + '/login')
  const help = page.getByRole('link', { name: /忘记密码/ })
  await expect(help).toBeVisible()
  await expect(help).toHaveAttribute('href', 'https://komga.org/docs/faq#i-forgot-my-password')
  await expect(help).toHaveAttribute('target', '_blank')
})

test('S4 §9 普通账号筛选合集现有成员，可清空且合集成员顺序不变', async ({ page, server, request }) => {
  const { series, call } = await seed(request, server)
  const first = series.find(row => row.metadata.title === '夏日水族馆')!
  const second = series.find(row => row.metadata.title === '星降之夜')!
  const outside = series.find(row => row.metadata.title === '海边画室')!
  for (const row of [first, outside]) {
    await call('/api/v1/series/' + row.id + '/metadata', 'PATCH', { tags: ['S4 合集筛选'], tagsLock: true })
  }
  const seriesIds = [second.id, first.id]
  const collection = await call<{ id: string }>('/api/v1/collections', 'POST', {
    name: '合成合集筛选', ordered: true, seriesIds,
  })

  await login(page, server.url, reader)
  await page.goto(server.url + '/collections/' + collection.id)
  await expect(page.getByRole('heading', { name: '合成合集筛选', exact: true })).toBeVisible()
  const members = () => page.locator('a.series-card').evaluateAll(cards => cards.map(card => card.getAttribute('href')))
  await expect.poll(members).toEqual(seriesIds.map(id => '/series/' + id))
  await page.getByRole('button', { name: '筛选', exact: true }).click()
  const drawer = page.getByRole('complementary', { name: '筛选', exact: true })
  await drawer.getByRole('button', { name: /^S4 合集筛选/i }).click()
  await expect.poll(members).toEqual(['/series/' + first.id])
  await drawer.getByRole('button', { name: '清空', exact: true }).click()
  await expect.poll(members).toEqual(seriesIds.map(id => '/series/' + id))
  expect((await call<{ seriesIds: string[] }>('/api/v1/collections/' + collection.id)).seriesIds).toEqual(seriesIds)
})

test('受限合集禁用成员写入，仍可改名', async ({ page, server, request }) => {
  const { series, call } = await seed(request, server)
  const seriesIds = series.slice(0, 2).map(item => item.id)
  const collection = await call<{ id: string }>('/api/v1/collections', 'POST', {
    name: '合成受限合集', ordered: true, seriesIds,
  })
  const path = `/api/v1/collections/${collection.id}`
  await login(page, server.url, admin)
  // 管理员视图模拟服务端报告部分条目不可见，仍保留编辑权限。
  await page.route(`**${path}`, async route => {
    if (route.request().method() !== 'GET') return route.continue()
    const response = await route.fetch()
    await route.fulfill({ response, json: { ...await response.json(), filtered: true, seriesIds: seriesIds.slice(0, 1) } })
  })
  await page.goto(server.url + '/collections/' + collection.id)
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await expect(page.getByText('当前视图有隐藏或受限条目，无法安全保存成员改动。')).toBeVisible()
  for (const button of await page.locator('.mgrid .handle, .mgrid .rm').all()) await expect(button).toBeDisabled()
  await expect(page.locator('#coll-add-series')).toBeDisabled()
  await expect(page.getByRole('button', { name: '改名', exact: true })).toBeEnabled()
  await expect(page.getByRole('button', { name: '手动排序', exact: true })).toBeEnabled()
  expect((await call<{ seriesIds: string[] }>(path)).seriesIds).toEqual(seriesIds)
})
