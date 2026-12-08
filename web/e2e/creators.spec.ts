import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { repo, test } from './server'

const adminEmail = 'creators-admin@example.test'
const readerEmail = 'creators-reader@example.test'
const password = 'Fixture-only-password-42'

async function seed(request: APIRequestContext, server: { url: string; shelf: string }) {
  const claim = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': adminEmail, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(adminEmail + ':' + password).toString('base64') }
  async function call<T = any>(path: string, method = 'GET', data?: unknown): Promise<T> {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), path + ' ' + response.status()).toBe(true)
    return response.status() === 204 ? (undefined as T) : response.json()
  }

  const root = join(dirname(server.shelf), 'creators-lib')
  execFileSync('python3', [join(repo, 'web/e2e/generate-creators.py'), root])
  await call('/api/v1/libraries', 'POST', { name: '同人書庫', root })

  let books: { id: string; seriesId: string; name: string; url: string }[] = []
  await expect.poll(async () => {
    const res = await call<{ content: typeof books }>('/api/v1/books?size=100&media_status=READY')
    books = res.content
    return books.length
  }, { timeout: 30_000 }).toBe(69)

  const readTarget = books.find(b => b.url.includes('夏の終わりのアクアリウム'))!
  await call(`/api/v1/books/${readTarget.id}/read-progress`, 'PATCH', { completed: true })

  await call('/api/v2/users', 'POST', {
    email: readerEmail,
    password,
    roles: ['PAGE_STREAMING'],
  })
  const otherBook = books.find(b => b.url.includes('海辺のアトリエ'))!
  const readlist = await call<{ id: string }>('/api/v1/readlists', 'POST', {
    name: '作者书单',
    summary: '',
    ordered: true,
    bookIds: [otherBook.id],
  })

  return { call, books, readTarget, readlist }
}

async function login(page: Page, url: string, email: string) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
}

