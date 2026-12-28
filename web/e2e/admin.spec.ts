import { expect, type Page, type TestInfo } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { chmod, copyFile, mkdir, readFile, rm, writeFile } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { repo, test } from './server'

// These tests wait for the job queue to drain after a scan. Cover-art analysis
// runs at a 30% duty cycle by default and takes over a minute in a debug build,
// so leave it off here; home-art.spec.ts covers it.
test.use({ serverEnv: { KOMGA_RS_ART_ENABLED: 'false' } })

const adminEmail = 'duty@example.test'
const readerEmail = 'restricted@example.test'
const password = 'Synthetic-admin-42'
const credentials = (email: string) => ({
  Authorization: 'Basic ' + Buffer.from(email + ':' + password).toString('base64'),
})

function makeArchives(entries: Record<string, string[]>) {
  execFileSync('python3', ['-c', `
from json import loads
from runpy import run_path
from sys import argv
from zipfile import ZipFile
images = run_path(argv[1])
for path, pages in loads(argv[2]).items():
    with ZipFile(path, "w") as book:
        for i, image in enumerate(pages, start=1):
            book.writestr(f"{i:02}.{image.lower()}", images[image])
`, join(repo, 'tests/fixtures/generate.py'), JSON.stringify(entries)])
}

async function signIn(page: Page, email: string, secret = password) {
  await page.getByLabel('邮箱', { exact: true }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(secret)
  await page.getByRole('button', { name: '登录', exact: true }).click()
}

async function shot(page: Page, info: TestInfo, name: string) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  if (process.env.M6_6_CAPTURE !== '1') return
  const dir = join(repo, 'docs/progress/shots/m6-6')
  await mkdir(dir, { recursive: true })
  await page.evaluate(() => document.fonts.ready.then(() => undefined))
  await page.screenshot({
    path: join(dir, info.project.name + '-' + name + '.jpg'),
    type: 'jpeg', quality: 80, animations: 'disabled',
  })
}

test.beforeEach(async ({ page, request, server }) => {
  page.setDefaultTimeout(15_000)
  expect((await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': adminEmail, 'X-Komga-Password': password },
  })).ok()).toBe(true)
})

test('普通账号访问管理路由被挡，管理入口仅管理员可见', async ({ page, request, server }) => {
  expect((await request.post(server.url + '/api/v2/users', {
    headers: credentials(adminEmail), data: { email: readerEmail, password },
  })).ok()).toBe(true)
  await page.goto(server.url + '/admin/settings')
  await signIn(page, readerEmail)
  await expect(page).toHaveURL(server.url + '/')
  await page.goto(server.url + '/admin/libraries')
  await expect(page).toHaveURL(server.url + '/')
  await page.goto(server.url + '/me')
  await expect(page.getByRole('link', { name: '管理', exact: true })).toHaveCount(0)
})

test('书库编辑器保存 NAS 挂载标记设置', async ({ page, server }) => {
  await writeFile(join(server.shelf, '.komos-library'), '')
  await page.goto(server.url + '/admin/libraries')
  await signIn(page, adminEmail)
  await page.getByRole('button', { name: '新建书库' }).click()
  await page.getByLabel('名称', { exact: true }).fill('NAS 测试书库')
  await page.getByLabel('目录', { exact: true }).fill(server.shelf)
  await page.getByRole('button', { name: '扫描', exact: true }).click()
  const marker = page.getByRole('checkbox', { name: '检查 NAS 挂载标记' })
  await expect(marker).not.toBeChecked()
  await expect(page.getByRole('checkbox', { name: '扫描后自动清空回收站' })).not.toBeChecked()
  await marker.check()
  await page.getByRole('button', { name: '保存并扫描' }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)

  await page.reload()
  await page.getByRole('button', { name: 'NAS 测试书库', exact: true }).click()
  await page.getByRole('button', { name: '扫描', exact: true }).click()
  await expect(marker).toBeChecked()
})

