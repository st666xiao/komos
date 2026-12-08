import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { readFile } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { captureG4, observeG4 } from './g4-capture'
import { repo, test } from './server'

const admin = 'g4-series@example.test'
const reader = 'g4-series-reader@example.test'
const password = 'Fixture-only-password-42'

interface FixtureBook {
  id: string
  seriesId: string
  size: string
  metadata: { title: string }
}

async function seed(request: APIRequestContext, server: { url: string; shelf: string }) {
  const claimed = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': admin, 'X-Komga-Password': password },
  })
  expect(claimed.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(admin + ':' + password).toString('base64') }
  async function call<T>(path: string, method = 'GET', data?: unknown): Promise<T> {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), path + ' ' + response.status()).toBe(true)
    return response.status() === 204 ? undefined : response.json()
  }
  const root = join(dirname(server.shelf), 'g4-series')
  execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root])
  await call('/api/v1/libraries', 'POST', { name: '海边书库', root })
  const books = () => call<{ content: FixtureBook[] }>('/api/v1/books?size=10&media_status=READY')
  await expect.poll(async () => (await books()).content.length, { timeout: 20_000 }).toBe(4)
  const rows = (await books()).content
  const book = (title: string) => rows.find(row => row.metadata.title === title)!
  const [first, running, next, other] = ['灯塔来信', '潮汐手札', '远海回声', '受限测试原名'].map(book)
  for (const [volume, date] of [[first, '2024-05-13'], [running, '2025-10-02'], [next, '2024-09-11']] as const) {
    await call('/api/v1/books/' + volume.id + '/metadata', 'PATCH', {
      releaseDate: date, releaseDateLock: true,
    })
  }
  await call('/api/v1/books/' + first.id + '/read-progress', 'PATCH', { completed: true })
  await call('/api/v1/books/' + running.id + '/read-progress', 'PATCH', { page: 8 })
  await call('/api/v2/users', 'POST', { email: reader, password, roles: ['PAGE_STREAMING'] })
  return { first, running, next, other }
}

async function login(page: Page, url: string, email: string) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
}

test('系列卷册使用真实发行日排序和阅读状态，下载遵循权限', async ({ server, request, page, browser }, info) => {
  const { first, running, next, other } = await seed(request, server)
  const url = server.url + '/series/' + running.seriesId
  const errors = await observeG4(page)
  await login(page, server.url, admin)
  await page.goto(url)
  await expect(page.getByRole('heading', { name: '海风来信', exact: true })).toBeVisible()
  const volumes = page.getByRole('region', { name: '卷册' })
  const sort = volumes.getByRole('button', { name: /^排序/ })
  await sort.click()
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  await volumes.getByRole('button', { name: '发行日', exact: true }).click()
  await sort.click()
  await volumes.getByRole('button', { name: '倒序', exact: true }).click()
  await volumes.getByRole('button', { name: '列表', exact: true }).click()
  const links = volumes.locator('a.volume-row[href^="/books/"]')
  await expect(links).toHaveText([/潮汐手札/, /远海回声/, /灯塔来信/])
  const row = volumes.locator(`a[href="/books/${running.id}"]`)
  await expect(row).toContainText('2025-10-02')
  await expect(row).toContainText(/16\s*页/)
  await expect(row).toContainText(running.size)
  await expect(row).toContainText(/P\s*8\/16/)
  await volumes.getByRole('heading').evaluate(heading => {
    heading.scrollIntoView({ block: 'center' })
  })
  await captureG4(page, info, 'series')

  await volumes.getByRole('combobox', { name: '格式' }).selectOption('CBZ')
  await volumes.getByRole('button', { name: '没读过', exact: true }).click()
  await expect(links).toHaveCount(1)
  await expect(links).toHaveAttribute('href', '/books/' + next.id)
  await page.reload()
  await expect(volumes.getByRole('button', { name: '列表', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await expect(volumes.getByRole('button', { name: '没读过', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await expect(volumes.getByRole('combobox', { name: '格式' })).toHaveValue('CBZ')
  await expect(sort).toContainText(/发行日.*↓/)
  await expect(links).toHaveAttribute('href', '/books/' + next.id)

  const download = page.getByRole('link', { name: /^下载整部 ZIP/ })
  await expect(download).toContainText(/·\s*[\d.]+\s*(?:[KMGT]i?B|B)/)
  const path = await download.getAttribute('href')
  const response = await page.request.get(server.url + path)
  expect(response.ok()).toBe(true)
  expect(response.headers()['content-type']).toBe('application/zip')
  const pending = page.waitForEvent('download')
  await download.click()
  const archive = await pending
  expect(archive.suggestedFilename()).toBe('海风来信.zip')
  const bytes = await readFile((await archive.path())!)
  expect(bytes.readUInt32LE(0)).toBe(0x04034b50)
  expect(bytes.readUInt32LE(bytes.length - 22)).toBe(0x06054b50)
  for (const name of ['01.cbz', '02.cbz', '03.cbz']) {
    expect(bytes.includes(Buffer.from(name))).toBe(true)
  }

  await page.goto(server.url + '/series/' + other.seriesId)
  await expect(volumes.getByRole('button', { name: '全部', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await expect(volumes.getByRole('button', { name: '封面', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await expect(links).toHaveCount(1)
  await expect(links).not.toHaveAttribute('href', '/books/' + first.id)

  const context = await browser.newContext({ ...info.project.use })
  try {
    const restricted = await context.newPage()
    const restrictedErrors = await observeG4(restricted)
    await login(restricted, server.url, reader)
    await restricted.goto(url)
    await expect(restricted.getByRole('heading', { name: '海风来信', exact: true })).toBeVisible()
    await expect(restricted.getByRole('link', { name: /^下载整部 ZIP/ })).toHaveCount(0)
    expect((await restricted.request.get(server.url + path)).status()).toBe(403)
    expect(await restricted.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    expect(restrictedErrors).toEqual([])
  } finally {
    await context.close()
  }
  expect(errors).toEqual([])
})
