import { expect, type APIRequestContext, type Page, type TestInfo } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { repo, test } from './server'

const email = 'me-reader@example.test'
const password = 'Synthetic-reader-42'
const nextPassword = 'Synthetic-new-reader-84'
const keysPath = '/api/v2/users/me/api-keys'

async function seed(request: APIRequestContext, server: { url: string; shelf: string }, withBook = false) {
  const adminEmail = 'me-admin@example.test'
  const claim = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': adminEmail, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const admin = { Authorization: 'Basic ' + Buffer.from(adminEmail + ':' + password).toString('base64') }
  if (withBook) {
    const root = join(dirname(server.shelf), 'me-books')
    execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root])
    const library = await request.post(server.url + '/api/v1/libraries', {
      headers: admin, data: { name: '偏好测试书库', root },
    })
    expect(library.ok()).toBe(true)
  }
  const user = await request.post(server.url + '/api/v2/users', {
    headers: admin,
    data: { email, password, roles: ['KOBO_SYNC', 'KOREADER_SYNC', 'PAGE_STREAMING', 'FILE_DOWNLOAD'],
      sharedLibraries: { all: true, libraryIds: [] } },
  })
  expect(user.ok()).toBe(true)
}

async function signIn(page: Page, secret: string) {
  await page.getByLabel('邮箱', { exact: true }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(secret)
  await page.getByRole('button', { name: '登录', exact: true }).click()
}

function trackErrors(page: Page) {
  const errors: string[] = []
  page.on('pageerror', () => errors.push('页面脚本异常'))
  page.on('console', message => {
    if (message.type() === 'error'
      && !(message.text().startsWith('Failed to load resource') && message.text().includes('401')
        && new URL(message.location().url || page.url()).pathname === '/api/v2/users/me')) errors.push(message.text())
  })
  return errors
}

async function shot(page: Page, info: TestInfo, name: string) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  if (process.env.M6_5_CAPTURE !== '1') return
  const dir = join(repo, 'docs/progress/shots/m6-5')
  await mkdir(dir, { recursive: true })
  await page.evaluate(() => document.fonts.ready.then(() => undefined))
  await page.screenshot({
    path: join(dir, info.project.name + '-' + name + '.jpg'),
    type: 'jpeg', quality: 80, animations: 'disabled',
    mask: [page.locator('[data-secret]')], maskColor: '#777777',
  })
}

test.afterEach(async ({ page }, info) => {
  if (info.status !== info.expectedStatus && !page.isClosed()) {
    await page.locator('[data-secret]').evaluateAll(nodes => {
      for (const node of nodes) node.replaceWith(document.createTextNode('[已遮盖]'))
    }).catch(() => {})
  }
})

