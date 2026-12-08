import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { test } from './server'

const ADMIN = 's3-admin@example.test'
const READER = 's3-reader@example.test'
const PASS = 'Synthetic-s3-password-42'

async function seedUsers(request: APIRequestContext, url: string) {
  const claim = await request.post(url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': ADMIN, 'X-Komga-Password': PASS },
  })
  expect(claim.ok()).toBe(true)
  const adminAuth = {
    Authorization: 'Basic ' + Buffer.from(`${ADMIN}:${PASS}`).toString('base64'),
  }
  const createReader = await request.post(url + '/api/v2/users', {
    headers: adminAuth,
    data: {
      email: READER,
      password: PASS,
      roles: ['PAGE_STREAMING'],
      sharedLibraries: { all: true, libraryIds: [] },
    },
  })
  expect(createReader.ok()).toBe(true)
}

function trackUnexpectedErrors(page: Page) {
  const errors: string[] = []
  page.on('pageerror', err => errors.push(err.message))
  page.on('console', msg => {
    if (msg.type() !== 'error') return
    const text = msg.text()
    if (/^Failed to load resource:.*\b(401|429)\b/.test(text)) return
    errors.push(`${text} (${msg.location().url})`)
  })
  return errors
}

test('验证码触发、换图、错码/过期、保留密码、读屏属性与离开丢弃', async ({ page, server, request }) => {
  await seedUsers(request, server.url)
  const errors = trackUnexpectedErrors(page)

  await page.goto(server.url + '/login')
  await expect(page.getByRole('heading', { name: '登录', exact: true })).toBeVisible()

  // 平时看不到验证码
  await expect(page.getByLabel('看图输入 4 个字符')).toHaveCount(0)
  await expect(page.getByRole('button', { name: '换一张验证码' })).toHaveCount(0)

  const emailInput = page.getByLabel('邮箱', { exact: true })
  const passInput = page.getByLabel('密码', { exact: true })
  const submitBtn = page.locator('button[type=submit]')

  await emailInput.fill(READER)
  await passInput.fill('wrong-pass')

  // 错 1、2 次没有验证码
  for (let i = 0; i < 2; i++) {
    await submitBtn.click()
    await expect(page.getByRole('alert')).toContainText('邮箱或密码不对')
    await expect(page.getByLabel('看图输入 4 个字符')).toHaveCount(0)
  }

  // 错第 3 次出现验证码，密码不用重输
  await submitBtn.click()
  await expect(page.getByRole('alert')).toContainText('邮箱或密码不对')
  await expect(page.getByRole('alert')).toContainText('再试时请填一下图里的字符')

  const codeInput = page.getByLabel('看图输入 4 个字符')
  const imgBtn = page.getByRole('button', { name: '换一张验证码' })
  const imgEl = imgBtn.locator('img')
  await expect(codeInput).toBeVisible()
  await expect(imgBtn).toBeVisible()
  await expect(passInput).toHaveValue('wrong-pass')

  // 输入属性与图片分辨率检查
  await expect(codeInput).toHaveAttribute('autocomplete', 'off')
  await expect(codeInput).toHaveAttribute('autocapitalize', 'characters')
  await expect(codeInput).toHaveAttribute('autocorrect', 'off')
  await expect(codeInput).toHaveAttribute('spellcheck', 'false')
  await expect(codeInput).toHaveAttribute('maxlength', '4')
  await expect(codeInput).toHaveAttribute('inputmode', 'text')
  const firstSrc = await imgEl.getAttribute('src')
  expect(firstSrc).toMatch(/^data:image\/png;base64,/)
  await expect.poll(() => imgEl.evaluate((el: HTMLImageElement) => el.naturalWidth)).toBe(312)
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)

  // 点图换一张并聚焦输入框
  await imgBtn.click()
  await expect.poll(() => imgEl.getAttribute('src')).not.toBe(firstSrc)
  await expect(codeInput).toBeFocused()
  const secondSrc = await imgEl.getAttribute('src')

  // 点文字按钮再换一张
  await page.getByRole('button', { name: '看不清，换一张' }).click()
  await expect.poll(() => imgEl.getAttribute('src')).not.toBe(secondSrc)
  const thirdSrc = await imgEl.getAttribute('src')

  // 输错验证码 → 提示验证码不对、自动换图、清空验证码框、密码保持不变
  await codeInput.fill('aaaa')
  await submitBtn.click()
  await expect(page.getByRole('alert')).toContainText('验证码不对')
  await expect(page.getByRole('alert')).toContainText('已换一张，密码不用重输')
  await expect(codeInput).toHaveValue('')
  await expect(codeInput).toHaveAttribute('aria-invalid', 'true')
  await expect(passInput).toHaveValue('wrong-pass')
  await expect.poll(() => imgEl.getAttribute('src')).not.toBe(thirdSrc)
  const fourthSrc = await imgEl.getAttribute('src')

  // 模拟服务端返回验证码过期
  await page.route('**/api/v2/users/me*', route =>
    route.fulfill({
      status: 401,
      headers: {
        'Content-Type': 'application/json',
        'X-RR-Captcha-Required': '1',
        'X-RR-Captcha-Error': 'expired',
      },
      body: JSON.stringify({ status: 401, error: 'Unauthorized', message: 'Invalid or expired captcha' }),
    }),
  { times: 1 })
  await codeInput.fill('ABCD')
  await submitBtn.click()
  await expect(page.getByRole('alert')).toContainText('验证码过期了')
  await expect(page.getByRole('alert')).toContainText('已换一张，再填一次')
  await expect(passInput).toHaveValue('wrong-pass')
  await expect.poll(() => imgEl.getAttribute('src')).not.toBe(fourthSrc)

  // 离开页面再回来，验证码状态丢掉
  await page.goto(server.url + '/setup')
  await expect(page).toHaveURL(/\/login$/)
  await expect(page.getByLabel('看图输入 4 个字符')).toHaveCount(0)
  const storageDump = await page.evaluate(() =>
    JSON.stringify({ local: { ...localStorage }, session: { ...sessionStorage } }),
  )
  expect(storageDump).not.toMatch(/captcha/i)
  expect(errors).toEqual([])
})

