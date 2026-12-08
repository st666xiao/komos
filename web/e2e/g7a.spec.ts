import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { dirname, join } from 'node:path'
import { pendingProgressKey } from '../src/lib/reader-progress'
import { captureG7a, observeG7a } from './g7a-capture'
import { repo, test } from './server'

const adminEmail = 'g7a-admin@example.test'
const limitedEmail = 'g7a-limited@example.test'
const password = 'Fixture-only-password-42'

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

test('今日刊追更与刚读完：扫描更新、四态提示、系列定位、开关与书库权限', async ({ page, browser, server, request }, info) => {
  const errors = observeG7a(page)
  const call = await apiHelper(request, server.url)
  const base = dirname(server.shelf)
  const mainShelf = join(base, 'g7a-main')
  const privateShelf = join(base, 'g7a-private')
  execFileSync('python3', [join(repo, 'web/e2e/generate-g7a.py'), 'init-home', mainShelf, privateShelf])

  const mainLib = await call('/api/v1/libraries', 'POST', { name: '主书库', root: mainShelf })
  const privateLib = await call('/api/v1/libraries', 'POST', { name: '私有书库', root: privateShelf })
  await expect.poll(async () => (await call('/api/v1/books?size=50&media_status=READY&deleted=false')).content.length, { timeout: 20_000 }).toBe(9)

  const allBooks = (await call('/api/v1/books?size=50&media_status=READY&deleted=false')).content as {
    id: string; seriesId: string; libraryId: string; metadata: { title: string; number: string }
  }[]
  const byTitle = (t: string) => allBooks.find(b => b.metadata.title === t)!

  const a1 = byTitle('海港町物语 第 1 卷')
  const b1 = byTitle('未读测试系列 第 1 卷')
  const c1 = byTitle('星屑邮局 第 1 卷')
  const d1 = byTitle('月下的图书馆 第 1 卷')
  const d2 = byTitle('月下的图书馆 第 2 卷')
  const e1 = byTitle('夏日短篇合集')
  const f1 = byTitle('冬季短篇集 上')
  const priv1 = byTitle('私有书库 第 1 卷')

  await call(`/api/v1/series/${e1.seriesId}/metadata`, 'PATCH', { status: 'ENDED', statusLock: true })
  // 先只读完单卷/无未读新卷的系列，确保「追更」初始确定为空
  for (const b of [a1, d1, e1, f1, priv1]) {
    await call(`/api/v1/books/${b.id}/read-progress`, 'PATCH', { completed: true })
  }
  await call(`/api/v1/books/${d2.id}/read-progress`, 'PATCH', { page: 1, completed: false })

  await call('/api/v2/users', 'POST', {
    email: limitedEmail,
    password,
    roles: ['PAGE_STREAMING'],
    sharedLibraries: { all: false, libraryIds: [mainLib.id] },
  })

  await page.route('**/api/ext/display-titles', route => route.fulfill({ json: { books: {}, series: {} } }))
  await page.route('**/api/ext/ratings', route => route.fulfill({ json: {} }))

  const emptyFollowingRes = page.waitForResponse(
    res => res.url().includes('/api/rr/v1/home/following') && res.status() === 200,
  )
  await login(page, server.url)
  await emptyFollowingRes
  // 无追更内容时整栏不显示
  await expect(page.getByRole('region', { name: '追更' })).toHaveCount(0)
  const finishedSec = page.getByRole('region', { name: '刚读完' })
  await expect(finishedSec).toBeVisible()
  await expect(finishedSec.getByText('下一卷在读')).toBeVisible()
  await expect(finishedSec.getByText('已完结')).toBeVisible()
  await expect(finishedSec.getByText('下册未到').first()).toBeVisible()

  // 再读完系列 C 第 1 卷（接第 2 卷）并新增系列 A 的第 2、3 卷扫描
  await call(`/api/v1/books/${c1.id}/read-progress`, 'PATCH', { completed: true })
  execFileSync('python3', [join(repo, 'web/e2e/generate-g7a.py'), 'add-follow', mainShelf])
  await call(`/api/v1/libraries/${mainLib.id}/scan`, 'POST')
  await expect.poll(async () => (await call(`/api/v1/series/${a1.seriesId}/books?unpaged=true`)).content.length, { timeout: 20_000 }).toBe(3)
  const aBooks = (await call(`/api/v1/series/${a1.seriesId}/books?unpaged=true&sort=metadata.numberSort,asc`)).content as { id: string; metadata: { number: string } }[]
  const a2 = aBooks.find(b => b.metadata.number === '2')!

  await page.reload()
  await expect(finishedSec.getByText('接第 2 卷').first()).toBeVisible()
  const followingSec = page.getByRole('region', { name: '追更' })
  await expect(followingSec).toBeVisible()
  await expect(followingSec.getByText('+2 卷')).toBeVisible()
  await expect(followingSec.getByText('海港町物语')).toBeVisible()
  await expect(followingSec.getByText('未读测试系列')).toHaveCount(0)

  await followingSec.scrollIntoViewIfNeeded()
  await captureG7a(page, info, 'home-follow-finished')

  // 点追更卡片跳系列页并定位到第 2 卷
  await followingSec.getByRole('link', { name: /海港町物语/ }).click()
  await expect(page).toHaveURL(new RegExp(`/series/${a1.seriesId}\\?focusBook=${a2.id}`))
  await expect(page.locator(`.volume-row[data-focused="true"]`)).toContainText('海港町物语 第 2 卷')

  // 到「我的 -> 显示与书库」关掉两个开关
  await page.goto(server.url + '/me/display')
  const followSw = page.getByRole('switch', { name: '今日刊显示「追更」' })
  const finSw = page.getByRole('switch', { name: '今日刊显示「刚读完」' })
  await expect(followSw).toHaveAttribute('aria-checked', 'true')
  await expect(finSw).toHaveAttribute('aria-checked', 'true')
  await followSw.click()
  await finSw.click()
  await page.getByRole('button', { name: '保存', exact: true }).click()
  await expect(page.getByText('已保存')).toBeVisible()

  await page.goto(server.url + '/')
  await expect(page.getByRole('region', { name: '追更' })).toHaveCount(0)
  await expect(page.getByRole('region', { name: '刚读完' })).toHaveCount(0)

  // 开回开关
  await page.goto(server.url + '/me/display')
  await page.getByRole('switch', { name: '今日刊显示「追更」' }).click()
  await page.getByRole('switch', { name: '今日刊显示「刚读完」' }).click()
  await page.getByRole('button', { name: '保存', exact: true }).click()
  await expect(page.getByText('已保存')).toBeVisible()

  // 无权限书库不会泄露给受限用户
  const limitedCtx = await browser.newContext({ viewport: page.viewportSize()!, colorScheme: info.project.use.colorScheme, hasTouch: info.project.use.hasTouch })
  try {
    const lp = await limitedCtx.newPage()
    const lErrors = observeG7a(lp)
    await lp.route('**/api/ext/display-titles', route => route.fulfill({ json: { books: {}, series: {} } }))
    await lp.route('**/api/ext/ratings', route => route.fulfill({ json: {} }))
    await login(lp, server.url, limitedEmail)
    await expect(lp.getByText('私有书库')).toHaveCount(0)
    await expect(lp.getByRole('region', { name: '刚读完' })).toHaveCount(0)
    expect(lErrors).toEqual([])
  } finally {
    await limitedCtx.close()
  }

  expect(errors).toEqual([])
})