test('旧库自动清理可见，取消风险确认不发起写入，关闭后保存', async ({ page, request, server }) => {
  const headers = credentials(adminEmail)
  const added = await request.post(server.url + '/api/v1/libraries', {
    headers, data: { name: '导入的书库', root: server.shelf, emptyTrashAfterScan: true },
  })
  expect(added.ok()).toBe(true)
  const { id } = await added.json()
  await page.goto(server.url + '/admin/libraries')
  await signIn(page, adminEmail)
  await expect(page.getByText(/已开启自动清理，未检查挂载标记/)).toBeVisible()
  await page.getByRole('button', { name: '导入的书库', exact: true }).click()
  const writes: string[] = []
  page.on('request', req => {
    if (req.method() !== 'GET' && req.url().includes('/libraries/' + id)) writes.push(req.url())
  })
  const save = page.getByRole('button', { name: '保存并扫描' })
  const warning = page.waitForEvent('dialog')
  page.once('dialog', dialog => dialog.dismiss())
  await save.click()
  expect((await warning).message()).toContain('可能永久丢失')
  const autoTrash = page.getByRole('checkbox', { name: '扫描后自动清空回收站' })
  await expect(autoTrash).toBeChecked()
  expect(writes).toEqual([])
  await autoTrash.uncheck()
  await save.click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  const saved = await request.get(server.url + '/api/rr/v1/libraries/' + id, { headers })
  expect(await saved.json()).toMatchObject({ emptyTrashAfterScan: false, scanRequireMarker: false })
})

test('设置已保存但扫描失败时，重试可撤销刚开启的自动清理', async ({ page, request, server }) => {
  const headers = credentials(adminEmail)
  await writeFile(join(server.shelf, '.komos-library'), '')
  const added = await request.post(server.url + '/api/rr/v1/libraries', {
    headers, data: { name: '重试测试库', root: server.shelf, scanRequireMarker: true },
  })
  expect(added.ok()).toBe(true)
  const { id } = await added.json()
  const settingsUrl = server.url + '/api/rr/v1/libraries/' + id
  await page.goto(server.url + '/admin/libraries')
  await signIn(page, adminEmail)
  await page.getByRole('button', { name: '重试测试库', exact: true }).click()
  await page.getByRole('button', { name: '扫描', exact: true }).click()
  const autoTrash = page.getByRole('checkbox', { name: '扫描后自动清空回收站' })
  const save = page.getByRole('button', { name: '保存并扫描' })
  await autoTrash.check()
  await page.route('**/api/v1/libraries/' + id + '/scan', route => route.fulfill({ status: 503 }), { times: 1 })
  page.once('dialog', dialog => dialog.accept())
  await save.click()
  await expect(page.getByRole('dialog').getByRole('alert')).toBeVisible()
  expect(await (await request.get(settingsUrl, { headers })).json()).toMatchObject({ emptyTrashAfterScan: true })
  await autoTrash.uncheck()
  await save.click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  expect(await (await request.get(settingsUrl, { headers })).json()).toMatchObject({
    emptyTrashAfterScan: false, scanRequireMarker: true,
  })
})