test('设备向导本地出码，密钥只显示一次且可吊销', async ({ page, context, request, server }, info) => {
  await seed(request, server)
  await context.grantPermissions(['clipboard-read', 'clipboard-write'], { origin: server.url })
  const errors = trackErrors(page)
  const external: string[] = []
  await page.route('**/*', route => {
    if (new URL(route.request().url()).origin === server.url) return route.continue()
    external.push(new URL(route.request().url()).origin)
    return route.abort()
  })
  await page.goto(server.url + '/me/devices')
  await signIn(page, password)
  await page.getByRole('heading', { name: '设备连接' }).waitFor()
  await page.getByRole('button', { name: '连接 Kobo' }).click()
  const created = page.waitForResponse(res => res.url().endsWith(keysPath) && res.request().method() === 'POST')
  await page.getByRole('button', { name: '生成设备密钥' }).click()
  const response = await created
  expect(response.ok()).toBe(true)
  const { key, id } = await response.json()
  expect(typeof key === 'string' && /^[a-f0-9]{32}$/.test(key)).toBe(true)
  const endpoint = server.url + '/kobo/' + key + '/'
  await expect.poll(async () => (await page.locator('[data-secret]').allTextContents()).some(text => text.includes(endpoint))).toBe(true)
  const qr = page.getByRole('img', { name: 'Kobo 地址二维码' })
  await expect(qr).toBeVisible()
  expect(await qr.evaluate(node => node instanceof HTMLCanvasElement
    && new Set(node.getContext('2d')!.getImageData(0, 0, node.width, node.height).data).size > 1)).toBe(true)
  if (process.env.M6_5_CAPTURE === '1') {
    await page.locator('.wizard').evaluate(node => {
      const offset = innerHeight <= 640 ? 70 : 0
      window.scrollTo({ top: window.scrollY + node.getBoundingClientRect().top - offset, behavior: 'instant' })
    })
  }
  await shot(page, info, 'devices-wizard')
  if (info.project.use.viewport!.width <= 720 && process.env.M6_5_CAPTURE === '1') {
    await qr.evaluate(node => node.scrollIntoView({ block: 'center', behavior: 'instant' }))
    await shot(page, info, 'devices-qr')
  }
  await page.locator('.wizard').getByRole('button', { name: '复制', exact: true }).click()
  expect((await page.evaluate(() => navigator.clipboard.readText())) === 'api_endpoint=' + endpoint).toBe(true)
  const before = await request.get(endpoint + 'v1/initialization')
  expect(before.status()).toBe(200)
  await page.getByRole('button', { name: '收起向导' }).click()
  expect((await page.locator('body').innerText()).includes(key)).toBe(false)
  if (process.env.M6_5_CAPTURE === '1') await page.evaluate(() => window.scrollTo({ top: 0, behavior: 'instant' }))
  await shot(page, info, 'devices')
  await page.getByRole('button', { name: '下次全部重新同步' }).click()
  const resetting = page.waitForResponse(res => res.url().includes('/api/v1/syncpoints/me?') && res.request().method() === 'DELETE')
  await page.getByRole('dialog').getByRole('button', { name: '确认重置同步点' }).click()
  const reset = await resetting
  expect(new URL(reset.url()).searchParams.get('key_id')).toBe(id)
  expect(reset.status()).toBe(204)
  await expect(page.getByRole('status').filter({ hasText: '已重置同步点' })).toBeVisible()

  await page.getByRole('link', { name: 'API 密钥', exact: true }).click()
  const row = page.getByRole('row', { name: /Kobo 设备/ })
  await expect(row).toBeVisible()
  await expect(row).not.toContainText('没用过')
  expect((await page.locator('body').innerText()).includes(key)).toBe(false)
  await shot(page, info, 'api-keys')
  await page.getByRole('button', { name: '新建密钥' }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('备注').fill('合成脚本')
  await dialog.getByRole('button', { name: '生成密钥' }).click()
  const secret = dialog.locator('[data-secret]')
  await expect(secret).toBeVisible()
  const oneTime = await secret.innerText()
  expect(/^[a-f0-9]{32}$/.test(oneTime)).toBe(true)
  await shot(page, info, 'api-key-created')
  await dialog.getByRole('button', { name: '我已经记下了' }).click()
  await expect(page.getByRole('row', { name: /合成脚本/ })).toContainText('没用过')
  expect((await page.locator('body').innerText()).includes(oneTime)).toBe(false)
  await row.getByRole('button', { name: '吊销' }).click()
  await page.getByRole('dialog').getByRole('button', { name: '确认吊销' }).click()
  await expect(row).toHaveCount(0)
  expect([401, 403].includes((await request.get(endpoint + 'v1/initialization')).status())).toBe(true)
  await page.getByRole('link', { name: '设备连接', exact: true }).click()
  for (const device of ['KOReader', 'OPDS / 漫画 App']) {
    await page.getByRole('button', { name: '连接 ' + device, exact: true }).click()
    const creation = page.waitForResponse(res => res.url().endsWith(keysPath) && res.request().method() === 'POST')
    await page.getByRole('button', { name: '生成设备密钥' }).click()
    const { key: clientKey } = await (await creation).json()
    if (device === 'KOReader') {
      await expect(page.getByRole('img', { name: 'KOReader 同步地址二维码' })).toBeVisible()
      const auth = await request.get(server.url + '/koreader/users/auth', {
        headers: { 'X-Auth-User': clientKey, 'X-Auth-Key': '0'.repeat(32) },
      })
      expect(auth.status()).toBe(200)
    } else {
      await expect(page.getByRole('img', { name: 'OPDS 1.2 目录二维码' })).toBeVisible()
      await expect(page.getByRole('img', { name: 'OPDS 2 目录二维码' })).toBeVisible()
      for (const version of ['v1.2', 'v2']) {
        const catalog = await request.get(server.url + '/opds/' + version + '/catalog', {
          headers: { 'X-API-Key': clientKey, Accept: version === 'v2' ? 'application/opds+json' : 'application/atom+xml' },
        })
        expect(catalog.status()).toBe(200)
      }
    }
    await page.getByRole('button', { name: '收起向导' }).click()
    expect((await page.locator('body').innerText()).includes(clientKey)).toBe(false)
  }
  expect(external).toEqual([])
  expect(errors).toEqual([])
})

test('登录失败告警、账号改密与阅读偏好使用真后端', async ({ page, request, server }, info) => {
  await seed(request, server, true)
  const errors = trackErrors(page)
  await page.goto(server.url + '/me/logins')
  await signIn(page, 'Synthetic-wrong-password')
  await expect(page.getByRole('alert')).toBeVisible()
  await signIn(page, password)
  await expect(page.getByRole('alert').filter({ hasText: '登录失败' })).toBeVisible()
  await page.getByRole('button', { name: '密码', exact: true }).click()
  await expect(page.getByRole('row', { name: /密码.*失败/ })).toHaveCount(1)
  await page.getByRole('button', { name: 'OAuth', exact: true }).click()
  await expect(page.getByRole('row', { name: /密码.*失败/ })).toHaveCount(0)
  await page.getByRole('button', { name: '全部', exact: true }).click()
  await shot(page, info, 'logins')

  const whoami = server.url + '/api/v2/users/me'
  const other = await page.context().browser()!.newContext()
  try {
    const login = await other.request.post(server.url + '/api/rr/v1/auth/login', { data: { email, password } })
    expect(login.ok()).toBe(true)
    expect((await other.request.get(whoami)).status()).toBe(200)
    await page.getByRole('button', { name: '退出其他设备' }).click()
    await expect(page.getByRole('button', { name: '取消' })).toBeFocused()
    await page.getByRole('button', { name: '取消' }).click()
    expect((await other.request.get(whoami)).status()).toBe(200)
    await page.getByRole('button', { name: '退出其他设备' }).click()
    await page.getByRole('button', { name: '确定退出' }).click()
    await expect(page.getByText('其他设备已退出登录。')).toBeVisible()
    expect((await other.request.get(whoami)).status()).toBe(401)
    expect((await page.request.get(whoami)).status()).toBe(200)
  } finally {
    await other.close()
  }

  if (info.project.use.viewport!.width <= 640) {
    await expect(page.getByRole('columnheader', { name: '地址' })).toBeHidden()
    await expect(page.locator('td.hide-s').first()).toBeHidden()
  }

  await page.getByRole('link', { name: '账号与密码' }).click()
  await expect(page.getByText('偏好测试书库', { exact: true })).toBeVisible()
  await shot(page, info, 'account')
  await page.getByLabel('当前密码', { exact: true }).fill(password)
  await page.getByLabel('新密码', { exact: true }).fill(nextPassword)
  await page.getByLabel('再输一次', { exact: true }).fill(nextPassword)
  await page.getByRole('button', { name: '改密码' }).click()
  await expect(page).toHaveURL(/\/login\?/)
  await signIn(page, nextPassword)
  await expect(page).toHaveURL(server.url + '/me/account')
  expect((await page.request.patch(server.url + '/api/rr/v1/preferences', {
    data: { comicReader: { background: 'gray' } },
  })).status()).toBe(200)

  await page.getByRole('link', { name: '阅读器', exact: true }).click()
  for (const option of ['纵向分页', '书脊']) {
    const saving = page.waitForResponse(res => res.url().endsWith('/preferences') && res.request().method() === 'PATCH')
    await page.getByRole('button', { name: option, exact: true }).click()
    expect((await saving).ok()).toBe(true)
  }
  await shot(page, info, 'reading')
  async function books() {
    const response = await page.request.get(server.url + '/api/v1/books?size=30&media_status=READY')
    const { content } = await response.json()
    return new Map<string, string>(content.map((item: { id: string; metadata: { title: string } }) => [item.metadata.title, item.id]))
  }
  await expect.poll(async () => [...(await books()).keys()], { timeout: 15_000 })
    .toEqual(expect.arrayContaining(['灯塔来信', '潮汐手札', '远海回声']))
  const ids = await books()
  for (const [title, data] of [['潮汐手札', { completed: true }], ['远海回声', { page: 2 }]] as const) {
    const progress = await page.request.patch(server.url + '/api/v1/books/' + ids.get(title) + '/read-progress', { data })
    expect(progress.status()).toBe(204)
  }
  await page.goto(server.url + '/books/' + ids.get('灯塔来信') + '/read?incognito=true')
  const reader = page.locator('.comic-reader')
  await expect(reader).toHaveAttribute('data-direction', 'vertical')
  await expect(reader).toHaveAttribute('data-skin', 'spine')
  await expect(reader).toHaveAttribute('data-bg', 'gray')
  await page.goto(server.url + '/me')
  await expect(page.getByRole('heading', { name: '阅读进度' })).toBeVisible()
  await expect(page.locator('.me-stats dd')).toHaveText(['1', '1', '1'])
  await expect(page.getByText('已建 0 把设备密钥')).toBeVisible()
  await expect(page.getByText(/有 1 次登录失败/)).toBeVisible()
  await shot(page, info, 'overview')
  const nextTheme = info.project.name.endsWith('-dark') ? 'paper' : 'ink'
  if (info.project.use.viewport!.width <= 720) {
    await page.getByRole('navigation', { name: '底部导航' }).getByRole('link', { name: '我的' }).click()
    await expect(page).toHaveURL(server.url + '/me')
    await page.getByRole('link', { name: '外观', exact: true }).click()
  } else {
    await page.locator('.acct > button').click()
    await page.locator('#acct-menu').getByRole('link', { name: '外观', exact: true }).click()
  }
  await expect(page).toHaveURL(server.url + '/me/appearance')
  await page.getByRole('radio', { name: nextTheme === 'paper' ? '原稿纸' : '墨纸', exact: true }).click()
  await expect(page.locator('html')).toHaveAttribute('data-theme', nextTheme)
  await expect(page.getByRole('radio', { name: nextTheme === 'paper' ? '原稿纸' : '墨纸', exact: true }))
    .toHaveAttribute('aria-checked', 'true')
  const motionSwitch = page.getByRole('switch', { name: '页面动效', exact: true })
  await motionSwitch.click()
  await expect(page.locator('html')).toHaveAttribute('data-no-motion', '')
  await page.reload()
  await expect(page.getByRole('switch', { name: '页面动效', exact: true })).toHaveAttribute('aria-checked', 'false')
  await expect(page.locator('html')).toHaveAttribute('data-no-motion', '')
  await page.getByRole('link', { name: '阅读器', exact: true }).click()
  await expect(page.getByRole('heading', { name: '阅读器', exact: true })).toBeVisible()
  expect(errors).toEqual([])
})
