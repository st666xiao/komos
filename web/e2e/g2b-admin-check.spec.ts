import { expect, type APIRequestContext, type Page, type TestInfo } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { access, mkdir, rename } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { test, repo } from './server'

const email = 'checkup@example.test'
const reader = 'checkup-reader@example.test'
const password = 'Synthetic-checkup-29'
const headers = { Authorization: 'Basic ' + Buffer.from(email + ':' + password).toString('base64') }

async function signIn(page: Page, who = email) {
  await page.getByLabel('邮箱', { exact: true }).fill(who)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
}

async function get(request: APIRequestContext, base: string, path: string) {
  const response = await request.get(base + path, { headers })
  expect(response.ok()).toBe(true)
  return response.json()
}

async function claim(request: APIRequestContext, url: string) {
  expect((await request.post(url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': email, 'X-Komga-Password': password },
  })).ok()).toBe(true)
}

async function fixture(request: APIRequestContext, server: { url: string; shelf: string }, writable = false) {
  await claim(request, server.url)
  const base = dirname(server.shelf)
  const root = join(base, 'Library')
  const generator = join(repo, 'web/e2e/generate-g2b.py')
  execFileSync('python3', [generator, base, writable ? 'write' : 'read'])
  const response = await request.post(server.url + '/api/v1/libraries', {
    headers, data: { name: '排查合成书库', root, hashFiles: true },
  })
  expect(response.ok()).toBe(true)
  const { id } = await response.json()
  if (writable) {
    expect((await request.patch(server.url + '/api/rr/v1/libraries/' + id + '/file-writes', {
      headers, data: { allowFileWrites: true },
    })).ok()).toBe(true)
    expect((await request.put(server.url + '/api/v1/libraries/' + id, {
      headers, data: { convertToCbz: true },
    })).ok()).toBe(true)
  }

  await expect.poll(async () => {
    const data = await get(request, server.url, '/api/rr/v1/admin/checkup')
    return [data.mediaProblems.error, data.duplicateFiles.confirmedGroups]
  }, { timeout: 20_000 }).toEqual([1, 1])

  const list = await get(request, server.url, '/api/v1/books?deleted=false&size=20')
  const books = Object.fromEntries(list.content.map((book: { name: string; id: string }) => [book.name, book.id])) as Record<string, string>
  expect(books['Copy Keep']).toBeTruthy()
  // Duplicate groups come from file hashes, so analysis may still be running; read progress needs READY media.
  await expect.poll(async () => (await request.patch(server.url + '/api/v1/books/' + books['Copy Keep'] + '/read-progress', {
    headers, data: { page: 1 },
  })).status(), { timeout: 20_000 }).toBe(204)
  const blank = await request.get(server.url + '/api/v1/books/' + books['Blank Cover'] + '/thumbnail', { headers })
  expect(blank.ok()).toBe(true)

  return { base, root, id, books, repair: () => execFileSync('python3', [generator, base, 'repair']) }
}

function consoleErrors(page: Page) {
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  page.on('console', message => {
    if (message.type() !== 'error') return
    const authProbe = message.text().startsWith('Failed to load resource') &&
      message.text().includes('401') && message.location().url.endsWith('/api/v2/users/me')
    if (!authProbe) errors.push(message.text())
  })
  return errors
}

async function shot(page: Page, info: TestInfo, name: string) {
  await expect(page.locator('html')).toHaveAttribute('data-theme',
    info.project.use.colorScheme === 'dark' ? 'ink' : 'paper')
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(
    await page.evaluate(() => innerWidth),
  )
  if (process.env.G2B_CAPTURE !== '1') return
  const dir = join(repo, 'docs/progress/shots/g2b')
  await mkdir(dir, { recursive: true })
  await page.evaluate(() => document.fonts.ready.then(() => undefined))
  await page.screenshot({
    path: join(dir, info.project.name + '-' + name + '.jpg'),
    type: 'jpeg', quality: 80, animations: 'disabled',
  })
}

