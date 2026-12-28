import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { access, copyFile } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { captureG5, observeG5 } from './g5-capture'
import { repo, test } from './server'

const adminEmail = 'g5-admin@example.test'
const userAEmail = 'g5-user-a@example.test'
const userBEmail = 'g5-user-b@example.test'
const password = 'Fixture-only-password-42'

interface SeedBook {
  id: string
  seriesId: string
  libraryId: string
  name: string
  metadata: { title: string }
}

function authHeader(email: string) {
  return { Authorization: 'Basic ' + Buffer.from(`${email}:${password}`).toString('base64') }
}

async function apiCall<T>(
  request: APIRequestContext,
  baseUrl: string,
  email: string,
  path: string,
  method = 'GET',
  data?: unknown,
): Promise<T> {
  const response = await request.fetch(baseUrl + path, {
    headers: authHeader(email),
    method,
    data,
  })
  expect(response.ok(), `${method} ${path} -> ${response.status()}`).toBe(true)
  return (response.status() === 204 ? undefined : await response.json()) as T
}

async function claimAdmin(request: APIRequestContext, baseUrl: string) {
  const claimed = await request.post(baseUrl + '/api/v1/claim', {
    headers: { 'X-Komga-Email': adminEmail, 'X-Komga-Password': password },
  })
  expect(claimed.ok()).toBe(true)
}

