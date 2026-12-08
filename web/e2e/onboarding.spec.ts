import { expect, type Page } from '@playwright/test'
import { basename, dirname, join } from 'node:path'
import { mkdir } from 'node:fs/promises'
import { repo, test } from './server'

const admin = 'admin@example.test'
const reader = 'reader@example.test'
const password = 'Fixture-only-password-42'

async function fillAccount(page: Page, email: string, secret: string) {
  await page.getByRole('textbox', { name: /邮箱/ }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(secret)
}

test('真实认领、文件夹选择、SSE 扫描、登录回跳和管理员守卫', async ({ page, server, request }, info) => {
  const errors: string[] = []
  // Chromium reports intentional 401 responses as network diagnostics.
  page.on('console', message => {
    if (message.type() === 'error' && !/^Failed to load resource:.*\b401\b/.test(message.text()) &&
      !(/^Failed to load resource:.*\b503\b/.test(message.text()) &&
        /\/api\/ext\/(ratings|display-titles)$/.test(message.location().url))) {
      errors.push(message.text() + ' ' + message.location().url)
    }
  })
  page.on('pageerror', error => errors.push(error.message))
  const cdp = await page.context().newCDPSession(page)
  await cdp.send('Network.enable')
  const bookEvents: string[] = []
  cdp.on('Network.eventSourceMessageReceived', event => {
    if (event.eventName === 'BookAdded') bookEvents.push(JSON.parse(event.data).bookId)
  })

  const shots = join(repo, 'docs/progress/shots/m6-0')
  async function capture(name: string) {
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    if (process.env.M6_CAPTURE === '1') {
      await mkdir(shots, { recursive: true })
      await page.screenshot({
        path: join(shots, `${info.project.name}-${name}.jpg`),
        type: 'jpeg',
        quality: 80,
        animations: 'disabled',
      })
    }
  }

  await page.goto(server.url)
  await expect(page).toHaveURL(/\/setup$/)
  await expect(page).toHaveTitle('阅读室 · Komos')
  await expect(page.getByRole('heading', { name: '建管理员账号' })).toBeVisible()
  await expect(page.locator('html')).toHaveAttribute('data-theme',
    info.project.use.colorScheme === 'dark' ? 'ink' : 'paper')
  await capture('setup-1')
  await fillAccount(page, admin, password)
  await page.getByLabel('再输一次').fill(password + '-mismatch')
  await page.getByRole('button', { name: '下一步' }).click()
  await expect(page.getByRole('alert')).toContainText('两次密码不一致')
  await page.getByLabel('再输一次').fill(password)
  await page.getByRole('button', { name: '下一步' }).click()
  await expect(page.getByRole('heading', { name: '添加第一个书库' })).toBeVisible()
  await page.getByLabel('书库名称').fill('合成漫画')
  await page.getByLabel('文件夹', { exact: true }).fill(dirname(server.shelf))
  await page.getByRole('button', { name: '浏览' }).click()
  await page.getByRole('button', { name: basename(server.shelf), exact: true }).click()
  await expect(page.getByLabel('文件夹', { exact: true })).toHaveValue(server.shelf)
  await expect(page.getByRole('button', { name: '先跳过' })).toBeInViewport({ ratio: 0.95 })
  await capture('setup-2')
  await page.getByRole('button', { name: '添加并开始扫描' }).click()
  await expect(page.getByRole('heading', { name: /好了，正在扫描|已提交扫描/ })).toBeVisible()
  await expect.poll(() => bookEvents.length, { timeout: 20_000 }).toBeGreaterThan(0)
  await expect(page.getByRole('status')).toContainText(/已找到 [1-9]\d* 本书/, { timeout: 15_000 })
  await capture('setup-3')
  await page.getByRole('button', { name: '进入书库' }).click()
  await expect(page.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()
  expect((await (await page.request.get(server.url + '/api/v2/users/me')).json()).email).toBe(admin)

  const created = await request.post(server.url + '/api/v2/users', {
    headers: { Authorization: 'Basic ' + Buffer.from(admin + ':' + password).toString('base64') },
    data: { email: reader, password, roles: [] },
  })
  expect(created.status()).toBe(201)
  expect((await created.json()).roles).not.toContain('ADMIN')

  if (info.project.use.hasTouch) {
    await page.getByRole('link', { name: '我的' }).click()
    await page.locator('.me-room .side').getByRole('button', { name: '退出登录' }).click()
  } else {
    await page.locator('.acct > button').click()
    await page.locator('#acct-menu').getByRole('button', { name: '退出登录' }).click()
  }
  await expect(page).toHaveURL(/\/login$/)
  const providersResponse = page.waitForResponse(response => response.url().endsWith('/api/v1/oauth2/providers'))
  await page.goto(server.url + '/setup')
  await expect(page).toHaveURL(/\/login$/)
  expect((await providersResponse).ok()).toBe(true)
  const providers = await page.request.get(server.url + '/api/v1/oauth2/providers')
  expect(await providers.json()).toEqual([])
  await expect(page.getByRole('heading', { name: '登录', exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: /^用.+登录/ })).toHaveCount(0)
  await capture('login')
  await page.goto(server.url + '/search?q=%E6%BC%AB%E7%94%BB#results')
  await expect(page).toHaveURL(/\/login\?redirect=/)
  expect(new URL(page.url()).searchParams.get('redirect')).toBe('/search?q=%E6%BC%AB%E7%94%BB#results')
  await fillAccount(page, reader, 'incorrect')
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page.getByRole('alert')).toContainText('邮箱或密码不对')
  await capture('login-error')
  await page.getByLabel('密码', { exact: true }).fill(password)
  await expect(page.getByRole('checkbox', { name: /记住我/ })).toBeChecked()
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(/\/search\?q=.*#results$/)
  expect((await page.context().cookies()).map(cookie => cookie.name)).toContain('komga-remember-me')
  await page.goto(server.url + '/admin')
  await expect(page).toHaveURL(server.url + '/')
  expect((await (await page.request.get(server.url + '/api/v2/users/me')).json()).email).toBe(reader)
  // A valid cookie for this same email must never mask a mistyped Basic password.
  await page.goto(server.url + '/setup')
  await expect(page).toHaveURL(/\/login$/)
  await fillAccount(page, reader, 'incorrect')
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page.getByRole('alert')).toContainText('邮箱或密码不对')
  expect((await page.context().cookies()).map(cookie => cookie.name)).not.toContain('komga-remember-me')

  await page.route('**/api/v1/oauth2/providers', route => route.fulfill({
    json: [{ name: 'GitHub', registrationId: 'github' }, { name: '家庭账号', registrationId: 'family' }],
  }))
  await page.goto(server.url + '/login?server_redirect=Y&error=ERR_1026')
  await expect(page.getByRole('link', { name: /用 GitHub 登录/ })).toHaveAttribute('href', '/oauth2/authorization/github')
  await expect(page.getByRole('alert')).toContainText('邮箱还没验证')
  await expect(page.getByRole('alert')).toBeInViewport({ ratio: 0.95 })
  await capture('oauth-error')

  const originalTheme = await page.locator('html').getAttribute('data-theme')
  await page.getByRole('button', { name: '切换昼夜主题' }).click()
  const changedTheme = originalTheme === 'paper' ? 'ink' : 'paper'
  await expect(page.locator('html')).toHaveAttribute('data-theme', changedTheme)
  await page.reload()
  await expect(page.locator('html')).toHaveAttribute('data-theme', changedTheme)
  expect(errors).toEqual([])
})

test('首次使用可以返回已创建账号的步骤，再跳过书库', async ({ page, server }) => {
  await page.goto(server.url)
  await fillAccount(page, admin, password)
  await page.getByLabel('再输一次').fill(password)
  await page.getByRole('button', { name: '下一步' }).click()
  await page.getByRole('button', { name: '上一步' }).click()
  await expect(page.getByLabel('邮箱（用来登录）')).toBeDisabled()
  await expect(page.getByLabel('邮箱（用来登录）')).toHaveValue(admin)
  await page.getByRole('button', { name: '下一步' }).click()
  await page.getByRole('button', { name: '先跳过' }).click()
  await expect(page).toHaveURL(server.url + '/')
  const libraries = await page.request.get(server.url + '/api/v1/libraries')
  expect(libraries.ok()).toBe(true)
  expect(await libraries.json()).toEqual([])
})
