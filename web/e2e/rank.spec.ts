import { expect } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { copyFile, mkdir, rename } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { repo, test } from './server'

test('馆藏榜支持作品归组、滚动加载、旧链接和无采集器时的阅读记录', async ({ page, request, server }, info) => {
  const email = 'rank-fixture@example.test'
  const password = 'Fixture-only-password-42'
  const claim = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': email, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(email + ':' + password).toString('base64') }
  async function call(path: string, method = 'GET', data?: unknown) {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), path + ' ' + response.status()).toBe(true)
    return [202, 204].includes(response.status()) ? undefined : response.json()
  }

  const root = join(dirname(server.shelf), 'rank')
  execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root])
  execFileSync('python3', [join(repo, 'web/e2e/generate-rank.py'), root])
  const library = await call('/api/v1/libraries', 'POST', { name: '榜单合成书库', root })
  const list = () => call('/api/v1/books?size=50&media_status=READY&deleted=false')
  await expect.poll(async () => (await list()).content.length, { timeout: 20_000 }).toBe(43)
  const books: { id: string; metadata: { title: string }; media: { pagesCount: number } }[] = (await list()).content
  const byTitle = (title: string) => books.find(book => book.metadata.title === title)!
  const first = byTitle('灯塔来信')
  const version = byTitle('潮汐手札')
  const other = byTitle('远海回声')
  await call('/api/v1/books/' + version.id + '/metadata', 'PATCH', { tags: ['中文'], tagsLock: true })
  // 同一秒内完成两本，验证排序不会因 DTO 的秒级时间而打乱。
  for (const [book, fraction] of [[other, '100'], [first, '200']] as const) {
    await call('/api/v1/books/' + book.id + '/progression', 'PUT', {
      modified: `2026-01-01T00:00:00.${fraction}Z`,
      device: { id: 'rank-fixture', name: '榜单合成设备' },
      locator: { locations: { position: book.media.pagesCount } },
    })
  }
  const readBooks = await call('/api/v1/books?read_status=READ&sort=readProgress.readDate,desc')
  expect(readBooks.content.map((book: { id: string }) => book.id)).toEqual([first.id, other.id])

  const fixture = Object.fromEntries(books.map(book => [book.id, { eh: 2.5, dl: 3.5, dl_count: 20 }]))
  Object.assign(fixture, {
    [first.id]: { w: 't:lighthouse', eh: 4.95, dl: 4.2, dl_count: 1200 },
    [version.id]: { w: 't:lighthouse', eh: 4.8, dl: 4.3, dl_count: 1200 },
    [other.id]: { eh: 4.5, dl: 4.9, dl_count: 400 },
  })
  let connected = true
  await page.route('**/api/ext/display-titles', route => route.fulfill({ json: { books: {}, series: {} } }))
  await page.route('**/api/ext/ratings', route => route.fulfill(connected ? { json: fixture } : { status: 503, json: {} }))
  await page.route('**/api/ext/ratings/refresh/status', route => route.fulfill(connected
    ? { json: { running: false, forced: false, galleries: books.length, due: 0, never_fetched: 0, history_days: 7, last_error: null, newest_fetch_at: null, last: null } }
    : { status: 503, json: {} }))
  await page.route('**/api/ext/ratings/movers**', route => route.fulfill(connected
    ? { json: { days: 7, dir: 'all', history_days: 7, first_day: null, items: [] } }
    : { status: 503, json: {} }))

  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  page.on('console', message => {
    if (message.type() !== 'error') return
    if (!connected && /\b503\b/.test(message.text()) && message.location().url.endsWith('/api/ext/ratings')) return
    errors.push(message.text() + ' ' + message.location().url)
  })
  async function capture(name: string) {
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    if (process.env.M6_7B_CAPTURE !== '1') return
    const folder = join(repo, 'docs/progress/shots/m6-7b')
    await mkdir(folder, { recursive: true })
    await expect(page.locator('html')).toHaveAttribute('data-theme', info.project.name.endsWith('-dark') ? 'ink' : 'paper')
    if (name === 'data') {
      await expect.poll(() => page.locator('.ranking li img').first().evaluate(image => (image as HTMLImageElement).naturalWidth)).toBeGreaterThan(0)
    }
    await page.evaluate(async () => {
      window.scrollTo(0, 0)
      await document.fonts.ready
    })
    await page.screenshot({ path: join(folder, info.project.name + '-' + name + '.jpg'), type: 'jpeg', quality: 80, animations: 'disabled' })
  }

  await page.goto(server.url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(server.url + '/')
  const rank = page.getByRole('region', { name: '馆藏榜' })
  const fullRank = rank.getByRole('link', { name: '查看完整榜单' })
  await expect(fullRank).toBeVisible()
  await fullRank.click()
  await expect(page.getByRole('heading', { name: '馆藏榜', exact: true })).toBeVisible()
  const rows = page.getByRole('list', { name: '排行结果' }).getByRole('listitem')
  await expect(rows).toHaveCount(40)
  await expect(rows.first()).toContainText('4.95')
  await expect(rows.first().getByRole('link', { name: '潮汐手札' })).toBeVisible()
  await expect(page.getByRole('link', { name: '从高到低', exact: true })).toHaveAttribute('aria-current', 'true')
  await capture('data')
  await rows.last().scrollIntoViewIfNeeded()
  await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight))
  await expect(rows).toHaveCount(42)

  await page.getByRole('link', { name: 'DLsite 评分', exact: true }).click()
  await expect(page).toHaveURL(/by=dl/)
  await expect(rows.first()).toContainText('4.90')
  await page.getByRole('link', { name: 'DLsite 销量', exact: true }).click()
  await expect(rows.first()).toContainText('1,200')
  await page.getByRole('link', { name: '从低到高', exact: true }).click()
  await expect(page).toHaveURL(/order=asc/)
  await expect(rows.first().getByText('20', { exact: true })).toBeVisible()
  await page.getByRole('link', { name: '读过', exact: true }).click()
  await expect(rows).toHaveCount(2)
  await expect(rows.first()).toContainText('400')

  await page.goto(server.url + '/rank?by=eh&unread=1')
  await expect(page.getByRole('link', { name: '没读过', exact: true })).toHaveAttribute('aria-current', 'true')
  await expect(rows).toHaveCount(40)
  await expect(rows.getByText(/灯塔来信|潮汐手札/)).toHaveCount(0)

  connected = false
  await page.reload()
  await expect(page.getByText('此榜暂无外站数据。接入采集器并匹配馆藏后，作品会显示在这里。')).toBeVisible()
  await capture('empty')
  for (const name of ['DLsite 评分', 'DLsite 销量']) {
    await page.getByRole('link', { name, exact: true }).click()
    await expect(page.getByText('此榜暂无外站数据。接入采集器并匹配馆藏后，作品会显示在这里。')).toBeVisible()
  }
  await page.getByRole('link', { name: '我最近读', exact: true }).click()
  await expect(rows).toHaveCount(2)
  await expect(rows.first()).toContainText('灯塔来信')
  await page.getByRole('link', { name: '最早读的在前', exact: true }).click()
  await expect(rows.first()).toContainText('远海回声')

  await page.goto(server.url + '/libraries/' + library.id)
  const top = page.getByRole('navigation', { name: '主导航', includeHidden: true })
  await expect(top.getByRole('link', { name: /^(筛书|清单|馆藏榜)$/ })).toHaveCount(0)
  await expect(page.getByRole('link', { name: '馆藏榜', exact: true })).toHaveAttribute('href', '/rank')
  const tabs = page.getByRole('navigation', { name: '书墙与筛选' })
  await tabs.getByRole('link', { name: '筛书', exact: true }).click()
  await expect(page).toHaveURL(new RegExp('/sieve\\?library=' + library.id))
  await tabs.getByRole('link', { name: '清单', exact: true }).click()
  await expect(page).toHaveURL(new RegExp('/hidden\\?library=' + library.id))
  await tabs.getByRole('link', { name: '书墙', exact: true }).click()
  await expect(page).toHaveURL(server.url + '/libraries/' + library.id)
  const missingRoot = join(dirname(server.shelf), 'rank-unavailable')
  await mkdir(join(missingRoot, '失联作品'), { recursive: true })
  await copyFile(join(root, '私人稿本', '01.cbz'), join(missingRoot, '失联作品', '01.cbz'))
  const unavailable = await call('/api/v1/libraries', 'POST', { name: '失联书库', root: missingRoot })
  const missingBooks = () => call('/api/v1/books?media_status=READY&library_id=' + unavailable.id)
  await expect.poll(async () => (await missingBooks()).content.length).toBe(1)
  const [missing] = (await missingBooks()).content
  await call('/api/v1/books/' + missing.id + '/read-progress', 'PATCH', { completed: true })
  await rename(missingRoot, missingRoot + '-moved')
  await call('/api/v1/libraries/' + unavailable.id + '/scan', 'POST')
  await expect.poll(async () => (await call('/api/v1/libraries')).find((entry: { id: string }) => entry.id === unavailable.id)?.unavailable).toBe(true)

  connected = true
  Object.assign(fixture, { [missing.id]: { w: 't:lighthouse', eh: 5, dl: 5, dl_count: 1500 } })
  await page.getByRole('link', { name: '馆藏榜', exact: true }).click()
  await expect(page).toHaveURL(server.url + '/rank')
  await expect(rows.first()).toContainText('4.95')
  await expect(rows.first().getByText('受限测试原名', { exact: true })).toHaveCount(0)
  await page.getByRole('link', { name: '我最近读', exact: true }).click()
  await expect(rows).toHaveCount(2)
  await expect(rows.first()).toContainText('潮汐手札')
  expect(errors).toEqual([])
})