test('值班台、书库、用户限制、重复页、导入、任务及设置', async ({ page, request, server }, info) => {
  const supplemental = join(server.shelf, 'Series_AdminDuplicates')
  await mkdir(supplemental)
  makeArchives({
    [join(supplemental, 'First.cbz')]: ['WEBP', 'JPG'],
    [join(supplemental, 'Second.cbz')]: ['JPG', 'WEBP'],
  })
  const admin = credentials(adminEmail)
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  page.on('console', message => {
    if (message.type() === 'error' && !(message.text().startsWith('Failed to load resource')
      && message.text().includes('401')
      && new URL(message.location().url || page.url()).pathname === '/api/v2/users/me')) errors.push(message.text())
  })
  await page.goto(server.url + '/admin')
  await signIn(page, adminEmail, 'wrong-password')
  await expect(page.getByRole('alert')).toBeVisible()
  await signIn(page, adminEmail)
  await expect(page.getByRole('heading', { name: '值班台' })).toBeVisible()
  if (info.project.use.viewport!.width >= 700) {
    await page.locator('.acct > button').click()
    await page.locator('#acct-menu').getByRole('link', { name: '管理', exact: true }).click()
    await expect(page).toHaveURL(server.url + '/admin')
    await expect(page.locator('#acct-menu')).toHaveCount(0)
  } else {
    await page.getByRole('link', { name: '我的', exact: true }).click()
    await page.getByRole('link', { name: '管理', exact: true }).click()
    await expect(page).toHaveURL(server.url + '/admin')
  }

  await page.getByRole('navigation', { name: '管理页面' }).getByRole('link', { name: '书库', exact: true }).click()
  await page.getByRole('button', { name: '新建书库' }).click()
  await page.getByLabel('名称', { exact: true }).fill('合成测试书库')
  await page.getByLabel('目录', { exact: true }).fill(server.shelf)
  await page.getByRole('button', { name: '扫描', exact: true }).click()
  await page.getByLabel('算页哈希').check()
  await page.getByRole('button', { name: '保存并扫描' }).click()
  await expect(page.getByRole('status').getByText('已为「合成测试书库」提交任务。')).toBeVisible()
  const library = page.getByRole('button', { name: '合成测试书库', exact: true })
  await expect(library).toBeVisible()
  await page.getByRole('link', { name: '值班台', exact: true }).click()
  await expect(page.getByTestId('queue-count')).toHaveText('0', { timeout: 22_000 })
  await page.getByRole('link', { name: '任务', exact: true }).click()
  await expect(page.getByText('当前没有后台任务')).toBeVisible({ timeout: 3_000 })
  await page.getByRole('link', { name: '值班台', exact: true }).click()
  const get = async (path: string) => {
    const response = await request.get(server.url + path, { headers: admin })
    expect(response.ok()).toBe(true)
    return response.json()
  }
  const failed = await get('/api/v1/books?media_status=ERROR&media_status=UNSUPPORTED&deleted=false&size=1')
  const duplicates = await get('/api/v1/page-hashes/unknown?size=1')
  expect(failed.totalElements).toBeGreaterThan(0)
  expect(duplicates.totalElements).toBeGreaterThanOrEqual(2)
  await expect(page.getByTestId('failed-count')).toHaveText(String(failed.totalElements))
  await expect(page.getByTestId('duplicates-count')).toHaveText(String(duplicates.totalElements))
  await expect(page.getByTestId('login-count')).toHaveText('1')
  await shot(page, info, 'duty')

  await page.getByRole('navigation', { name: '管理页面' }).getByRole('link', { name: '书库', exact: true }).click()
  await expect(library).toBeVisible()
  await shot(page, info, 'libraries')
  await library.click()
  await page.getByRole('button', { name: '改文件', exact: true }).click()
  await expect(page.getByRole('checkbox', { name: '这个书库允许改文件' })).toBeDisabled()
  await expect(page.getByText('服务器未开启文件写入', { exact: true })).toBeVisible()
  await shot(page, info, 'library-files')
  await page.getByRole('button', { name: '扫描', exact: true }).click()
  await page.getByLabel('启动时扫描一次').check()
  await page.getByRole('button', { name: '保存并扫描' }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.reload()
  await library.click()
  await page.getByRole('button', { name: '扫描', exact: true }).click()
  await expect(page.getByLabel('启动时扫描一次')).toBeChecked()
  await page.getByRole('button', { name: '取消', exact: true }).click()

  const catalog = await get('/api/v1/series?deleted=false&size=2')
  const [restricted, hiddenByAdmin] = catalog.content
  expect((await request.patch(server.url + '/api/rr/v1/series/' + hiddenByAdmin.id + '/state', {
    headers: admin, data: { hidden: true },
  })).ok()).toBe(true)
  expect((await request.patch(server.url + '/api/v1/series/' + restricted.id + '/metadata', {
    headers: admin, data: { sharingLabels: ['admin-test-only'] },
  })).ok()).toBe(true)
  await page.getByRole('link', { name: '用户与权限' }).click()
  await page.getByRole('button', { name: '新建用户' }).click()
  await page.getByLabel('邮箱', { exact: true }).fill(readerEmail)
  await page.getByLabel('初始密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '内容限制', exact: true }).click()
  await page.getByLabel('排除这些标签').fill('admin-test-only')
  await expect(page.getByText('此账号将能看到 ' + (catalog.totalElements - 1) + ' 个系列')).toBeVisible()
  await shot(page, info, 'user-restrictions')
  await page.getByRole('button', { name: '保存', exact: true }).click()
  const userRow = page.getByRole('button', { name: readerEmail, exact: true })
  await expect(userRow).toBeVisible()
  const account = (await get('/api/v2/users')).find((user: { email: string }) => user.email === readerEmail)
  const reader = await page.context().browser()!.newPage()
  try {
    await reader.goto(server.url + '/login')
    await signIn(reader, readerEmail)
    await expect(reader).toHaveURL(server.url + '/')
    expect((await reader.request.get(server.url + '/api/v1/series/' + restricted.id)).status()).toBe(403)
    const visible = await reader.request.get(server.url + '/api/v1/series?deleted=false&size=1')
    expect((await visible.json()).totalElements).toBe(catalog.totalElements - 1)
    await userRow.click()
    await page.getByRole('button', { name: '账号', exact: true }).click()
    await page.getByRole('button', { name: '停用账号', exact: true }).click()
    await page.getByRole('button', { name: '确认停用' }).click()
    await expect.poll(async () => (await request.get(server.url + '/api/v2/users/me', {
      headers: credentials(readerEmail),
    })).status()).toBe(401)
    expect(account.id).toBeTruthy()
    await expect(page.getByRole('dialog').getByRole('status').getByText('已停用')).toBeVisible()
    await page.getByRole('button', { name: '取消', exact: true }).click()
  } finally {
    await reader.close()
  }

  await page.getByRole('link', { name: '重复页', exact: true }).click()
  const group = page.locator('.admin-dupe').first()
  await expect(group.getByRole('button', { name: '忽略', exact: true })).toBeEnabled()
  await shot(page, info, 'duplicates')
  const hash = await group.getAttribute('data-hash')
  await group.getByRole('button', { name: '忽略', exact: true }).click()
  await expect(page.locator('.admin-dupe[data-hash="' + hash + '"]')).toHaveCount(0)
  const advertised = page.locator('.admin-dupe').first()
  const adHash = await advertised.getAttribute('data-hash')
  page.once('dialog', dialog => dialog.accept())
  await advertised.getByRole('button', { name: '标为广告', exact: true }).click()
  await expect(page.locator('.admin-dupe[data-hash="' + adHash + '"]')).toHaveCount(0)
  const marked = await get('/api/v1/page-hashes?action=DELETE_AUTO&size=100')
  expect(marked.content.some((group: { hash: string }) => group.hash === adHash)).toBe(true)

  await page.getByRole('link', { name: '导入', exact: true }).click()
  await expect(page.getByRole('heading', { name: '导入', exact: true })).toBeVisible()
  const incoming = join(dirname(server.shelf), 'incoming')
  await mkdir(incoming)
  await copyFile(join(server.shelf, 'Series_Complete', 'Complete.cbz'), join(incoming, '新刊.cbz'))
  await page.getByLabel('来源目录').fill(incoming)
  await page.getByRole('button', { name: '浏览', exact: true }).click()
  await page.getByRole('button', { name: /新刊/ }).click()
  await expect(page.getByRole('heading', { name: '新刊' })).toBeVisible()
  await expect(page.getByRole('img', { name: '第 1 页' })).toBeVisible()
  await expect(page.getByRole('button', { name: '导入 1 本' })).toBeDisabled()
  if (process.env.M6_6_CAPTURE === '1' && info.project.use.hasTouch) {
    await page.getByRole('heading', { name: '导入预览' }).evaluate(node => node.scrollIntoView({ block: 'start' }))
  }
  await shot(page, info, 'import')
  await page.getByRole('link', { name: '任务', exact: true }).click()
  await expect(page.getByRole('heading', { name: '任务', exact: true })).toBeVisible()
  await shot(page, info, 'tasks')
  await page.getByRole('link', { name: '服务器设置', exact: true }).click()
  const days = page.getByLabel('「记住我」有效期')
  await days.fill('30')
  await page.getByRole('button', { name: '保存', exact: true }).click()
  await expect(page.getByRole('status').getByText('已保存', { exact: true })).toBeVisible()
  await page.reload()
  await expect(days).toHaveValue('30')
  await shot(page, info, 'settings')
  expect(errors).toEqual([])
})

test.describe('文件写入开启的测试服务器', () => {
  test.use({ fileWrites: true })

  test('合成 CBZ 删页和复制导入写入真实文件', async ({ page, request, server }) => {
    const root = join(dirname(server.shelf), 'writable')
    const source = join(dirname(server.shelf), 'incoming')
    const destination = join(root, 'Target')
    await mkdir(destination, { recursive: true })
    await mkdir(source)
    makeArchives({
      [join(destination, 'A.cbz')]: ['PNG', 'WEBP'],
      [join(destination, 'B.cbz')]: ['PNG', 'JPG'],
      [join(source, 'Import.cbz')]: ['PNG', 'WEBP'],
    })

    const headers = credentials(adminEmail)
    const added = await request.post(server.url + '/api/v1/libraries', {
      headers, data: { name: '可写合成书库', root, hashPages: true },
    })
    expect(added.ok()).toBe(true)
    const { id } = await added.json()
    const realSettings = await request.get(server.url + '/api/v1/settings', { headers })
    expect(realSettings.ok()).toBe(true)
    expect((await realSettings.json()).allowFileWrites).toBe(true)

    await page.goto(server.url + '/admin/libraries')
    await signIn(page, adminEmail)
    const library = page.getByRole('button', { name: '可写合成书库', exact: true })
    await library.click()
    await page.getByRole('button', { name: '改文件', exact: true }).click()
    await expect(page.getByText('服务器已开启文件写入', { exact: true })).toBeVisible()
    const toggle = page.getByRole('checkbox', { name: '这个书库允许改文件' })
    await expect(toggle).toBeEnabled()
    await toggle.check()
    await page.getByRole('button', { name: '保存并扫描' }).click()
    await expect(page.getByRole('dialog')).toHaveCount(0)
    expect((await (await request.get(server.url + '/api/rr/v1/libraries/' + id, { headers })).json()).allowFileWrites).toBe(true)

    await page.reload()
    await library.click()
    await page.getByRole('button', { name: '改文件', exact: true }).click()
    await expect(toggle).toBeChecked()
    await expect(toggle).toBeEnabled()
    await page.getByRole('button', { name: '关闭' }).click()

    await page.getByRole('link', { name: '重复页', exact: true }).click()
    const group = page.locator('.admin-dupe').first()
    await expect(group.getByText('出现 2 次')).toBeVisible()
    await group.getByRole('button', { name: '删除这些页' }).click()
    await group.getByRole('button', { name: '确认删除选中页' }).click()
    await expect(page.getByText('已核实删除 2 页。')).toBeVisible()
    expect(execFileSync('unzip', ['-Z1', join(destination, 'A.cbz')], { encoding: 'utf8' }).trim()).toBe('02.webp')
    expect(execFileSync('unzip', ['-Z1', join(destination, 'B.cbz')], { encoding: 'utf8' }).trim()).toBe('02.jpg')

    await page.getByRole('link', { name: '导入', exact: true }).click()
    await page.getByLabel('来源目录').fill(source)
    await page.getByRole('button', { name: '浏览', exact: true }).click()
    await page.getByRole('button', { name: /Import/ }).click()
    await expect(page.getByRole('heading', { name: 'Import', exact: true })).toBeVisible()
    const series = page.getByRole('combobox', { name: '放进系列', exact: true })
    await expect(series.locator('option')).toHaveCount(3)
    await series.selectOption({ index: 1 })
    await page.getByRole('button', { name: '导入 1 本' }).click()
    await expect(page.getByText('已导入 1 本书。')).toBeVisible()
    expect(await readFile(join(destination, 'Import.cbz'))).toEqual(await readFile(join(source, 'Import.cbz')))

    await page.getByRole('button', { name: /Import/ }).click()
    await expect(page.getByRole('heading', { name: 'Import', exact: true })).toBeVisible()
    await series.selectOption({ label: '新建系列…' })
    await page.getByLabel('新系列名').fill('Target')
    await page.getByLabel('放进书库').selectOption({ label: '可写合成书库' })
    await page.getByRole('button', { name: '导入 1 本' }).click()
    await expect(page.getByText('书库里已有同名文件夹或系列')).toBeVisible()
    await page.getByLabel('新系列名').fill('新作')
    await page.getByRole('button', { name: '导入 1 本' }).click()
    await expect(page.getByText('已导入 1 本书。')).toBeVisible()
    expect(await readFile(join(root, '新作', 'Import.cbz'))).toEqual(await readFile(join(source, 'Import.cbz')))

    await page.getByRole('link', { name: '馆藏历史', exact: true }).click()
    await expect(page.locator('.history-type').filter({ hasText: /^删重复页$/ })).toHaveCount(2)
    await expect(page.locator('.history-row').filter({ hasText: 'Import.cbz' }).first()).toBeVisible()
  })
})

test('旧服务器缺少写入总开关时显示状态未知', async ({ page, server }) => {
  await page.route(server.url + '/api/v1/settings', async route => {
    // A request issued before sign-in can be cut off by the navigation; retry once, then drop it.
    const response = await route.fetch().catch(() => route.fetch()).catch(() => undefined)
    if (!response) return route.abort().catch(() => {})
    const settings = await response.json()
    delete settings.allowFileWrites
    await route.fulfill({ response, json: settings })
  })
  await page.goto(server.url + '/admin/settings')
  await signIn(page, adminEmail)
  await expect(page.getByText('服务器未提供文件写入总开关状态，写入操作已停用。', { exact: true })).toBeVisible()
})

async function shotB2(page: Page, info: TestInfo, name: string) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  if (process.env.B2_CAPTURE !== '1') return
  if (!/^(1440x900|390x844)-/.test(info.project.name)) return
  const dir = join(repo, 'docs/progress/shots/b2')
  await mkdir(dir, { recursive: true })
  await page.evaluate(() => document.fonts.ready.then(() => undefined))
  await page.screenshot({
    path: join(dir, info.project.name + '-' + name + '.jpg'),
    type: 'jpeg', quality: 80, animations: 'disabled',
  })
}

function sqlExec(dbPath: string, sql: string) {
  execFileSync('python3', ['-c', `
import sqlite3, sys
conn = sqlite3.connect(sys.argv[1])
conn.executescript(sys.argv[2])
conn.commit()
conn.close()
`, dbPath, sql])
}

test('B2：书库最后扫描时间、任务列表与用户停用状态', async ({ page, request, server }, info) => {
  const admin = credentials(adminEmail)
  const cleanRoot = join(dirname(server.shelf), 'clean-shelf')
  const unscannedRoot = join(dirname(server.shelf), 'unscanned-shelf')
  await mkdir(join(cleanRoot, 'CleanSeries'), { recursive: true })
  await mkdir(unscannedRoot, { recursive: true })
  makeArchives({ [join(cleanRoot, 'CleanSeries', '01.cbz')]: ['PNG'] })

  // 1. 先用一个租约锁住队列，验证「还没扫描过」与任务列表
  sqlExec(server.dbPath, `
    INSERT INTO library(id, name, root) VALUES ('unscanned-lib', '未扫描书库', '${unscannedRoot.replace(/'/g, "''")}');
    INSERT INTO job(key, kind, entity_id, deep, priority, owner, lease_until_ms, enqueued_at_ms, started_at_ms, attempts)
    VALUES ('empty_trash:unscanned-lib', 'empty_trash', 'unscanned-lib', 0, 8, 'e2e-lock', 9999999999999, 1700000000000, 1700000001000, 1);
  `)

  const createdClean = await request.post(server.url + '/api/v1/libraries', {
    headers: admin,
    data: { name: '干净书库', root: cleanRoot },
  })
  expect(createdClean.ok()).toBe(true)
  const cleanLib = await createdClean.json()

  // 再入队第 2 个排队任务（清空回收站，不依赖已扫描书目），以便验证单条取消与清空队列
  expect((await request.post(server.url + `/api/v1/libraries/${cleanLib.id}/empty-trash`, {
    headers: admin,
  })).status()).toBe(202)

  await page.goto(server.url + '/admin/tasks')
  await signIn(page, adminEmail)
  await expect(page.getByRole('heading', { name: '任务', exact: true })).toBeVisible()

  const runningRow = page.locator('tbody tr', { hasText: '清空回收站' }).filter({ hasText: '未扫描书库' })
  await expect(runningRow).toBeVisible()
  await expect(runningRow.getByText('进行中', { exact: true })).toBeVisible()
  await expect(runningRow.getByRole('button', { name: '取消', exact: true })).toHaveCount(0)

  const queuedScanRow = page.locator('tbody tr', { hasText: '干净书库' }).filter({ hasText: '扫描' })
  await expect(queuedScanRow).toBeVisible()
  await expect(queuedScanRow.getByText('排队中', { exact: true })).toBeVisible()
  await expect(queuedScanRow.getByRole('button', { name: '取消', exact: true })).toBeVisible()

  const queuedTrashRow = page.locator('tbody tr', { hasText: '清空回收站' }).filter({ hasText: '干净书库' })
  await expect(queuedTrashRow).toBeVisible()

  await shotB2(page, info, 'tasks')

  // 单条取消清空回收站任务，另一条排队扫描与进行中任务仍在
  await queuedTrashRow.getByRole('button', { name: '取消', exact: true }).click()
  await expect(queuedTrashRow).toHaveCount(0)
  await expect(queuedScanRow).toBeVisible()
  await expect(runningRow).toBeVisible()

  // 重新入队后再用「清空排队中的任务」清空全部排队任务，进行中任务保留
  expect((await request.post(server.url + `/api/v1/libraries/${cleanLib.id}/empty-trash`, {
    headers: admin,
  })).status()).toBe(202)
  await page.getByRole('button', { name: '刷新', exact: true }).first().click()
  await expect(queuedTrashRow).toBeVisible()
  page.once('dialog', dialog => dialog.accept())
  await page.getByRole('button', { name: '清空排队中的任务', exact: true }).click()
  await expect(queuedScanRow).toHaveCount(0)
  await expect(queuedTrashRow).toHaveCount(0)
  await expect(runningRow).toBeVisible()

  // 释放锁记录并触发干净书库扫描
  sqlExec(server.dbPath, `DELETE FROM job WHERE key = 'empty_trash:unscanned-lib';`)

  await page.getByRole('navigation', { name: '管理页面' }).getByRole('link', { name: '书库', exact: true }).click()
  const unscannedRow = page.locator('tbody tr', { hasText: '未扫描书库' })
  await expect(unscannedRow.getByText('还没扫描过', { exact: true })).toBeVisible()

  // 扫描中：排队、数文件、逐本处理三种样子
  const phases = [
    { scan: { phase: 'QUEUED', done: 0, total: null }, text: '排队中' },
    { scan: { phase: 'DISCOVERING', done: 860, total: null }, text: '已找到 860 个文件' },
    { scan: { phase: 'PROCESSING', done: 1236, total: 3530 }, text: '1,236 / 3,530 · 35%' },
  ]
  for (const { scan, text } of phases) {
    await page.route('**/api/rr/v1/libraries', async route => {
      const response = await route.fetch()
      const rows = await response.json()
      await route.fulfill({ response, json: rows.map((row: { name: string }) => row.name === '未扫描书库' ? { ...row, scan } : row) })
    })
    await page.reload()
    await expect(page.locator('.scan-row').getByText(text, { exact: true })).toBeVisible()
    await expect(unscannedRow.getByRole('button', { name: /执行书库操作/ })).toBeDisabled()
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    await page.unroute('**/api/rr/v1/libraries')
  }
  await page.reload()
  await expect(page.locator('.scan-row')).toHaveCount(0)

  // 触发干净书库完整扫描 -> 显示「上次扫描：...」且无失败/不完整标记
  expect((await request.post(server.url + `/api/v1/libraries/${cleanLib.id}/scan`, { headers: admin })).status()).toBe(202)
  const cleanRow = page.locator('tbody tr', { hasText: '干净书库' })
  await expect(cleanRow.getByText(/^上次扫描：/)).toBeVisible({ timeout: 20_000 })
  const firstScanLabel = await cleanRow.getByText(/^上次扫描：/).innerText()
  await expect(cleanRow.getByText('不完整', { exact: true })).toHaveCount(0)
  await expect(cleanRow.getByText('失败', { exact: true })).toHaveCount(0)

  // 添加不可读子目录 -> 不完整标记，保留上次扫描时间
  const lockedDir = join(cleanRoot, 'LockedDir')
  await mkdir(lockedDir)
  await chmod(lockedDir, 0o000)
  try {
    expect((await request.post(server.url + `/api/v1/libraries/${cleanLib.id}/scan`, { headers: admin })).status()).toBe(202)
    await expect(cleanRow.getByText('不完整', { exact: true })).toBeVisible({ timeout: 20_000 })
    await expect(cleanRow.getByText(firstScanLabel, { exact: true })).toBeVisible()
    await shotB2(page, info, 'libraries')
  } finally {
    await chmod(lockedDir, 0o700).catch(() => undefined)
  }

  // 删除目录再扫描 -> 失败标记，仍保留上次扫描时间
  await rm(cleanRoot, { recursive: true, force: true })
  expect((await request.post(server.url + `/api/v1/libraries/${cleanLib.id}/scan`, { headers: admin })).status()).toBe(202)
  await expect(cleanRow.getByText('失败', { exact: true })).toBeVisible({ timeout: 20_000 })
  await expect(cleanRow.getByText(firstScanLabel, { exact: true })).toBeVisible()

  // 3. 用户列表停用状态、持久化与直接切换
  expect((await request.post(server.url + '/api/v2/users', {
    headers: admin,
    data: { email: readerEmail, password },
  })).ok()).toBe(true)

  await page.getByRole('navigation', { name: '管理页面' }).getByRole('link', { name: '用户与权限', exact: true }).click()
  const selfRow = page.locator('tbody tr', { hasText: adminEmail })
  await expect(selfRow.getByRole('button', { name: '停用', exact: true })).toHaveCount(0)
  const readerRow = page.locator('tbody tr', { hasText: readerEmail })
  await expect(readerRow.getByText('已启用', { exact: true })).toBeVisible()
  await readerRow.getByRole('button', { name: '停用', exact: true }).click()
  await expect(readerRow.getByText('已停用', { exact: true })).toBeVisible()

  // 刷新页面后依然显示已停用
  await page.reload()
  const readerRowReloaded = page.locator('tbody tr', { hasText: readerEmail })
  await expect(readerRowReloaded.getByText('已停用', { exact: true })).toBeVisible()
  await shotB2(page, info, 'users')

  // 被停用用户认证失败
  expect((await request.get(server.url + '/api/v2/users/me', { headers: credentials(readerEmail) })).status()).toBe(401)

  // 重新启用后恢复可登录
  await readerRowReloaded.getByRole('button', { name: '启用', exact: true }).click()
  await expect(readerRowReloaded.getByText('已启用', { exact: true })).toBeVisible()
  await page.reload()
  await expect(page.locator('tbody tr', { hasText: readerEmail }).getByText('已启用', { exact: true })).toBeVisible()
  expect((await request.get(server.url + '/api/v2/users/me', { headers: credentials(readerEmail) })).status()).toBe(200)
})

test('管理员改用户邮箱，设置页只读显示启动配置', async ({ page, request, server }, info) => {
  const admin = credentials(adminEmail)
  expect((await request.post(server.url + '/api/v2/users', {
    headers: admin, data: { email: readerEmail, password },
  })).ok()).toBe(true)
  await page.goto(server.url + '/admin/users')
  await signIn(page, adminEmail)
  await page.getByRole('button', { name: readerEmail, exact: true }).click()
  await page.getByRole('button', { name: '账号', exact: true }).click()
  const field = page.getByLabel('邮箱', { exact: true })
  const save = page.getByRole('button', { name: '保存', exact: true })
  await field.fill(adminEmail.toUpperCase())
  await save.click()
  await expect(page.getByRole('alert').filter({ hasText: '这个邮箱已有账号' })).toBeVisible()
  await field.fill('renamed@example.test')
  await shot(page, info, 'user-email')
  await save.click()
  await expect(page.getByRole('button', { name: 'renamed@example.test', exact: true })).toBeVisible()
  expect((await request.get(server.url + '/api/v2/users/me', { headers: credentials(readerEmail) })).status()).toBe(401)
  expect((await request.get(server.url + '/api/v2/users/me', { headers: credentials('renamed@example.test') })).status()).toBe(200)

  await page.goto(server.url + '/admin/settings')
  await expect(page.locator('.admin-setting', { hasText: '新 OAuth 用户自动建号' })).toContainText('关')
  await expect(page.locator('.admin-setting', { hasText: '对外地址' })).toContainText('未配置')
  await shot(page, info, 'settings-startup')
})