async function signIn(page: Page, baseUrl: string, email: string) {
  await page.goto(baseUrl + '/login')
  await page.getByLabel('邮箱', { exact: true }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(baseUrl + '/')
}

async function exists(path: string) {
  try {
    await access(path)
    return true
  } catch {
    return false
  }
}

test('写入关闭与权限隔离、整部 ZIP、全站界面、服务器设置与版本信息', async ({ page, browser, request, server }, info) => {
  await claimAdmin(request, server.url)
  const root = join(dirname(server.shelf), 'g5-readonly-lib')
  execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root])
  const lib = await apiCall<{ id: string }>(request, server.url, adminEmail, '/api/v1/libraries', 'POST', {
    name: '只读合成书库',
    root,
  })
  await expect.poll(async () => {
    const res = await apiCall<{ content: SeedBook[] }>(request, server.url, adminEmail, `/api/v1/books?library_id=${lib.id}&size=10&media_status=READY`)
    return res.content.length
  }, { timeout: 20_000 }).toBe(4)

  const books = (await apiCall<{ content: SeedBook[] }>(
    request, server.url, adminEmail, `/api/v1/books?library_id=${lib.id}&size=10&media_status=READY`,
  )).content
  const targetBook = books.find(b => b.metadata.title === '灯塔来信')!

  await apiCall(request, server.url, adminEmail, '/api/v2/users', 'POST', {
    email: userAEmail,
    password,
    roles: ['PAGE_STREAMING', 'FILE_DOWNLOAD'],
    sharedLibraries: { all: true, libraryIds: [] },
  })

  const errors = await observeG5(page)
  await signIn(page, server.url, adminEmail)

  // 系列页写入关闭：删除按钮禁用且说明原因；整部下载返回合法 ZIP
  await page.goto(`${server.url}/series/${targetBook.seriesId}`)
  await expect(page.getByRole('heading', { name: '海风来信', exact: true })).toBeVisible()
  await page.getByRole('button', { name: '⋯ 管理' }).click()
  const deleteSeriesMenuBtn = page.getByRole('button', { name: /删除这部的文件/ })
  await expect(deleteSeriesMenuBtn).toBeDisabled()
  await expect(page.locator('.fr-menu')).toContainText('服务器文件写入总开关关着')
  const zipResponse = await page.request.get(`${server.url}/api/v1/series/${targetBook.seriesId}/file`)
  expect(zipResponse.ok()).toBe(true)
  expect(zipResponse.headers()['content-type']).toBe('application/zip')
  const zipBytes = await zipResponse.body()
  expect(zipBytes.readUInt32LE(0)).toBe(0x04034b50)

  // 单本页写入关闭：删除按钮禁用且说明原因
  await page.goto(`${server.url}/books/${targetBook.id}`)
  await expect(page.getByRole('heading', { name: '灯塔来信' })).toBeVisible()
  await page.getByRole('button', { name: '⋯ 管理' }).click()
  const deleteBookMenuBtn = page.getByRole('button', { name: /删除这本的文件/ })
  await expect(deleteBookMenuBtn).toBeDisabled()
  await expect(page.locator('.fr-menu', { has: deleteBookMenuBtn })).toContainText('服务器文件写入总开关关着')

  // 管理 → 服务器设置：OAuth 未配置不可开、端口来自环境变量只读、上下文路径待重启提示
  await page.goto(`${server.url}/admin/settings`)
  await expect(page.getByRole('heading', { name: '服务器设置' })).toBeVisible()
  const hideLogin = page.getByRole('switch', { name: '登录页只显示第三方登录' })
  const autoLogin = page.getByRole('switch', { name: '自动跳转第三方登录' })
  await expect(hideLogin).toBeDisabled()
  await expect(autoLogin).toBeDisabled()

  const portInput = page.getByLabel(/^端口/)
  await expect(portInput).toBeDisabled()
  await expect(page.locator('.admin-pane')).toContainText('来自配置')

  const contextInput = page.getByLabel(/^上下文路径/)
  await contextInput.fill('/komga')
  await page.getByRole('button', { name: '保存', exact: true }).click()
  await expect(page.getByRole('status').getByText('已保存')).toBeVisible()
  const restartBanner = page.getByTestId('admin-restart-banner')
  await expect(restartBanner).toBeVisible()
  await expect(restartBanner).toContainText('有设置等待重启')
  await page.reload()
  await expect(restartBanner).toBeVisible()
  await captureG5(page, info, 'admin-settings')

  // 管理 → 版本信息（做法 A）
  await page.getByRole('link', { name: '版本信息', exact: true }).click()
  await expect(page).toHaveURL(`${server.url}/admin/updates`)
  await expect(page.getByRole('heading', { name: '版本信息', exact: true })).toBeVisible()
  const { version } = await (await page.request.get(`${server.url}/api/health`)).json() as { version: string }
  await expect(page.locator('.admin-pane')).toContainText(version)
  await expect(page.locator('.admin-pane')).toContainText(/[0-9a-f]{7,}/)
  await expect(page.locator('.admin-pane')).toContainText('没有配置发布源')
  await captureG5(page, info, 'admin-version')

  // 普通用户进不了管理页且无管理菜单
  const userCtx = await browser.newContext({ ...info.project.use })
  try {
    const userPage = await userCtx.newPage()
    const userErrors = await observeG5(userPage)
    await signIn(userPage, server.url, userAEmail)
    await expect(userPage.getByRole('link', { name: '管理', exact: true })).toHaveCount(0)
    await userPage.goto(`${server.url}/admin/updates`)
    await expect(userPage).toHaveURL(`${server.url}/`)
    await userPage.goto(`${server.url}/series/${targetBook.seriesId}`)
    await expect(userPage.getByRole('button', { name: '⋯ 管理' })).toHaveCount(0)
    expect(userErrors).toEqual([])
  } finally {
    await userCtx.close()
  }

  expect(errors).toEqual([])
})