test('值班台、坏 ZIP 重新分析、重复文件只读、换封面及统计', async ({ page, request, server }, info) => {
  test.setTimeout(90_000)
  const { base, root, id, books, repair } = await fixture(request, server)
  const offlineRoot = join(base, 'Offline Library')
  await mkdir(offlineRoot)
  const added = await request.post(server.url + '/api/v1/libraries', {
    headers, data: { name: '失联测试书库', root: offlineRoot },
  })
  expect(added.ok()).toBe(true)
  const offlineId = (await added.json()).id
  await rename(offlineRoot, offlineRoot + '.moved')
  expect((await request.post(server.url + '/api/v1/libraries/' + offlineId + '/scan', { headers })).ok()).toBe(true)
  await expect.poll(async () => (await get(request, server.url, '/api/rr/v1/admin/checkup')).unavailableLibraries)
    .toBe(1)

  const errors = consoleErrors(page)
  await page.goto(server.url + '/admin')
  await signIn(page)
  await expect(page.getByRole('heading', { name: '值班台', exact: true })).toBeVisible()
  const checkup = await get(request, server.url, '/api/rr/v1/admin/checkup')
  const tiles = [
    ['media-problems', checkup.mediaProblems.total, '/admin/media-problems', '文件问题'],
    ['duplicate-files', 1, '/admin/duplicate-files', '重复文件'],
    ['missing-posters', checkup.missingPosters.books.total, '/admin/missing-posters', '缺封面'],
    ['unavailable-libraries', 1, '/admin/stats#unavailable', '统计'],
  ] as const
  for (const [tile, count, path, label] of tiles) {
    const value = page.getByTestId(tile + '-count')
    await expect(value).toHaveText(String(count))
    if (tile === 'media-problems') await shot(page, info, 'duty')
    await value.locator('..').click()
    await expect(page).toHaveURL(server.url + path)
    await expect(page.getByRole('heading', { name: label, exact: true })).toBeVisible()
    await page.getByRole('link', { name: '值班台', exact: true }).click()
  }

  const nav = page.getByRole('navigation', { name: '管理页面' })
  await nav.getByRole('link', { name: /^文件问题/ }).click()
  await page.getByRole('button', { name: /^分析失败/ }).click()
  await page.getByLabel('书库筛选').selectOption(id)
  const broken = page.getByRole('row').filter({ hasText: 'Broken Archive' })
  await expect(broken.getByText('分析失败', { exact: true })).toBeVisible()
  const reason = broken.locator('.problem-reason')
  const problems = await get(request, server.url, '/api/rr/v1/admin/media-problems?status=error')
  const comment = problems.content.find((item: { bookId: string }) => item.bookId === books['Broken Archive']).comment
  expect(comment).toBeTruthy()
  await expect(reason).toHaveText(comment)
  await expect(reason).toHaveAttribute('title', (await reason.textContent())!)
  await broken.getByRole('checkbox').check()
  await expect(page.getByRole('button', { name: '删除文件', exact: true })).toBeDisabled()
  await expect(page.getByText('服务器未开启文件写入', { exact: true })).toBeVisible()
  await shot(page, info, 'media-problems')
  repair()
  const analysis = page.waitForResponse(response => response.url().endsWith('/api/v1/books/' + books['Broken Archive'] + '/analyze'))
  await broken.getByRole('button', { name: '重新分析', exact: true }).click()
  expect((await analysis).status()).toBe(202)
  await expect.poll(async () => (await get(request, server.url,
    '/api/v1/books/' + books['Broken Archive'])).media.status, { timeout: 15_000 }).toBe('READY')
  await expect(broken).toHaveCount(0)

  await nav.getByRole('link', { name: /^重复文件/ }).click()
  const keep = page.locator('[data-book-id="' + books['Copy Keep'] + '"]')
  const drop = page.locator('[data-book-id="' + books['Copy Remove'] + '"]')
  await expect(keep.getByText('建议保留', { exact: true })).toBeVisible()
  await expect(drop.getByText(join(root, 'Synthetic Series/Copy Remove.cbz'), { exact: true })).toBeVisible()
  await expect(drop.getByRole('button', { name: '删掉这份' })).toBeDisabled()
  await expect(drop.getByText('服务器未开启文件写入', { exact: true })).toBeVisible()
  await expect(keep.getByRole('link', { name: '打开' })).toHaveAttribute('href', '/books/' + books['Copy Keep'])
  await shot(page, info, 'duplicate-files')
  await page.getByRole('button', { name: /^待确认/ }).click()
  await expect(page.getByText('暂无待确认的重复文件。')).toBeVisible()

  await nav.getByRole('link', { name: /^缺封面/ }).click()
  await page.getByRole('button', { name: /^空白页当封面/ }).click()
  const card = page.locator('[data-poster-id="' + books['Blank Cover'] + '"]')
  await expect(card.getByText('Blank Cover', { exact: true })).toBeVisible()
  await shot(page, info, 'missing-posters')
  await card.getByRole('button', { name: '换封面' }).click()
  const drawer = page.getByRole('dialog')
  await expect(drawer.getByRole('tab', { name: /封面/ })).toHaveAttribute('aria-selected', 'true')
  await drawer.getByLabel('上传封面图片').setInputFiles(join(base, 'cover.png'))
  await drawer.getByRole('button', { name: '保存', exact: true }).click()
  await expect(drawer).toBeHidden()
  await expect(card).toHaveCount(0)

  await nav.getByRole('link', { name: '统计', exact: true }).click()
  await expect(page.getByText('排查合成书库', { exact: true })).toBeVisible()
  await expect(page.getByText('失联', { exact: true })).toBeVisible()
  const stats = await get(request, server.url, '/api/rr/v1/admin/stats?refresh=true')
  expect(stats.totals.bookCount).toBe(4)
  expect(stats.totals.seriesCount).toBe(1)
  expect(stats.totals.pageCount).toBe(7)
  await expect(page.getByText('本书', { exact: true }).locator('..').locator('dd')).toHaveText('4')
  await expect(page.getByText('部系列', { exact: true }).locator('..').locator('dd')).toHaveText('1')
  await expect(page.locator('.stats-kpi').filter({ has: page.getByText('页', { exact: true }) }).locator('dd')).toHaveText('7')
  await shot(page, info, 'stats')

  await page.goto(server.url + '/admin/tasks#history')
  await expect(page).toHaveURL(server.url + '/admin/history')
  await expect(page.getByRole('heading', { name: '馆藏历史', exact: true })).toBeVisible()
  await page.getByRole('button', { name: '新增', exact: true }).click()
  await expect(page.locator('.history-row').first()).toBeVisible()
  await shot(page, info, 'history')
  await page.goto(server.url + '/admin/tasks')
  await expect(page.getByRole('heading', { name: '任务', exact: true })).toBeVisible()
  expect(errors).toEqual([])
})