test('作者与社团索引、详情、活动分组、别名合并与权限过滤', async ({ page, browser, server, request }, info) => {
  const { call, readTarget, readlist } = await seed(request, server)
  const errors: string[] = []
  function observe(target: Page) {
    target.on('pageerror', err => errors.push(err.message))
    target.on('console', msg => {
      if (msg.type() === 'error' && !(/\b503\b/.test(msg.text()) && /\/api\/ext\//.test(msg.location().url))) {
        errors.push(msg.text() + ' ' + msg.location().url)
      }
    })
  }
  observe(page)

  await page.route('**/api/ext/display-titles', route => route.fulfill({ json: { books: {}, series: {} } }))
  await page.route('**/api/ext/ratings', route => route.fulfill({ json: {} }))

  const shots = join(repo, 'docs/progress/shots/m7c')
  async function capture(name: string, target = page) {
    expect(await target.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true)
    if (process.env.M7C_CAPTURE !== '1') return
    await mkdir(shots, { recursive: true })
    await target.evaluate(async () => {
      await document.fonts.ready
      const visible = [...document.images].filter(img => {
        const rect = img.getBoundingClientRect()
        return rect.top < innerHeight && rect.bottom > 0
      })
      await Promise.all(visible.map(img => img.decode().catch(() => {})))
    })
    await target.screenshot({
      path: join(shots, `${info.project.name}-${name}.jpg`),
      type: 'jpeg',
      quality: 80,
      animations: 'disabled',
    })
  }

  await login(page, server.url, adminEmail)

  // 1. 书库标签进作者索引、滚动加载、排序、切社团
  await page.goto(server.url + '/libraries/all')
  const nav = page.getByRole('navigation', { name: '书墙与筛选' })
  await expect(nav.getByRole('link', { name: /作者/ })).toContainText('64')
  await expect(nav.getByRole('link', { name: /社团/ })).toContainText('63')
  await nav.getByRole('link', { name: /作者/ }).click()
  await expect(page).toHaveURL(server.url + '/creators/authors')
  const cards = page.locator('a.person')
  await expect(cards).toHaveCount(60)
  await expect(cards.first()).toContainText('水野みずの')
  await capture('authors-index')

  // 滚底自动加载
  await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight))
  await expect(cards).toHaveCount(64)

  // 排序：名字
  await page.getByRole('button', { name: '名字', exact: true }).click()
  await expect(cards.first()).toContainText('Aoi_01')

  // 切社团索引
  await nav.getByRole('link', { name: /社团/ }).click()
  await expect(page).toHaveURL(server.url + '/creators/circles')
  await expect(cards).toHaveCount(60)
  await expect(cards.first()).toContainText('みずのみず堂')
  await capture('circles-index')

  // 2. 系列页与单本页、搜索页链接进作者页 / 社团页
  await page.goto(server.url + '/series/' + readTarget.seriesId)
  await page.locator('.fr-facts').getByRole('link', { name: '水野みずの', exact: true }).click()
  await expect(page).toHaveURL(/\/authors\/%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE/)

  await page.goto(server.url + '/series/' + readTarget.seriesId)
  await page.locator('.fr-facts').getByRole('link', { name: 'みずのみず堂', exact: true }).click()
  await expect(page).toHaveURL(/\/circles\/%E3%81%BF%E3%81%9A%E3%81%AE%E3%81%BF%E3%81%9A%E5%A0%82/)

  await page.goto(server.url + '/books/' + readTarget.id)
  await page.locator('.book-series').getByRole('link', { name: '水野みずの', exact: true }).click()
  await expect(page).toHaveURL(/\/authors\/%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE/)

  await page.goto(server.url + '/search?q=' + encodeURIComponent('水野みずの'))
  await page.getByRole('button', { name: /^作者 ?[0-9]/ }).click()
  await page.locator('.terms').getByRole('link', { name: /水野みずの/ }).click()
  await expect(page).toHaveURL(/\/authors\/%E6%B0%B4%E9%87%8E%E3%81%BF%E3%81%9A%E3%81%AE/)

  // 3. 作者页：统计、作品/单本、未读筛选、从没读过的开始、加入阅读列表
  await expect(page.locator('.stats')).toContainText('6本')
  await expect(page.locator('.stats')).toContainText('5部作品')
  await expect(page.locator('.stats')).toContainText('1本读过')
  await capture('author-detail')

  await expect(page.locator('a.work')).toHaveCount(5)
  await page.getByRole('button', { name: '按单本', exact: true }).click()
  await expect(page.locator('a.wrow')).toHaveCount(6)
  await page.getByRole('button', { name: '没读过', exact: true }).click()
  await expect(page.locator('a.wrow')).toHaveCount(5)
  await page.getByRole('button', { name: '全部', exact: true }).click()

  // 加入阅读列表
  await page.getByRole('button', { name: '加入阅读列表', exact: true }).click()
  await page.getByRole('button', { name: '保存', exact: true }).click()
  await expect(page.getByRole('status')).toContainText('已把 6 本加入阅读列表')
  const updatedList = await call<{ bookIds: string[] }>(`/api/v1/readlists/${readlist.id}`)
  expect(updatedList.bookIds).toHaveLength(7)

  // 从没读过的开始
  const startUnread = page.getByRole('link', { name: /从没读过的开始 · 5 本/ })
  const href = await startUnread.getAttribute('href')
  expect(href).toMatch(/^\/books\//)
  expect(href).not.toContain(readTarget.id)
  await startUnread.click()
  await expect(page).toHaveURL(new RegExp(`/books/`))

  // 4. 合并别名对话框 + 兼容接口不变 + 搜别名 + 拆开
  await page.goto(server.url + '/authors/' + encodeURIComponent('水野みずの'))
  await page.getByRole('button', { name: '合并别名…', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: '合并别名' })
  await expect(dialog).toBeVisible()
  await expect(dialog.getByLabel('みずの', { exact: true })).toBeChecked()
  await expect(dialog.getByLabel('水野', { exact: true })).not.toBeChecked()
  await expect(dialog).toContainText('「水野」和这位作者没有共同社团')
  await capture('merge-dialog')

  await dialog.getByRole('button', { name: '合并 2 个名字', exact: true }).click()
  await expect(dialog).toBeHidden()
  await expect(page.locator('.aka-row')).toContainText('みずの')
  await expect(page.locator('.stats')).toContainText('7本')

  // 兼容接口保持原始未合并名
  const compatAuthors = await call<{ name: string }[]>('/api/v1/authors')
  expect(compatAuthors.some(a => a.name === 'みずの')).toBe(true)
  expect(compatAuthors.some(a => a.name === '水野みずの')).toBe(true)

  // 索引搜别名
  await page.goto(server.url + '/creators/authors')
  await page.getByRole('searchbox', { name: '找作者，别名也能搜到' }).fill('みずの')
  await expect(cards).toHaveCount(1)
  await expect(cards.first()).toContainText('水野みずの')
  await expect(cards.first()).toContainText('也写作 みずの')

  // 5. 社团页按活动分组
  await page.goto(server.url + '/circles/' + encodeURIComponent('みずのみず堂'))
  await expect(page.locator('.stats')).toContainText('7本')
  await expect(page.locator('.stats')).toContainText('C105')
  await expect(page.locator('.event-heading').filter({ hasText: 'C105' })).toBeVisible()
  await expect(page.locator('.event-heading').filter({ hasText: 'COMIC1☆24' })).toBeVisible()
  await expect(page.locator('.event-heading').filter({ hasText: 'C104' })).toBeVisible()
  await expect(page.locator('.event-heading').filter({ hasText: '其他' })).toBeVisible()
  await capture('circle-detail')

  // 6. 普通用户看不到合并别名和拆开
  const userCtx = await browser.newContext({
    viewport: page.viewportSize()!,
    colorScheme: info.project.name.endsWith('-dark') ? 'dark' : 'light',
  })
  try {
    const userPage = await userCtx.newPage()
    observe(userPage)
    await userPage.route('**/api/ext/display-titles', route => route.fulfill({ json: { books: {}, series: {} } }))
    await userPage.route('**/api/ext/ratings', route => route.fulfill({ json: {} }))
    await login(userPage, server.url, readerEmail)
    await userPage.goto(server.url + '/authors/' + encodeURIComponent('水野みずの'))
    await expect(userPage.getByRole('heading', { level: 1, name: '水野みずの' })).toBeVisible()
    await expect(userPage.locator('.aka-row')).toContainText('みずの')
    await expect(userPage.getByRole('button', { name: '合并别名…' })).toHaveCount(0)
    await expect(userPage.getByRole('button', { name: '拆开' })).toHaveCount(0)
    await userPage.goto(server.url + '/circles/' + encodeURIComponent('みずのみず堂'))
    await expect(userPage.getByRole('heading', { level: 1, name: 'みずのみず堂' })).toBeVisible()
    await expect(userPage.getByRole('button', { name: '合并别名…' })).toHaveCount(0)
  } finally {
    await userCtx.close()
  }

  // 7. 管理员在作者页拆开别名并恢复
  await page.goto(server.url + '/authors/' + encodeURIComponent('水野みずの'))
  await page.locator('.aka-row .alias').filter({ hasText: 'みずの' }).click()
  await page.getByRole('button', { name: '拆开', exact: true }).click()
  await expect(page.locator('.aka-row')).toHaveCount(0)
  await expect(page.locator('.stats')).toContainText('6本')

  expect(errors).toEqual([])
})