test.describe('文件写入开启', () => {
  test.use({ fileWrites: true })

  test('系列删除确认与单本删除：真实文件消失、回书库页并记录馆藏历史', async ({ page, request, server }, info) => {
    await claimAdmin(request, server.url)
    const root = join(dirname(server.shelf), 'g5-writable-lib')
    execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root])
    await copyFile(join(root, '私人稿本', '01.cbz'), join(root, '私人稿本', '02.cbz'))
    const lib = await apiCall<{ id: string }>(request, server.url, adminEmail, '/api/v1/libraries', 'POST', {
      name: '可写删档书库',
      root,
    })
    await apiCall(request, server.url, adminEmail, `/api/rr/v1/libraries/${lib.id}/file-writes`, 'PATCH', {
      allowFileWrites: true,
    })

    await expect.poll(async () => {
      const res = await apiCall<{ content: SeedBook[] }>(request, server.url, adminEmail, `/api/v1/books?library_id=${lib.id}&size=10&media_status=READY`)
      return res.content.length
    }, { timeout: 20_000 }).toBe(5)
    const books = (await apiCall<{ content: SeedBook[] }>(
      request, server.url, adminEmail, `/api/v1/books?library_id=${lib.id}&size=10&media_status=READY`,
    )).content
    const seriesBook = books.find(b => b.metadata.title === '灯塔来信')!
    const singleBook = books.find(b => b.metadata.title === '受限测试原名' && b.name === '01')!
    await apiCall(request, server.url, adminEmail, `/api/v1/books/${seriesBook.id}/read-progress`, 'PATCH', { page: 2 })

    const errors = await observeG5(page)
    await signIn(page, server.url, adminEmail)
    await page.waitForResponse(
      res => res.url().endsWith('/api/v2/users/me') && res.request().method() === 'GET',
      { timeout: 5_000 },
    ).catch(() => {})

    // 系列删除对话框
    await page.goto(`${server.url}/series/${seriesBook.seriesId}`)
    await expect(page.getByRole('heading', { name: '海风来信', exact: true })).toBeVisible()
    await page.getByRole('button', { name: '⋯ 管理' }).click()
    await page.getByRole('button', { name: /删除这部的文件/ }).click()

    const dialog = page.getByRole('alertdialog')
    await expect(dialog).toBeVisible()
    await expect(dialog).toContainText('海风来信')
    await expect(dialog).toContainText('01.cbz')
    await expect(dialog).toContainText('3')
    await expect(dialog).toContainText('人读过')
    const confirmSeriesBtn = dialog.getByRole('button', { name: /删除 3 个文件/ })
    await expect(confirmSeriesBtn).toBeDisabled()

    const confirmInput = dialog.getByLabel(/输入系列名确认/)
    await confirmInput.fill('海风来')
    await expect(confirmSeriesBtn).toBeDisabled()
    await confirmInput.fill('海风来信')
    await expect(confirmSeriesBtn).toBeEnabled()
    await captureG5(page, info, 'delete-dialog')

    await confirmSeriesBtn.click()
    await expect(page).toHaveURL(`${server.url}/libraries/${lib.id}`)
    await expect(page.getByTestId('g5-flash')).toContainText('已删除 3 个文件')
    expect(await exists(join(root, '海风来信', '01.cbz'))).toBe(false)

    // 单本删除对话框（不要求输入名字）
    await page.goto(`${server.url}/books/${singleBook.id}`)
    await page.getByRole('button', { name: '⋯ 管理' }).click()
    await page.getByRole('button', { name: /删除这本的文件/ }).click()
    const bookDialog = page.getByRole('alertdialog')
    await expect(bookDialog).toBeVisible()
    await expect(bookDialog).toContainText('01.cbz')
    const confirmBookBtn = bookDialog.getByRole('button', { name: /删除文件/ })
    await expect(confirmBookBtn).toBeEnabled()
    await confirmBookBtn.click()
    await expect(page).toHaveURL(`${server.url}/libraries/${lib.id}`)
    await expect(page.getByTestId('g5-flash')).toContainText('已删除')
    expect(await exists(join(root, '私人稿本', '01.cbz'))).toBe(false)

    // 馆藏历史有记录
    await page.goto(`${server.url}/admin/history`)
    await expect(page.locator('.admin-pane')).toContainText(/删除.*01\.cbz/)
    await expect(page.locator('.admin-pane')).toContainText(/删除.*海风来信/)
    expect(errors).toEqual([])
  })
})