test.describe('文件写入开启', () => {
  test.use({ fileWrites: true })
  test('删除非推荐副本后组消失，馆藏历史可按类型和文件路径查找', async ({ page, request, server }) => {
    const { root, books } = await fixture(request, server, true)
    expect((await request.patch(server.url + '/api/rr/v1/books/' + books['Copy Remove'] + '/state', {
      headers, data: { favorite: true },
    })).ok()).toBe(true)
    const errors = consoleErrors(page)
    await page.goto(server.url + '/admin/duplicate-files')
    await signIn(page)
    const keep = page.locator('[data-book-id="' + books['Copy Keep'] + '"]')
    const path = join(root, 'Synthetic Series/Copy Remove.cbz')
    await expect(keep.getByRole('button', { name: '删掉这份' })).toBeDisabled()
    page.once('dialog', async dialog => {
      expect(dialog.message()).toContain(path)
      expect(dialog.message()).toContain(join(root, 'Synthetic Series/Copy Keep.cbz'))
      await dialog.accept()
    })
    await page.locator('[data-book-id="' + books['Copy Remove'] + '"]').getByRole('button', { name: '删掉这份' }).click()
    await expect(page.locator('[data-group-key]')).toHaveCount(0)
    await expect(page.getByText('暂无已确认的重复文件。')).toBeVisible()
    await expect(access(path)).rejects.toMatchObject({ code: 'ENOENT' })
    await access(join(root, 'Synthetic Series/Copy Keep.cbz'))
    const state = await get(request, server.url, '/api/rr/v1/books/' + books['Copy Keep'] + '/state')
    expect(state.favorite).toBe(true)

    await page.getByRole('link', { name: '值班台', exact: true }).click()
    await page.getByRole('link', { name: /看历史/ }).click()
    await expect(page).toHaveURL(server.url + '/admin/history')
    await page.getByRole('button', { name: '删除', exact: true }).click()
    const search = page.getByRole('searchbox', { name: '按书名 / 路径搜' })
    await search.fill(path)
    const deletion = page.locator('.history-row').filter({ hasText: 'Copy Remove' })
    await expect(deletion.getByText('删除', { exact: true })).toBeVisible()
    await expect(deletion.getByRole('link')).toHaveCount(0)
    await search.fill('')
    await page.getByRole('button', { name: '转 CBZ', exact: true }).click()
    await expect(page.locator('.history-row').filter({ hasText: 'Convert Me' })).toBeVisible({ timeout: 15_000 })
    await expect(page.locator('.history-type')).toHaveText(['转 CBZ'])
    expect(errors).toEqual([])
  })
})

test('普通用户不能直接打开管理排查页', async ({ page, request, server }) => {
  await claim(request, server.url)
  expect((await request.post(server.url + '/api/v2/users', {
    headers, data: { email: reader, password },
  })).ok()).toBe(true)
  await page.goto(server.url + '/admin/media-problems')
  await signIn(page, reader)
  await expect(page).toHaveURL(server.url + '/')
  for (const path of ['duplicate-files', 'missing-posters', 'history', 'stats', 'tasks#history']) {
    await page.goto(server.url + '/admin/' + path)
    await expect(page).toHaveURL(server.url + '/')
  }
})
