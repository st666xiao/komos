import { expect, type APIRequestContext, type Page, type TestInfo } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { repo, test } from './server'

const adminEmail = 'tidy-admin@example.test'
const readerEmail = 'tidy-reader@example.test'
const reader2Email = 'tidy-reader2@example.test'
const password = 'Fixture-only-password-42'

function authHeader(email: string) {
  return {
    Authorization: 'Basic ' + Buffer.from(`${email}:${password}`).toString('base64'),
  }
}

function trackErrors(page: Page) {
  const errors: string[] = []
  let allowStatusErrors = false
  page.on('pageerror', err => errors.push(err.message))
  page.on('console', message => {
    if (message.type() !== 'error') return
    const text = message.text()
    const url = message.location().url || page.url()
    if (/\b401\b/.test(text) && /\/api\/v2\/users\/me$/.test(url)) return
    if (/\b503\b/.test(text) && /\/api\/ext\//.test(url)) return
    if (allowStatusErrors) return
    errors.push(`${text} (${url})`)
  })
  return {
    errors,
    setAllowStatusErrors(flag: boolean) {
      allowStatusErrors = flag
    },
  }
}

async function signInUi(page: Page, email: string) {
  await page.getByLabel('邮箱', { exact: true }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
}

async function seedUsers(request: APIRequestContext, serverUrl: string) {
  const claim = await request.post(`${serverUrl}/api/v1/claim`, {
    headers: { 'X-Komga-Email': adminEmail, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)

  for (const email of [readerEmail, reader2Email]) {
    const created = await request.post(`${serverUrl}/api/v2/users`, {
      headers: authHeader(adminEmail),
      data: {
        email,
        password,
        roles: ['PAGE_STREAMING', 'FILE_DOWNLOAD'],
        sharedLibraries: { all: true, libraryIds: [] },
      },
    })
    expect(created.status()).toBe(201)
  }
}

function makeTeaPaperThemeJson(overrides: Record<string, unknown> = {}) {
  return {
    spec: 1,
    id: 'tea-paper',
    name: '茶纸',
    version: '1.0.0',
    light: {
      colors: {
        paper: '#f3efe4',
        raised: '#faf7ef',
        'raised-2': '#e7e0cf',
        ink: '#21241d',
        text: '#1c2019',
        dim: '#4f5547',
        faint: '#6f7666',
        hanko: '#2f6b4f',
        'on-hanko': '#ffffff',
        gold: '#83641f',
        ok: '#2f7547',
        warn: '#8a5c10',
        'error-text': '#8b241c',
      },
    },
    dark: {
      colors: {
        paper: '#151814',
        raised: '#1d211b',
        'raised-2': '#262b23',
        ink: '#d6ded1',
        text: '#e4ebe0',
        dim: '#9aa594',
        faint: '#768271',
        hanko: '#62b08a',
        'on-hanko': '#0d1c14',
        gold: '#c6ab70',
        ok: '#78b48c',
        warn: '#d6a85a',
        'error-text': '#f3c7c1',
      },
    },
    button: 'round',
    density: 'loose',
    ...overrides,
  }
}

const CAPTURE_TARGETS = new Set([
  '1440x900-light',
  '1440x900-dark',
  '390x844-light',
  '390x844-dark',
])

async function captureShot(page: Page, info: TestInfo, name: string) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  if (process.env.M9_6_CAPTURE !== '1') return
  if (!CAPTURE_TARGETS.has(info.project.name)) return
  const dir = join(repo, 'docs/progress/shots/m9-6')
  await mkdir(dir, { recursive: true })
  await page.evaluate(() => document.fonts.ready.then(() => undefined))
  await page.screenshot({
    path: join(dir, `${info.project.name}-${name}.jpg`),
    type: 'jpeg',
    quality: 75,
    animations: 'disabled',
  })
}

test.describe('M9-6 设置整理、全站外观页与 AI 主题规则', () => {
  test('右上角我的菜单、管理入口分布、三项搬家偏好与权限隔离', async ({
    page,
    browser,
    request,
    server,
  }, info) => {
    test.setTimeout(90_000)
    await seedUsers(request, server.url)
    const tracker = trackErrors(page)
    const isMobile = (info.project.use.viewport?.width ?? 1440) <= 720

    await page.goto(`${server.url}/login`)
    await signInUi(page, adminEmail)
    await expect(page.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()

    // 旧设置按钮和面板已移除
    await expect(page.locator('#room-settings')).toHaveCount(0)
    await expect(page.locator('.mobile-settings')).toHaveCount(0)
    await expect(page.locator('.settings-trigger')).toHaveCount(0)

    if (!isMobile) {
      // 桌面：右上角「我的 ▾」菜单
      const trigger = page.locator('.acct > button')
      await expect(trigger).toBeVisible()
      await expect(trigger).toHaveAttribute('aria-expanded', 'false')
      await expect(trigger).toHaveAttribute('aria-controls', 'acct-menu')

      // 键盘聚焦并回车打开
      await trigger.focus()
      await page.keyboard.press('Enter')
      await expect(trigger).toHaveAttribute('aria-expanded', 'true')
      const menu = page.locator('#acct-menu')
      await expect(menu).toBeVisible()
      await expect(menu).not.toHaveAttribute('role', 'menu')
      await expect(menu).toContainText(adminEmail)
      for (const label of ['概览', '外观', '显示与书库', '阅读器', '设备连接']) {
        await expect(menu.getByRole('link', { name: label, exact: true })).toBeVisible()
      }
      await expect(menu.getByRole('button', { name: '退出登录', exact: true })).toBeVisible()
      await expect(menu.getByRole('link').first()).toHaveText('管理')
      await expect(menu.getByRole('link', { name: '管理', exact: true })).toHaveAttribute('href', '/admin')
      await expect(menu.getByRole('switch')).toHaveCount(0)

      // Esc 关闭并把焦点还给触发按钮
      await page.keyboard.press('Escape')
      await expect(menu).toBeHidden()
      await expect(trigger).toHaveAttribute('aria-expanded', 'false')
      await expect(trigger).toBeFocused()

      // Safari 点按钮不给焦点：焦点不在菜单里时 Esc 也要能关
      await trigger.click()
      await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur())
      await page.keyboard.press('Escape')
      await expect(menu).toBeHidden()

      // 点外面关闭
      await trigger.click()
      await expect(menu).toBeVisible()
      await page.locator('h1').click()
      await expect(menu).toBeHidden()

      // 换页关闭
      await trigger.click()
      await expect(menu).toBeVisible()
      await menu.getByRole('link', { name: '外观', exact: true }).click()
      await expect(page).toHaveURL(`${server.url}/me/appearance`)
      await expect(menu).toBeHidden()

      // 退出失败时在菜单里显示错误且不关闭
      tracker.setAllowStatusErrors(true)
      await page.route('**/api/logout', route =>
        route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ message: '模拟退出失败' }) }),
      )
      await trigger.click()
      await menu.getByRole('button', { name: '退出登录', exact: true }).click()
      await expect(menu.getByRole('alert')).toBeVisible()
      await expect(menu).toBeVisible()
      await page.unroute('**/api/logout')
      tracker.setAllowStatusErrors(false)
      await page.keyboard.press('Escape')

      // 用户 12-01：管理统一放进「我的」，电脑和手机同一个位置，主导航不放
      await expect(page.locator('.main-nav').getByRole('link', { name: '管理', exact: true })).toHaveCount(0)
      await expect(page.locator('.me-room .side a').first()).toHaveText('管理')
      await expect(page.locator('.me-room .side a').first()).toBeVisible()
    } else {
      // 手机：底栏进「我的」，无 .mobile-settings，管理入口在标签条第一个
      await page.getByRole('navigation', { name: '底部导航' }).getByRole('link', { name: '我的', exact: true }).click()
      await expect(page).toHaveURL(`${server.url}/me`)
      await expect(page.locator('.mobile-settings')).toHaveCount(0)
      const firstSideLink = page.locator('.me-room .side a').first()
      await expect(firstSideLink).toHaveText('管理')
      await expect(firstSideLink).toHaveAttribute('href', '/admin')
      await page.locator('.me-room .side').getByRole('link', { name: '外观', exact: true }).click()
      await expect(page).toHaveURL(`${server.url}/me/appearance`)
    }

    // 「我的 · 外观」：无范围切换和主题包节，管理员有「管理主题包」链到 /admin/appearance
    await expect(page.getByRole('radiogroup', { name: '改谁的外观' })).toHaveCount(0)
    await expect(page.locator('#sec-packs')).toHaveCount(0)
    await expect(page.getByRole('link', { name: '管理主题包', exact: true })).toHaveAttribute('href', '/admin/appearance')

    // 动效在「外观」：失败提示+重试，成功后刷新仍在且不进保存条
    const motionSwitch = page.getByRole('switch', { name: '页面动效', exact: true })
    await expect(motionSwitch).toHaveAttribute('aria-checked', 'true')
    tracker.setAllowStatusErrors(true)
    await page.route('**/api/rr/v1/preferences', async route => {
      if (route.request().method() === 'PATCH') {
        await route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ message: '模拟保存失败' }) })
        return
      }
      await route.continue()
    })
    await motionSwitch.click()
    await expect(page.locator('#sec-motion').getByRole('alert')).toBeVisible()
    await expect(page.locator('.ap')).not.toHaveAttribute('inert', '')
    await page.unroute('**/api/rr/v1/preferences')
    tracker.setAllowStatusErrors(false)
    await page.locator('#sec-motion').getByRole('button', { name: '重试', exact: true }).click()
    await expect(motionSwitch).toHaveAttribute('aria-checked', 'false')
    await expect(page.locator('.sv')).toHaveCount(0)
    await expect(page.locator('html')).toHaveAttribute('data-no-motion', '')
    await captureShot(page, info, 'me-appearance')

    await page.reload()
    await expect(page.getByRole('switch', { name: '页面动效', exact: true })).toHaveAttribute('aria-checked', 'false')

    // 「显示与书库」：显示中文书名、书库里隐藏已读立即保存，不进保存条
    await page.goto(`${server.url}/me/display`)
    await expect(page.getByRole('heading', { name: '显示与书库', exact: true })).toBeVisible()
    const localizedSwitch = page.getByRole('switch', { name: '显示中文书名', exact: true })
    const hideReadSwitch = page.getByRole('switch', { name: '书库里隐藏已读', exact: true })
    await expect(localizedSwitch).toHaveAttribute('aria-checked', 'true')
    await expect(hideReadSwitch).toHaveAttribute('aria-checked', 'false')

    const saveLocalized = page.waitForResponse(res => res.url().endsWith('/api/rr/v1/preferences') && res.request().method() === 'PATCH')
    await localizedSwitch.click()
    expect((await saveLocalized).ok()).toBe(true)
    await expect(localizedSwitch).toHaveAttribute('aria-checked', 'false')

    const saveHideRead = page.waitForResponse(res => res.url().endsWith('/api/rr/v1/preferences') && res.request().method() === 'PATCH')
    await hideReadSwitch.click()
    expect((await saveHideRead).ok()).toBe(true)
    await expect(hideReadSwitch).toHaveAttribute('aria-checked', 'true')
    await expect(page.locator('.g5-savebar .meta')).toContainText('没有未保存的改动')
    await captureShot(page, info, 'me-display')

    await page.reload()
    await expect(page.getByRole('switch', { name: '显示中文书名', exact: true })).toHaveAttribute('aria-checked', 'false')
    await expect(page.getByRole('switch', { name: '书库里隐藏已读', exact: true })).toHaveAttribute('aria-checked', 'true')

    // 「阅读器」改名，旧路径 /me/reading 保留，只有漫画和 EPUB 两段
    await page.goto(`${server.url}/me/reading`)
    await expect(page.getByRole('heading', { name: '阅读器', exact: true })).toBeVisible()
    await expect(page.getByRole('heading', { name: '漫画阅读器', exact: true })).toBeVisible()
    await expect(page.getByRole('heading', { name: '文字书（EPUB）', exact: true })).toBeVisible()
    await expect(page.getByRole('heading', { name: '书库与首页' })).toHaveCount(0)

    // 普通用户：无管理入口，访问 /admin/appearance 被拦，外观页显示「想要新风格，请管理员添加」
    const userCtx = await browser.newContext({ ...info.project.use })
    try {
      const userPage = await userCtx.newPage()
      await userPage.goto(`${server.url}/login`)
      await signInUi(userPage, readerEmail)
      await expect(userPage.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()
      await expect(userPage.getByRole('link', { name: '管理', exact: true })).toHaveCount(0)

      await userPage.goto(`${server.url}/admin/appearance`)
      await expect(userPage).toHaveURL(`${server.url}/`)

      await userPage.goto(`${server.url}/me/appearance`)
      await expect(userPage.getByText('想要新风格，请管理员添加')).toBeVisible()
      await expect(userPage.getByRole('link', { name: '管理主题包' })).toHaveCount(0)
      await expect(userPage.locator('.me-room .side').getByRole('link', { name: '管理', exact: true })).toHaveCount(0)
    } finally {
      await userCtx.close()
    }

    expect(tracker.errors).toEqual([])
  })

  test('全站外观页、默认外观隔离、设为全站默认、封面三项与服务器设置四种状态', async ({
    page,
    browser,
    request,
    server,
  }, info) => {
    test.setTimeout(120_000)
    await seedUsers(request, server.url)
    const tracker = trackErrors(page)

    // reader2 先自定义个人风格 slate
    const customRes = await request.patch(`${server.url}/api/rr/v1/preferences`, {
      headers: authHeader(reader2Email),
      data: { appearance: { style: 'slate' } },
    })
    expect(customRes.ok()).toBe(true)

    await page.goto(`${server.url}/login`)
    await signInUi(page, adminEmail)
    await expect(page.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()

    // 1. 进入 /admin/appearance，检查侧栏顺序（任务 -> 全站外观 -> 服务器设置）
    await page.goto(`${server.url}/admin/appearance`)
    await expect(page.getByRole('heading', { name: '全站外观', exact: true })).toBeVisible()
    const navTexts = await page.locator('.admin-side a').allInnerTexts()
    const tasksIdx = navTexts.findIndex(text => text.includes('任务'))
    const appearanceIdx = navTexts.findIndex(text => text.includes('全站外观'))
    const settingsIdx = navTexts.findIndex(text => text.includes('服务器设置'))
    expect(tasksIdx).toBeGreaterThan(-1)
    expect(appearanceIdx).toBe(tasksIdx + 1)
    expect(settingsIdx).toBe(appearanceIdx + 1)

    // 导入茶纸主题包（通过界面弹窗），再测试「设为全站默认」走保存条
    await page.getByRole('button', { name: '导入主题包', exact: true }).click()
    const dlg = page.getByRole('dialog', { name: '导入主题包' })
    await expect(dlg).toBeVisible()
    await captureShot(page, info, 'import-pick')

    await dlg.locator('input[type="file"]').setInputFiles({
      name: 'tea-paper.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify(makeTeaPaperThemeJson()), 'utf8'),
    })
    await dlg.getByRole('button', { name: '导入', exact: true }).click()
    await expect(dlg).toBeHidden()

    const packRow = page.locator('.packs .pack').filter({ hasText: '茶纸' })
    await expect(packRow).toBeVisible()
    const setDefaultBtn = packRow.getByRole('button', { name: '设为全站默认', exact: true })
    await setDefaultBtn.click()
    // 仅进入草稿与保存条，尚未生效；离开页面会撤回预览
    await expect(page.locator('.sv')).toBeVisible()
    await expect(page.getByRole('radio', { name: /圆角/ })).toHaveAttribute('aria-checked', 'true')
    await expect(page.getByRole('radio', { name: /宽松/ })).toHaveAttribute('aria-checked', 'true')
    const globalBeforeSave = await request.get(`${server.url}/api/v1/client-settings/global/list`, {
      headers: authHeader(adminEmail),
    })
    expect(globalBeforeSave.ok()).toBe(true)
    expect((await globalBeforeSave.json())['rr.appearance']?.value ?? '').not.toContain('tea-paper')

    await page.goto(`${server.url}/`)
    await expect(page.locator('html')).not.toHaveAttribute('data-button', 'round')
    await page.goto(`${server.url}/admin/appearance`)
    await expect(page.locator('.sv')).toHaveCount(0)

    await packRow.getByRole('button', { name: '设为全站默认', exact: true }).click()
    await expect(page.locator('.sv')).toBeVisible()

    // 保存后，「全站默认」徽章出现且不再显示「设为全站默认」按钮
    await page.locator('.sv').getByRole('button', { name: '保存', exact: true }).click()
    await expect(page.getByRole('status').first()).toContainText('全站默认已保存')
    await expect(packRow.locator('.badge').filter({ hasText: '全站默认' })).toBeVisible()
    await expect(packRow.getByRole('button', { name: '设为全站默认', exact: true })).toHaveCount(0)
    await captureShot(page, info, 'admin-appearance')

    // 验证：未改过的 reader 看到茶纸，而改过的 reader2 保持 slate
    const isDark = info.project.use.colorScheme === 'dark'
    for (const [email, expectedPaper] of [
      [readerEmail, isDark ? '#151814' : '#f3efe4'],
      [reader2Email, isDark ? '#12171b' : '#e9eef0'],
    ] as const) {
      const ctx = await browser.newContext({ ...info.project.use })
      try {
        const p = await ctx.newPage()
        await p.goto(`${server.url}/login`)
        await signInUi(p, email)
        await expect(p.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()
        await expect.poll(() =>
          p.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--paper').trim()),
        ).toBe(expectedPaper)
      } finally {
        await ctx.close()
      }
    }

    // 封面与书架三项独立保存，不触发默认外观保存条
    await page.getByRole('switch', { name: '封面拉伸填满（默认）' }).click()
    await page.getByRole('switch', { name: '没读过的封面模糊（默认）' }).click()
    await page.getByLabel('系列按首字分组').selectOption('pinyin')
    await expect(page.locator('.sv')).toHaveCount(0)
    await page.locator('.admin-block').filter({ hasText: '封面与书架' }).getByRole('button', { name: '保存', exact: true }).click()
    await expect(page.locator('.admin-block').filter({ hasText: '封面与书架' }).getByRole('status')).toContainText('已保存')
    await page.reload()
    await expect(page.getByRole('switch', { name: '封面拉伸填满（默认）' })).toHaveAttribute('aria-checked', 'true')
    await expect(page.getByRole('switch', { name: '没读过的封面模糊（默认）' })).toHaveAttribute('aria-checked', 'true')
    await expect(page.getByLabel('系列按首字分组')).toHaveValue('pinyin')

    // 2. 服务器设置页：无「全站界面」，第三方登录并入「登录与安全」，改动书库文件四种状态
    await page.goto(`${server.url}/admin/settings`)
    await expect(page.getByRole('heading', { name: '服务器设置', exact: true })).toBeVisible()
    await expect(page.getByRole('heading', { name: '全站界面' })).toHaveCount(0)

    const loginSection = page.locator('.admin-block').filter({ hasText: '登录与安全' })
    await expect(loginSection.getByRole('switch', { name: '登录页只显示第三方登录' })).toBeDisabled()
    await expect(loginSection.getByRole('switch', { name: '自动跳转第三方登录' })).toBeDisabled()

    // 四种状态 1：读取中
    let releaseSettings!: () => void
    const settingsGate = new Promise<void>(resolve => { releaseSettings = resolve })
    let delayOnce = true
    await page.route('**/api/v1/settings', async route => {
      if (delayOnce && route.request().method() === 'GET') {
        delayOnce = false
        await settingsGate
      }
      await route.continue()
    })
    const navPromise = page.reload()
    const fileWriteBlock = page.locator('.admin-block').filter({ hasText: '改动书库文件' })
    await expect(fileWriteBlock).toContainText('读取中')
    releaseSettings()
    await navPromise
    await page.unroute('**/api/v1/settings')

    // 四种状态 2：锁着（默认）
    await expect(fileWriteBlock).toContainText('已锁')
    await expect(fileWriteBlock).toContainText('网页上不能改动书库文件')
    await fileWriteBlock.locator('details.how summary').click()
    await expect(fileWriteBlock.locator('details.how')).toContainText('KOMGA_RS_ALLOW_FILE_WRITES=true')
    await captureShot(page, info, 'admin-settings')

    // 四种状态 3a：已打开，没有任何书库打开
    await page.route('**/api/v1/settings', async route => {
      if (route.request().method() === 'GET') {
        const res = await route.fetch()
        const json = await res.json()
        json.allowFileWrites = true
        await route.fulfill({ response: res, json })
        return
      }
      await route.continue()
    })
    await page.reload()
    await expect(fileWriteBlock).toContainText('已打开')
    await expect(fileWriteBlock).toContainText('网页上可以改动书库文件')
    await expect(fileWriteBlock).toContainText('还没有任何书库打开')
    await fileWriteBlock.locator('details.how summary').click()
    await expect(fileWriteBlock.locator('details.how')).toContainText('KOMGA_RS_ALLOW_FILE_WRITES')
    await page.unroute('**/api/v1/settings')

    // 四种状态 3b：已打开且有书库开启
    await page.route('**/api/v1/settings', async route => {
      if (route.request().method() === 'GET') {
        const res = await route.fetch()
        const json = await res.json()
        json.allowFileWrites = true
        await route.fulfill({ response: res, json })
        return
      }
      await route.continue()
    })
    await page.route('**/api/rr/v1/libraries', async route => {
      if (route.request().method() === 'GET') {
        await route.fulfill({
          status: 200,
          contentType: 'application/json',
          body: JSON.stringify([{
            id: 'lib-mm',
            name: 'MM',
            root: '/tmp/mm',
            scanForceModifiedTime: false,
            scanOnStartup: false,
            scanInterval: 'DAILY',
            oneshotsDirectory: null,
            analyzeDimensions: true,
            hashFiles: true,
            hashPages: false,
            hashKoreader: false,
            repairExtensions: false,
            convertToCbz: false,
            emptyTrashAfterScan: false,
            seriesCover: 'FIRST',
            importBarcodeIsbn: false,
            importComicInfoBook: true,
            importComicInfoSeries: true,
            importComicInfoCollection: true,
            importComicInfoReadList: true,
            importComicInfoSeriesAppendVolume: true,
            importEpubBook: true,
            importEpubSeries: true,
            importMylarSeries: true,
            importLocalArtwork: true,
            importSidecar: true,
            allowFileWrites: true,
            rrKind: 'normal',
            unavailable: false,
          }]),
        })
        return
      }
      await route.continue()
    })
    await page.reload()
    await expect(fileWriteBlock).toContainText('现在打开的书库：MM')
    await page.unroute('**/api/rr/v1/libraries')
    await page.unroute('**/api/v1/settings')

    // 四种状态 4：状态未知
    await page.route('**/api/v1/settings', async route => {
      if (route.request().method() === 'GET') {
        const res = await route.fetch()
        const json = await res.json()
        delete json.allowFileWrites
        await route.fulfill({ response: res, json })
        return
      }
      await route.continue()
    })
    await page.reload()
    await expect(fileWriteBlock).toContainText('服务器未提供文件写入总开关状态，写入操作已停用。')
    await page.unroute('**/api/v1/settings')

    expect(tracker.errors).toEqual([])
  })

  test('封面设置没读到时不能改，重试后恢复', async ({ page, request, server }) => {
    await seedUsers(request, server.url)
    await page.goto(`${server.url}/admin/tasks`)
    await signInUi(page, adminEmail)
    await expect(page).toHaveURL(`${server.url}/admin/tasks`)
    await page.route('**/api/v1/client-settings/global/list', route => route.fulfill({ status: 500, json: {} }))
    await page.locator('.admin-side').getByRole('link', { name: '全站外观', exact: true }).click()
    const covers = page.locator('.admin-block').filter({ hasText: '封面与书架' })
    const stretch = covers.getByRole('switch').first()
    await expect(covers.getByRole('alert')).toBeVisible()
    await expect(stretch).toBeDisabled()
    await expect(covers.getByRole('button', { name: '保存', exact: true })).toBeDisabled()
    await page.unroute('**/api/v1/client-settings/global/list')
    await covers.getByRole('button', { name: '重试', exact: true }).click()
    await expect(stretch).toBeEnabled()
    await expect(covers.getByRole('alert')).toHaveCount(0)
  })

  test('给 AI 的规则与报错复制：看全文、安全上下文、execCommand、手动复制与报错过滤', async ({
    page,
    request,
    server,
  }, info) => {
    test.setTimeout(90_000)
    await seedUsers(request, server.url)
    const tracker = trackErrors(page)

    await page.goto(`${server.url}/login`)
    await signInUi(page, adminEmail)
    await expect(page.getByRole('heading', { name: '今日刊', exact: true })).toBeVisible()
    await page.goto(`${server.url}/admin/appearance`)
    await expect(page.getByRole('heading', { name: '全站外观', exact: true })).toBeVisible()

    // A. 安全上下文复制成功（从全站外观页与导入弹窗）
    await page.addInitScript(() => {
      const state = { copied: [] as string[], mode: 'clipboard' as 'clipboard' | 'exec' | 'fail' }
      ;(window as unknown as Record<string, unknown>).__copyMock = state
      Object.defineProperty(navigator, 'clipboard', {
        configurable: true,
        value: {
          writeText: async (text: string) => {
            if (state.mode === 'clipboard') {
              state.copied.push(text)
              return
            }
            throw new Error('clipboard denied')
          },
        },
      })
      const origExec = document.execCommand.bind(document)
      document.execCommand = (cmd: string) => {
        if (cmd === 'copy') {
          if (state.mode === 'exec') {
            const active = document.activeElement as HTMLTextAreaElement | null
            state.copied.push(active?.value ?? '')
            return true
          }
          if (state.mode === 'fail') return false
        }
        return origExec(cmd)
      }
    })
    await page.reload()

    // 从全站外观页复制规则成功
    await page.getByRole('button', { name: '复制规则给 AI', exact: true }).click()
    await expect(page.locator('#rmsg')).toHaveText('已复制，去发给你的 AI。')
    let copied = await page.evaluate(() => (window as unknown as { __copyMock: { copied: string[] } }).__copyMock.copied.at(-1) ?? '')
    expect(copied).toContain('【能直接导入的例子】')
    expect(copied).toContain('我想要的风格：（在这里写，比如「深海蓝、安静」）')

    // 从全站外观页复制失败 -> 弹手动复制窗口（按钮为「关闭」）
    await page.evaluate(() => {
      ;(window as unknown as { __copyMock: { mode: string } }).__copyMock.mode = 'fail'
    })
    await page.getByRole('button', { name: '复制规则给 AI', exact: true }).click()
    const manualDlg = page.getByRole('dialog', { name: '给 AI 的规则' })
    await expect(manualDlg).toBeVisible()
    const manualTextarea = manualDlg.locator('textarea[readonly]')
    await expect(manualTextarea).toBeFocused()
    await expect(manualTextarea).toHaveValue(/【能直接导入的例子】/)
    expect(await manualTextarea.evaluate((el: HTMLTextAreaElement) => el.selectionStart === 0 && el.selectionEnd === el.value.length)).toBe(true)
    await manualDlg.locator('.acts').getByRole('button', { name: '关闭', exact: true }).click()
    await expect(manualDlg).toBeHidden()

    // 打开导入弹窗，测试「看全文」-> 「返回」保留输入
    await page.getByRole('button', { name: '导入主题包', exact: true }).click()
    const dlg = page.getByRole('dialog', { name: '导入主题包' })
    await expect(dlg).toBeVisible()
    const wantInput = dlg.getByLabel('想要的风格（可不填）')
    await wantInput.fill('  深海蓝、安静  ')
    await dlg.getByRole('button', { name: '看全文', exact: true }).click()
    const fullDlg = page.getByRole('dialog', { name: '给 AI 的规则' })
    await expect(fullDlg.locator('textarea[readonly]')).toBeFocused()
    await expect(fullDlg.locator('textarea[readonly]')).toHaveValue(/我想要的风格：深海蓝、安静/)
    await fullDlg.getByRole('button', { name: '返回', exact: true }).click()
    await expect(wantInput).toHaveValue('  深海蓝、安静  ')

    // 模拟非安全上下文（isSecureContext = false）走 execCommand 复制规则成功
    await page.evaluate(() => {
      Object.defineProperty(window, 'isSecureContext', { configurable: true, get: () => false })
      ;(window as unknown as { __copyMock: { mode: string } }).__copyMock.mode = 'exec'
    })
    await dlg.getByRole('button', { name: '复制规则给 AI', exact: true }).click()
    await expect(dlg.locator('.ai [role="status"]')).toHaveText('已复制，去发给你的 AI')
    copied = await page.evaluate(() => (window as unknown as { __copyMock: { copied: string[] } }).__copyMock.copied.at(-1) ?? '')
    expect(copied).toContain('我想要的风格：深海蓝、安静')

    // 上传不合规 JSON 触发多条报错 -> 出现「复制报错给 AI」并复制完整条目
    tracker.setAllowStatusErrors(true)
    const badTheme = makeTeaPaperThemeJson({
      version: '1.0',
      extraUnknown: 1,
    })
    await dlg.locator('input[type="file"]').setInputFiles({
      name: 'bad.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify(badTheme), 'utf8'),
    })
    await expect(dlg.getByRole('alert')).toContainText('没有导入')
    await expect(dlg.getByRole('button', { name: '复制报错给 AI', exact: true })).toBeVisible()
    await captureShot(page, info, 'import-error')

    await dlg.getByRole('button', { name: '复制报错给 AI', exact: true }).click()
    await expect(dlg.locator('[role="status"]').first()).toHaveText('已复制，发回刚才的对话')
    copied = await page.evaluate(() => (window as unknown as { __copyMock: { copied: string[] } }).__copyMock.copied.at(-1) ?? '')
    expect(copied).toContain('你给的主题包没有通过检查，请改正下面的问题，只输出改好的完整 JSON：')
    expect(copied).toContain('extraUnknown')
    expect(copied).toContain('version')

    // 两种复制都失败 -> 切到手动复制，点「返回」保留已填风格和报错列表
    await page.evaluate(() => {
      ;(window as unknown as { __copyMock: { mode: string } }).__copyMock.mode = 'fail'
    })
    await dlg.getByRole('button', { name: '复制报错给 AI', exact: true }).click()
    const errManualDlg = page.getByRole('dialog', { name: '给 AI 的报错' })
    const importManualTa = errManualDlg.locator('textarea[readonly]')
    await expect(importManualTa).toBeFocused()
    await expect(importManualTa).toHaveValue(/extraUnknown/)
    expect(await importManualTa.evaluate((el: HTMLTextAreaElement) => el.selectionStart === 0 && el.selectionEnd === el.value.length)).toBe(true)
    await captureShot(page, info, 'import-manual')
    await errManualDlg.getByRole('button', { name: '返回', exact: true }).click()
    await expect(wantInput).toHaveValue('  深海蓝、安静  ')
    await expect(dlg.getByRole('alert')).toContainText('extraUnknown')

    // 网络/安装/401 这类 AI 修不了的错，不出现「复制报错给 AI」
    await page.route('**/api/rr/v1/themes/check', route => route.abort('failed'))
    await dlg.locator('input[type="file"]').setInputFiles({
      name: 'tea-paper.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify(makeTeaPaperThemeJson()), 'utf8'),
    })
    await expect(dlg.getByRole('alert')).toBeVisible()
    await expect(dlg.getByRole('button', { name: '复制报错给 AI', exact: true })).toHaveCount(0)
    await page.unroute('**/api/rr/v1/themes/check')

    // 上传合规文件进确认页，再模拟安装失败 -> 不出现「复制报错给 AI」
    await dlg.locator('input[type="file"]').setInputFiles({
      name: 'tea-paper.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify(makeTeaPaperThemeJson()), 'utf8'),
    })
    await expect(dlg.getByRole('button', { name: '导入', exact: true })).toBeVisible()
    await page.route('**/api/rr/v1/themes', async route => {
      if (route.request().method() === 'POST') {
        await route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ message: '模拟装包失败' }) })
        return
      }
      await route.continue()
    })
    await dlg.getByRole('button', { name: '导入', exact: true }).click()
    await expect(dlg.getByRole('alert')).toContainText('没有导入')
    await expect(dlg.getByRole('button', { name: '复制报错给 AI', exact: true })).toHaveCount(0)
    await page.unroute('**/api/rr/v1/themes')
    tracker.setAllowStatusErrors(false)

    expect(tracker.errors).toEqual([])
  })
})