test('EPUB 上下册：末页浮卡、阅读列表上下文、抽屉卷册与离线切卷', async ({ page, context, server, request }, info) => {
  const errors = observeG7a(page)
  const call = await apiHelper(request, server.url)
  const epubShelf = join(dirname(server.shelf), 'g7a-epub')
  execFileSync('python3', [join(repo, 'web/e2e/generate-g7a.py'), 'epub', epubShelf])

  await call('/api/v1/libraries', 'POST', { name: 'EPUB 卷册库', root: epubShelf })
  await expect.poll(async () => (await call('/api/v1/books?size=20&media_status=READY&deleted=false')).content.length, { timeout: 20_000 }).toBe(4)

  const books = (await call('/api/v1/books?size=20&media_status=READY&deleted=false')).content as {
    id: string; seriesId: string; metadata: { title: string }
  }[]
  const v1 = books.find(b => b.metadata.title === '北方铁道纪行 · 第 1 卷')!
  const v2 = books.find(b => b.metadata.title === '北方铁道纪行 · 第 2 卷')!
  const v3 = books.find(b => b.metadata.title === '北方铁道纪行 · 第 3 卷')!
  const snow = books.find(b => b.metadata.title === '雪国手帖')!

  const readlist = await call('/api/v1/readlists', 'POST', {
    name: '冬天读的书',
    ordered: true,
    bookIds: [v1.id, snow.id],
  })

  await login(page, server.url)
  await page.goto(`${server.url}/books/${v1.id}/read/epub`)
  await expect(page.locator('.epub-reader[data-ready="true"]')).toBeVisible()

  // 翻到末页浮出下一卷卡片
  await page.keyboard.press('End')
  const endcard = page.locator('.epub-endcard')
  await expect(endcard).toBeVisible()
  await expect(endcard).toContainText('北方铁道纪行 · 第 2 卷')
  await captureG7a(page, info, 'epub-endcard')

  // 往回翻自动收起
  await page.keyboard.press('Home')
  await expect(endcard).toHaveCount(0)

  // 再回末页重现并可关闭
  await page.keyboard.press('End')
  await expect(endcard).toBeVisible()
  await endcard.getByRole('button', { name: '关闭' }).click()
  await expect(endcard).toHaveCount(0)

  // 重新回首页再到末页点「接着读」跳第 2 卷
  await page.keyboard.press('Home')
  await expect(page.locator('.epub-reader')).toHaveAttribute('data-position', '1')
  await page.keyboard.press('End')
  await expect(endcard).toBeVisible()
  await endcard.getByRole('button', { name: /接着读/ }).click()
  await expect(page).toHaveURL(new RegExp(`/books/${v2.id}/read/epub`))
  await expect(page.locator('.epub-reader[data-ready="true"]')).toBeVisible()

  // 最后一卷显示「本系列读完」
  await page.goto(`${server.url}/books/${v3.id}/read/epub`)
  await expect(page.locator('.epub-reader[data-ready="true"]')).toBeVisible()
  await page.keyboard.press('End')
  await expect(page.locator('.epub-endcard')).toContainText('本系列读完')

  // 从阅读列表打开第 1 卷，打开抽屉「卷册」页，浮卡收起且列表上下本优先
  await page.goto(`${server.url}/books/${v1.id}/read/epub?context=readlist:${readlist.id}`)
  await expect(page.locator('.epub-reader[data-ready="true"]')).toBeVisible()
  await page.keyboard.press('End')
  await expect(page.locator('.epub-endcard')).toContainText('雪国手帖')

  await page.locator('.epub-tl').getByRole('button', { name: /卷册/ }).click()
  await expect(page.locator('.epub-endcard')).toHaveCount(0)
  const drawer = page.locator('.epub-drawer.open')
  await expect(drawer).toBeVisible()
  await expect(drawer).toContainText('来自 · 阅读列表')
  await expect(drawer).toContainText('冬天读的书')
  await expect(drawer).toContainText('来自 · 系列')
  await captureG7a(page, info, 'epub-vols-drawer')

  // 点「列表下一本」跳到雪国手帖
  await drawer.getByRole('button', { name: /列表下一本/ }).click()
  await expect(page).toHaveURL(new RegExp(`/books/${snow.id}/read/epub`))
  await expect(page.locator('.epub-reader[data-ready="true"]')).toBeVisible()

  // 离线状态下切卷照常跳转，且待同步进度写入 localStorage
  await page.goto(`${server.url}/books/${v1.id}/read/epub`)
  await expect(page.locator('.epub-reader[data-ready="true"]')).toBeVisible()
  const account = await call('/api/v2/users/me')
  const key = pendingProgressKey(account.id, v1.id)
  const errCountBeforeOffline = errors.length
  await page.route(`**/api/v1/books/${v1.id}/progression`, route => route.request().method() === 'PUT'
    ? route.abort('internetdisconnected') : route.continue())
  await page.keyboard.press('Home')
  await expect(page.locator('.epub-reader')).toHaveAttribute('data-position', '1')
  await expect.poll(() => page.evaluate(key => localStorage.getItem(key), key)).toBeTruthy()
  await context.setOffline(true)
  try {
    await page.locator('.epub-tl').getByRole('button', { name: /卷册/ }).click()
    await page.locator('.epub-drawer.open').getByRole('button', { name: /下一卷/ }).click()
    await expect(page).toHaveURL(new RegExp(`/books/${v2.id}/read/epub`))
    const pending = await page.evaluate(key => localStorage.getItem(key), key)
    expect(pending).toBeTruthy()
  } finally {
    await context.setOffline(false)
    for (let i = errors.length - 1; i >= errCountBeforeOffline; i--) {
      if (errors[i].includes('ERR_INTERNET_DISCONNECTED')) errors.splice(i, 1)
    }
  }

  expect(errors).toEqual([])
})

