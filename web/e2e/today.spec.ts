import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { repo, test } from './server'

const admin = 'daily@example.test'
const reader = 'limited@example.test'
const password = 'Fixture-only-password-42'

async function seed(request: APIRequestContext, server: { url: string; shelf: string }) {
  const claim = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': admin, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(admin + ':' + password).toString('base64') }
  async function call(path: string, method = 'GET', data?: unknown) {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), path + ' ' + response.status()).toBe(true)
    return response.status() === 204 ? undefined : response.json()
  }
  const shelf = join(dirname(server.shelf), 'daily')
  execFileSync('python3', [join(repo, 'web/e2e/generate-daily.py'), shelf])
  const library = await call('/api/v1/libraries', 'POST', { name: '合成漫画', root: shelf })
  const books = () => call('/api/v1/books?size=80&media_status=READY&deleted=false')
  await expect.poll(async () => (await books()).content.length, { timeout: 20_000 }).toBe(26)
  const rows = (await books()).content as { id: string; seriesId: string; media: { pagesCount: number }; metadata: { title: string } }[]
  const running = rows.find(book => book.metadata.title === 'The Complete Book' && book.media.pagesCount > 2)
  expect(running).toBeDefined()
  if (!running) throw new Error('合成书库缺少三页书')
  const ai = rows.find(book => book.metadata.title === '山城摄影簿')!
  const hidden = rows.find(book => book.metadata.title === '漫长的站台')!
  const restricted = rows.find(book => book.metadata.title === '湖面邮局')!
  await call('/api/v1/books/' + running.id + '/read-progress', 'PATCH', { page: 2 })
  await call('/api/rr/v1/books/' + running.id + '/pinned-pages/2', 'PUT')
  await call('/api/v1/books/' + ai.id + '/metadata', 'PATCH', { title: '[AI绘画] 合成短篇', titleLock: true })
  await call('/api/rr/v1/series/' + hidden.seriesId + '/state', 'PATCH', { hidden: true })
  await call('/api/v1/series/' + restricted.seriesId + '/metadata', 'PATCH', {
    title: '限制内容测试系列', titleLock: true, ageRating: 18, ageRatingLock: true,
  })
  await call('/api/v2/users', 'POST', {
    email: reader, password, roles: ['PAGE_STREAMING'],
    ageRestriction: { age: 12, restriction: 'EXCLUDE' },
  })
  const collection = await call('/api/v1/collections', 'POST', {
    name: '合成合集', ordered: true, seriesIds: [running.seriesId, ai.seriesId, restricted.seriesId],
  })
  return { running, ai, hidden, restricted, collection, library }
}

async function login(page: Page, url: string, email = admin) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
}

function cacheStats(page: Page) {
  return page.evaluate(async () => {
    const db = await new Promise<IDBDatabase>((resolve, reject) => {
      const opening = indexedDB.open('komga-login-posters', 1)
      opening.onupgradeneeded = () => opening.result.createObjectStore('covers')
      opening.onsuccess = () => resolve(opening.result)
      opening.onerror = () => reject(opening.error)
    })
    try {
      const images = await new Promise<Blob[]>((resolve, reject) => {
        const request = db.transaction('covers').objectStore('covers').getAll()
        request.onsuccess = () => resolve(request.result)
        request.onerror = () => reject(request.error)
      })
      return {
        count: images.length,
        bytes: images.reduce((size, image) => size + image.size, 0),
        imagesOnly: images.every(image => image instanceof Blob && image.type.startsWith('image/')),
      }
    } finally {
      db.close()
    }
  })
}