test('个人显示与书库：封面拉伸、未读模糊、全站继承、排序固定与今日刊空页', async ({ page, browser, request, server }, info) => {
  await claimAdmin(request, server.url)
  const root1 = join(dirname(server.shelf), 'g5-lib-one')
  const root2 = join(dirname(server.shelf), 'g5-lib-two')
  execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root1])
  execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root2])
  const lib1 = await apiCall<{ id: string }>(request, server.url, adminEmail, '/api/v1/libraries', 'POST', { name: '第一书库', root: root1 })
  const lib2 = await apiCall<{ id: string }>(request, server.url, adminEmail, '/api/v1/libraries', 'POST', { name: '第二书库', root: root2 })

  await expect.poll(async () => {
    const res = await apiCall<{ content: SeedBook[] }>(request, server.url, adminEmail, `/api/v1/books?library_id=${lib1.id}&size=10&media_status=READY`)
    return res.content.length
  }, { timeout: 20_000 }).toBe(4)
  await expect.poll(async () => {
    const res = await apiCall<{ content: SeedBook[] }>(request, server.url, adminEmail, `/api/v1/books?library_id=${lib2.id}&size=10&media_status=READY`)
    return res.content.length
  }, { timeout: 20_000 }).toBe(4)

  const lib1Books = (await apiCall<{ content: SeedBook[] }>(
    request, server.url, adminEmail, `/api/v1/books?library_id=${lib1.id}&size=10&media_status=READY`,
  )).content
  const readVol = lib1Books.find(b => b.metadata.title === '灯塔来信')!
  const unreadVol = lib1Books.find(b => b.metadata.title === '潮汐手札')!

  for (const email of [userAEmail, userBEmail]) {
    await apiCall(request, server.url, adminEmail, '/api/v2/users', 'POST', {
      email,
      password,
      roles: ['PAGE_STREAMING', 'FILE_DOWNLOAD'],
      sharedLibraries: { all: true, libraryIds: [] },
    })
  }
  await apiCall(request, server.url, userAEmail, `/api/v1/books/${readVol.id}/read-progress`, 'PATCH', { completed: true })
  await apiCall(request, server.url, userBEmail, `/api/v1/books/${readVol.id}/read-progress`, 'PATCH', { completed: true })

  const errors = await observeG5(page)
  await signIn(page, server.url, userAEmail)
  await page.goto(`${server.url}/me/display`)
  await expect(page.getByRole('heading', { name: '显示与书库' })).toBeVisible()

  // 切换封面拉伸和未读模糊并刷新保持
  const stretchSw = page.getByRole('switch', { name: '封面拉伸填满' })
  const blurSw = page.getByRole('switch', { name: '没读过的封面模糊' })
  await stretchSw.click()
  await blurSw.click()

  // 排序：把第二书库上移到第一书库前，并设置第二书库先看单本，取消固定第一书库
  const lib2Row = page.locator('.lib-row', { hasText: '第二书库' })
  await lib2Row.getByRole('button', { name: '上移' }).click()
  await lib2Row.getByRole('combobox', { name: /先看/ }).selectOption('books')
  const lib1Row = page.locator('.lib-row', { hasText: '第一书库' })
  await lib1Row.getByRole('button', { name: /已固定|固定/ }).click()
  await captureG5(page, info, 'me-display')

  await page.getByRole('button', { name: '保存', exact: true }).click()
  await expect(page.getByRole('status')).toContainText('已保存')
  await page.reload()
  await expect(stretchSw).toHaveAttribute('aria-checked', 'true')
  await expect(blurSw).toHaveAttribute('aria-checked', 'true')
  await expect(page.locator('.lib-row b').first()).toHaveText('第二书库')

  // 系列页检查拉伸与未读单本模糊（已读单本与系列封面不模糊）
  await page.goto(`${server.url}/series/${readVol.seriesId}`)
  const seriesCoverImg = page.locator('.series-cover img').first()
  const unreadImg = page.locator(`a[href="/books/${unreadVol.id}"] img`).first()
  const readImg = page.locator(`a[href="/books/${readVol.id}"] img`).first()
  await expect(seriesCoverImg).toBeVisible()
  expect(await seriesCoverImg.evaluate(el => getComputedStyle(el).objectFit)).toBe('fill')
  expect(await seriesCoverImg.evaluate(el => getComputedStyle(el).filter)).toBe('none')
  expect(await unreadImg.evaluate(el => getComputedStyle(el).filter)).toContain('blur(')
  expect(await readImg.evaluate(el => getComputedStyle(el).filter)).toBe('none')

  // 顶栏书库菜单与「先看单本」跳转（桌面宽度显示顶栏菜单）
  if ((info.project.use.viewport?.width ?? 1440) > 720) {
    await page.getByRole('button', { name: '书库菜单' }).click()
    const menu = page.getByTestId('library-menu')
    await expect(menu.getByRole('link', { name: '第二书库', exact: true })).toBeVisible()
    await expect(menu.getByRole('link', { name: '第一书库', exact: true })).toHaveCount(0)
    await menu.getByRole('link', { name: '第二书库', exact: true }).click()
    await expect(page).toHaveURL(`${server.url}/libraries/${lib2.id}/books`)
  } else {
    await page.goto(`${server.url}/`)
    await page.locator('.lib-card', { hasText: '第二书库' }).click()
    await expect(page).toHaveURL(`${server.url}/libraries/${lib2.id}/books`)
  }

  // 全部取消固定后，今日刊显示空页和「去固定」
  await page.goto(`${server.url}/me/display`)
  await page.locator('.lib-row', { hasText: '第二书库' }).getByRole('button', { name: '已固定' }).click()
  await page.getByRole('button', { name: '保存', exact: true }).click()
  await expect(page.getByRole('status')).toContainText('已保存')
  await page.goto(`${server.url}/`)
  await expect(page.getByText('还没固定书库')).toBeVisible()
  await expect(page.getByRole('link', { name: '去固定' })).toHaveAttribute('href', '/me/display')

  // 管理员修改全站默认后，没设个人值的 userB 跟着变
  const adminCtx = await browser.newContext({ ...info.project.use })
  const userBCtx = await browser.newContext({ ...info.project.use })
  try {
    const adminPage = await adminCtx.newPage()
    const adminErrors = await observeG5(adminPage)
    await signIn(adminPage, server.url, adminEmail)
    await adminPage.goto(`${server.url}/admin/appearance`)
    await adminPage.getByRole('switch', { name: '封面拉伸填满（默认）' }).click()
    await adminPage.getByRole('switch', { name: '没读过的封面模糊（默认）' }).click()
    await adminPage.locator('.admin-block').filter({ hasText: '封面与书架' }).getByRole('button', { name: '保存', exact: true }).click()
    await expect(adminPage.locator('.admin-block').filter({ hasText: '封面与书架' }).getByRole('status').getByText('已保存')).toBeVisible()
    expect(adminErrors).toEqual([])

    const bPage = await userBCtx.newPage()
    const bErrors = await observeG5(bPage)
    await signIn(bPage, server.url, userBEmail)
    await bPage.goto(`${server.url}/series/${readVol.seriesId}`)
    const bUnreadImg = bPage.locator(`a[href="/books/${unreadVol.id}"] img`).first()
    const bReadImg = bPage.locator(`a[href="/books/${readVol.id}"] img`).first()
    await expect(bUnreadImg).toBeVisible()
    expect(await bUnreadImg.evaluate(el => getComputedStyle(el).objectFit)).toBe('fill')
    expect(await bUnreadImg.evaluate(el => getComputedStyle(el).filter)).toContain('blur(')
    expect(await bReadImg.evaluate(el => getComputedStyle(el).filter)).toBe('none')
    expect(bErrors).toEqual([])
  } finally {
    await adminCtx.close()
    await userBCtx.close()
  }

  expect(errors).toEqual([])
})