test('系列页 Bangumi 完整资料（只读）：完整、缺字段、过期、采集器离线四种状态', async ({ page, server, request }, info) => {
  const errors = observeG7a(page)
  const call = await apiHelper(request, server.url)
  const base = dirname(server.shelf)
  const mainShelf = join(base, 'g7a-bgm-main')
  const privShelf = join(base, 'g7a-bgm-priv')
  execFileSync('python3', [join(repo, 'web/e2e/generate-g7a.py'), 'init-home', mainShelf, privShelf])

  await call('/api/v1/libraries', 'POST', { name: 'Bangumi 库', root: mainShelf })
  await expect.poll(async () => (await call('/api/v1/books?size=20&media_status=READY&deleted=false')).content.length, { timeout: 20_000 }).toBe(8)
  const allBooks = (await call('/api/v1/books?size=20&media_status=READY&deleted=false')).content as { seriesId: string; metadata: { title: string } }[]
  const targetSeriesId = allBooks.find(b => b.metadata.title === '星屑邮局 第 1 卷')!.seriesId

  await login(page, server.url)

  const threeDaysAgoSec = Math.floor((Date.now() - 3 * 86_400_000) / 1000)
  let mockMode: 'full' | 'minimal' | 'stale' | 'offline' = 'full'

  await page.route('**/api/ext/**', route => {
    const pathname = new URL(route.request().url()).pathname
    if (pathname === '/api/ext/display-titles') {
      return route.fulfill({ json: { books: {}, series: {} } })
    }
    if (pathname === '/api/ext/ratings') {
      return route.fulfill({ json: {} })
    }
    if (pathname === `/api/ext/series/${targetSeriesId}/bangumi`) {
      if (mockMode === 'offline') {
        return route.fulfill({ status: 503, json: { error: 'scraper offline' } })
      }
      if (mockMode === 'minimal') {
        return route.fulfill({
          json: {
            matched: true,
            title: '最小条目',
            url: 'https://bgm.tv/subject/2',
          },
        })
      }
      return route.fulfill({
        json: {
          matched: true,
          source: 'bangumi',
          id: 12345,
          url: 'https://bgm.tv/subject/12345',
          title: '星屑郵便局',
          title_cn: '星屑邮局',
          aliases: ['Hoshikuzu Post', 'Starlight Post', '星屑の郵便局'],
          platform: '漫画',
          is_series: true,
          publisher: '芳文社',
          magazine: 'Manga Time Kirara',
          date: '2019-04-25',
          volumes: 12,
          rating: 7.9,
          rating_count: 1284,
          rank: 812,
          authors: [
            { name: '某作者', role: '原作' },
            { name: '某作者', role: '作画' },
          ],
          tags: [
            { name: '日常', count: 412 },
            { name: '治愈', count: 388 },
            { name: '港口', count: 120 },
            { name: '百合', count: 96 },
            { name: '群像', count: 71 },
            { name: '漫画', count: 64 },
            { name: '暖心', count: 40 },
          ],
          summary: '海边小镇的邮局里，每天都有人寄出信件，也有人收到迟来的回音。这是一段跨越多年的温柔故事，记录着信件背后的悲欢与重逢。',
          fetched_at: threeDaysAgoSec,
          stale: mockMode === 'stale',
          bind_method: 'auto',
          score: 0.91,
          evidence: { title: 0.94, platform: '漫画' },
        },
      })
    }
    return route.fulfill({ json: {} })
  })

  // 1. 字段齐
  await page.goto(`${server.url}/series/${targetSeriesId}`)
  const bgm = page.getByRole('region', { name: '外站资料' })
  await expect(bgm).toBeVisible()
  await expect(bgm.getByText('7.9')).toBeVisible()
  await expect(bgm.getByText('1,284 人评分')).toBeVisible()
  await expect(bgm.getByText('排名 #812')).toBeVisible()
  await expect(bgm.getByText('芳文社')).toBeVisible()
  await expect(bgm.getByText('Manga Time Kirara')).toBeVisible()
  await expect(bgm.getByText('2019-04-25')).toBeVisible()
  await expect(bgm.getByText('库里 2 / 12')).toBeVisible()
  await expect(bgm.getByText('3 天前更新')).toBeVisible()
  await expect(bgm.getByText('自动 0.91')).toBeVisible()
  // G7c 管理按钮已接入，管理员可见
  await expect(bgm.getByRole('button', { name: '重新查找' })).toBeVisible()
  await expect(bgm.getByRole('button', { name: '解绑' })).toBeVisible()

  await bgm.scrollIntoViewIfNeeded()
  await captureG7a(page, info, 'series-bangumi')

  // 2. stale 过期状态
  mockMode = 'stale'
  await page.reload()
  await expect(bgm.getByText('更新失败，显示的是 3 天前的资料')).toBeVisible()

  // 3. 缺字段整行不显示
  mockMode = 'minimal'
  await page.reload()
  await expect(bgm.getByText('最小条目')).toBeVisible()
  await expect(bgm.getByText('出版社')).toHaveCount(0)
  await expect(bgm.getByText('连载杂志')).toHaveCount(0)
  await expect(bgm.getByText('别名')).toHaveCount(0)

  // 4. 采集器离线面板收起
  mockMode = 'offline'
  await page.reload()
  await expect(page.getByRole('heading', { name: '星屑邮局' })).toBeVisible()
  await expect(page.getByRole('region', { name: '外站资料' })).toHaveCount(0)

  expect(errors).toEqual([])
})