test('busy 时不可重复提交，15 次硬锁后隐藏验证码并禁用提交', async ({ page, server, request }) => {
  await seedUsers(request, server.url)
  const errors = trackUnexpectedErrors(page)

  await page.goto(server.url + '/login')
  const emailInput = page.getByLabel('邮箱', { exact: true })
  const passInput = page.getByLabel('密码', { exact: true })
  const submitBtn = page.locator('button[type=submit]')

  await emailInput.fill(READER)
  await passInput.fill('wrong-pass')

  let meCount = 0
  let releasePending!: () => void
  const gate = new Promise<void>(resolve => { releasePending = resolve })
  await page.route('**/api/v2/users/me*', async route => {
    meCount += 1
    await gate
    await route.fulfill({
      status: 401,
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ status: 401, error: 'Unauthorized', message: 'Invalid credentials' }),
    })
  }, { times: 1 })

  await submitBtn.click()
  await expect(submitBtn).toBeDisabled()
  await expect(emailInput).toBeDisabled()
  await expect(passInput).toBeDisabled()
  await submitBtn.click({ force: true })
  await expect.poll(() => meCount).toBe(1)
  releasePending()
  await expect(submitBtn).toBeEnabled()

  // 模拟 429 硬锁（无 X-RR-Captcha-Required）
  await page.route('**/api/v2/users/me*', route =>
    route.fulfill({
      status: 429,
      headers: {
        'Content-Type': 'application/json',
        'Retry-After': '900',
      },
      body: JSON.stringify({
        status: 429,
        error: 'Too Many Requests',
        message: 'Too many failed login attempts. Try again later.',
        retryAfterSecs: 900,
      }),
    }),
  { times: 1 })

  await submitBtn.click()
  await expect(page.getByRole('alert')).toContainText('试得太多了')
  await expect(page.getByRole('alert')).toContainText('这个网络 15 分钟后再试。已登录的设备不受影响。')
  await expect(page.getByLabel('看图输入 4 个字符')).toHaveCount(0)
  await expect(submitBtn).toBeDisabled()
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  expect(errors).toEqual([])
})