test('今日刊、书库和合集使用真数据，登出后使用本机海报缓存', async ({ page, browser, server, request }, info) => {
  const fixture = await seed(request, server)
  const { running, ai, hidden, collection, library, restricted } = fixture
  const errors: string[] = []
  page.on('console', message => {
    // These HTTP statuses are expected for disabled optional integrations.
    if (message.type() === 'error' && !(
      /^Failed to load resource:.*\b503\b/.test(message.text()) && /\/api\/ext\/(ratings|display-titles)$/.test(message.location().url)
    )) errors.push(message.text() + ' ' + message.location().url)
  })
  page.on('pageerror', error => errors.push(error.message))
  const shots = join(repo, 'docs/progress/shots/m6-1')
  async function capture(name: string) {
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    if (process.env.M6_1_CAPTURE === '1') {
      await mkdir(shots, { recursive: true })
      await page.screenshot({ path: join(shots, `${info.project.name}-${name}.jpg`), type: 'jpeg', quality: 80, animations: 'disabled' })
    }
  }

  const disabled = page.waitForResponse('**/api/ext/ratings')
  await login(page, server.url)
  expect((await disabled).status()).toBe(503)
  await expect(page.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()
  await expect(page.getByRole('region', { name: '馆藏榜' }).getByRole('link', { name: '查看完整榜单' })).toBeVisible()
  await expect(page.getByRole('link', { name: /接着读 第 1 卷 P 2\// })).toHaveAttribute('href', `/books/${running.id}?page=2`)
  const pick = page.getByRole('region', { name: '今日一册' }).getByRole('link')
  await expect(pick).toBeVisible()
  const todayPick = await pick.getAttribute('href')
  await expect(page.getByRole('region', { name: '接着读' }).getByText('The Complete Book')).toBeVisible()
  await expect(page.getByRole('heading', { name: '今日头条' })).toBeVisible()
  await expect(page.getByRole('heading', { name: '今日标签' })).toBeVisible()
  await expect(page.getByRole('heading', { name: '新到' })).toBeVisible()
  const pool = page.getByRole('region', { name: '彩页图池' })
  await expect(pool.locator(`a[href="/books/${running.id}?page=2"]`)).toHaveCount(1)

  await page.route('**/api/ext/ratings', route => route.fulfill({ json: { [running.id]: { eh: 4.8, dl: 4.6 } } }))
  await page.route('**/api/ext/display-titles', route => route.fulfill({ json: {
    version: 'fixture', books: { [running.id]: { zh: '测试中文书名' } }, series: { [running.seriesId]: { zh: '测试中文系列名' } },
  } }))
  await page.reload()
  const rank = page.getByRole('region', { name: '馆藏榜' })
  await expect(rank.getByRole('link', { name: /测试中文书名/ })).toBeVisible()
  await expect(pick).toHaveAttribute('href', todayPick!)
  await rank.getByRole('button', { name: 'DLsite 评分' }).click()
  await expect(rank.getByText('4.6', { exact: true })).toBeVisible()
  await rank.getByRole('button', { name: 'E 站评分' }).click()
  await expect(rank.getByText('4.8', { exact: true })).toBeVisible()
  await page.evaluate(() => window.scrollTo(0, 0))
  await expect.poll(() => page.evaluate(() => window.scrollY)).toBe(0)
  await capture('home-top')
  await page.getByRole('heading', { name: '今日标签' }).scrollIntoViewIfNeeded()
  await capture('home-tags')
  await pool.scrollIntoViewIfNeeded()
  await capture('home-lower')

  await page.evaluate(() => window.scrollTo(0, 0))
  const wallRequests: string[] = []
  page.on('request', request => {
    // G4 moved the wall to the condition endpoint; either path counts as the one wall query.
    // P2b #19 adds wall_feed overview count probes (size=1); exclude them when counting wall pages.
    const url = new URL(request.url())
    if (['/api/v1/series', '/api/rr/v1/series/list'].includes(url.pathname) && !url.searchParams.has('wall_feed')) {
      wallRequests.push(request.url())
    }
  })
  await page.getByRole('link', { name: '全部书库', exact: true }).first().click()
  await expect(page).toHaveURL(/\/libraries\/all$/)
  await expect(page.locator('main .series-card')).toHaveCount(24)
  expect(wallRequests).toHaveLength(1)
  expect(new URL(wallRequests[0]).searchParams.get('page')).toBe('0')
  await expect(page.locator('.series-card img').first()).toHaveAttribute('loading', 'lazy')
  await page.getByRole('button', { name: '下一页' }).click()
  await expect(page.locator('main .series-card')).toHaveCount(1)
  await page.getByRole('button', { name: '上一页' }).click()
  await expect(page.locator('main .series-card')).toHaveCount(24)
  await page.getByLabel('排序').selectOption('title-desc')
  await expect.poll(async () => {
    const response = await page.request.get(server.url + '/api/rr/v1/preferences')
    return (await response.json())['shelfSort.all']
  }).toBe('title-desc')
  await page.reload()
  await expect(page.getByLabel('排序')).toHaveValue('title-desc')
  await expect(page.locator(`main a[href="/series/${hidden.seriesId}"]`)).toHaveCount(0)
  if (!info.project.use.hasTouch) {
    await expect(page.locator('.main-nav').getByRole('link', { name: '管理', exact: true })).toHaveCount(0)
    await page.locator('.acct > button').click()
    const acctMenu = page.locator('#acct-menu')
    await expect(acctMenu).toBeVisible()
    await expect(acctMenu.getByRole('link', { name: '管理', exact: true })).toHaveAttribute('href', '/admin')
    await page.keyboard.press('Escape')
  }
  await page.getByRole('link', { name: '合成漫画' }).click()
  await expect(page).toHaveURL(new RegExp('/libraries/' + library.id + '$'))
  await expect(page.getByRole('heading', { name: '合成漫画' })).toBeVisible()
  await page.getByRole('button', { name: '阅读状态', exact: true }).click()
  await page.locator('#wall-read-options').getByRole('button', { name: '在读', exact: true }).click()
  await page.keyboard.press('Escape')
  await expect(page.locator('main .series-card')).toHaveCount(1)
  const runningCard = page.locator(`main a[href="/series/${running.seriesId}"]`)
  await expect(runningCard).toContainText('测试中文系列名')
  if (!info.project.use.hasTouch) {
    await runningCard.hover()
    await expect(runningCard.locator('.peek img')).toHaveAttribute('src', `/api/v1/books/${running.id}/pages/1/thumbnail`)
    await page.emulateMedia({ reducedMotion: 'reduce' })
  }
  await page.getByRole('button', { name: '移除阅读状态', exact: true }).click()
  await page.getByLabel('AI 生成', { exact: true }).selectOption('only')
  await expect(page.locator('main .series-card')).toHaveCount(1)
  const aiCard = page.locator(`main a[href="/series/${ai.seriesId}"]`)
  await expect(aiCard).toBeVisible()
  if (!info.project.use.hasTouch) {
    await aiCard.hover()
    await expect(aiCard.locator('.front')).toHaveCSS('transition-duration', '0s')
    await expect(aiCard.locator('.peek')).toHaveCount(0)
    await page.emulateMedia({ reducedMotion: 'no-preference' })
  }
  await page.getByLabel('AI 生成').selectOption('exclude')
  await expect(page.locator('main .series-card').first()).toBeVisible()
  await expect(page.locator(`main a[href="/series/${ai.seriesId}"]`)).toHaveCount(0)
  await capture('library')

  await page.getByRole('link', { name: '合集', exact: true }).first().click()
  await expect(page.getByRole('heading', { name: '合集' })).toBeVisible()
  await capture('collections')
  await page.getByRole('link', { name: /合成合集/ }).click()
  await expect(page).toHaveURL(new RegExp('/collections/' + collection.id + '$'))
  await expect(page.getByRole('heading', { name: '合成合集' })).toBeVisible()
  await expect(page.locator('main .series-card')).toHaveCount(3)
  await capture('collection')

  if (info.project.use.hasTouch) {
    const nav = page.getByRole('navigation', { name: '底部导航' })
    for (const [label, path] of [['书库', '/libraries/all'], ['搜索', '/search'], ['列表', '/readlists'], ['今日刊', '/'], ['我的', '/me']]) {
      const link = nav.getByRole('link', { name: label, exact: true })
      await link.click()
      await expect(page).toHaveURL(server.url + path)
      await expect(link).toHaveAttribute('aria-current', 'page')
    }
  }
  if (info.project.use.hasTouch) {
    await page.getByRole('navigation', { name: '底部导航' }).getByRole('link', { name: '我的' }).click()
    await page.locator('.me-room .side').getByRole('button', { name: '退出登录' }).click()
  } else {
    await page.locator('.acct > button').click()
    await page.locator('#acct-menu').getByRole('button', { name: '退出登录' }).click()
  }
  await expect(page).toHaveURL(server.url + '/login')
  await expect(page.locator('.art img[src^="blob:"]').first()).toBeAttached()
  const stored = await cacheStats(page)
  expect(stored.count).toBeGreaterThan(0)
  expect(stored.count).toBeLessThanOrEqual(40)
  expect(stored.bytes).toBeLessThanOrEqual(3_000_000)
  expect(stored.imagesOnly).toBe(true)
  await capture('login-cached')
  const fresh = await browser.newContext({ viewport: page.viewportSize(), colorScheme: info.project.use.colorScheme, hasTouch: info.project.use.hasTouch })
  try {
    const guest = await fresh.newPage()
    guest.on('pageerror', error => errors.push(error.message))
    await guest.goto(server.url + '/login')
    await expect(guest.locator('.art[data-posters="bundled"]')).toBeAttached()
    expect((await cacheStats(guest)).count).toBe(0)
    const coverRequests: string[] = []
    guest.on('request', event => {
      const path = new URL(event.url()).pathname
      if (path.endsWith('/thumbnail')) coverRequests.push(path)
    })
    await login(guest, server.url, reader)
    await guest.locator('main').getByRole('link', { name: '合集', exact: true }).click()
    await guest.getByRole('link', { name: /合成合集/ }).click()
    await expect(guest.locator('main .series-card')).toHaveCount(2)
    await expect(guest.getByText('限制内容测试系列')).toHaveCount(0)
    await expect(guest.locator(`main a[href="/series/${restricted.seriesId}"]`)).toHaveCount(0)
    if (info.project.use.hasTouch) {
      await guest.getByRole('navigation', { name: '底部导航' }).getByRole('link', { name: '我的' }).click()
      await expect(guest.locator('.me-room .side')).toBeVisible()
      await expect(guest.locator('.me-room .side').getByRole('link', { name: '管理' })).toHaveCount(0)
    } else {
      await expect(guest.locator('.main-nav').getByRole('link', { name: '管理' })).toHaveCount(0)
      await guest.locator('.acct > button').click()
      await expect(guest.locator('#acct-menu')).toBeVisible()
      await expect(guest.locator('#acct-menu').getByRole('link', { name: '管理' })).toHaveCount(0)
    }
    await expect.poll(async () => (await cacheStats(guest)).count).toBe(25)
    expect(coverRequests).not.toContain('/api/v1/series/' + restricted.seriesId + '/thumbnail')
  } finally {
    await fresh.close()
  }
  expect(errors).toEqual([])
})
