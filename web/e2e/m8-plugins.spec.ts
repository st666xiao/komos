import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { randomBytes } from 'node:crypto'
import { mkdir, readFile } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import {
  emptyQuery, forbiddenQuery, loginQuery, pluginManifest, pluginName, pluginWasm, repoName,
  sourceLogin, startPluginMockSite,
} from './plugin-mock-site'
import { test as base } from './server'

const admin = 'plugin-admin@example.test'
const reader = 'plugin-reader@example.test'
const restricted = 'plugin-restricted@example.test'
const password = 'Fixture-only-password-42'
const root = '/api/rr/v1'
const plugins = root + '/admin/plugins'
const repos = root + '/admin/plugin-repos'
const sources = root + '/sources'
const source = sources + '/fake-ts'
const browsePath = '/sources/fake-ts'
const itemPath = browsePath + '/item?key=b1-0'
const title = '合成作品 b1-0'
const adultName = '成人专用合成假站'

type FetchOptions = NonNullable<Parameters<APIRequestContext['fetch']>[1]>
type Api = (path: string, options?: FetchOptions, email?: string) => ReturnType<APIRequestContext['fetch']>

const test = base.extend<{
  pluginsEnabled: boolean
  mockSite: Awaited<ReturnType<typeof startPluginMockSite>>
  api: Api
}>({
  pluginsEnabled: [true, { option: true }],
  mockSite: async ({}, use) => {
    const site = await startPluginMockSite()
    try {
      await use(site)
    } finally {
      await site.close()
    }
  },
  serverEnv: async ({ pluginsEnabled, mockSite }, use) => {
    await use({
      KOMGA_RS_CONFIG: '/dev/null',
      KOMGA_RS_EXT_BASE_URL: '',
      KOMGA_RS_HTTP_PROXY: '',
      KOMGA_RS_PLUGINS_ENABLED: String(pluginsEnabled),
      KOMGA_RS_PLUGINS_TEST_HOSTS: mockSite.hosts,
      KOMGA_RS_PLUGINS_SECRET_KEY: randomBytes(32).toString('base64'),
    })
  },
  api: async ({ request, server }, use) => {
    const claim = await request.post(server.url + '/api/v1/claim', {
      headers: { 'X-Komga-Email': admin, 'X-Komga-Password': password },
    })
    expect(claim.status(), '合成管理员初始化').toBe(200)
    await use((path, options, email = admin) => request.fetch(server.url + path, {
      ...options,
      headers: {
        ...options?.headers,
        Authorization: 'Basic ' + Buffer.from(email + ':' + password).toString('base64'),
      },
    }))
  },
})

async function createReader(api: Api, email = reader, limited = false) {
  const response = await api('/api/v2/users', {
    method: 'POST', data: {
      email, password, roles: ['PAGE_STREAMING'],
      ...(limited ? { ageRestriction: { age: 12, restriction: 'EXCLUDE' } } : {}),
    },
  })
  expect(response.ok(), '创建合成普通账号').toBe(true)
}

async function signIn(page: Page, url: string, email = admin) {
  page.setDefaultTimeout(6_000)
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
}

async function installSource(api: Api, access = 'admin', adult = false) {
  const [wasm, raw] = await Promise.all([readFile(pluginWasm), readFile(pluginManifest, 'utf8')])
  const manifest = adult ? { ...JSON.parse(raw), adult: true, id: 'fake-adult', name: adultName } : JSON.parse(raw)
  const result = await api(plugins, {
    method: 'POST', multipart: {
      manifest: { name: 'plugin.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(manifest)) },
      wasm: { name: 'fake-ts.wasm', mimeType: 'application/wasm', buffer: wasm },
      access, consent: 'true',
    },
  })
  expect(result.ok(), '用合成插件准备外站页面').toBe(true)
  const listing = await api(sources + '/' + manifest.id + '/browse?section=latest&page=1')
  expect(listing.status(), '合成插件访问本机假站').toBe(200)
  expect(await listing.json()).toMatchObject({ items: [{ title: 'latest 1-0' }, { title: 'latest 1-1' }], hasMore: true })
}

const externalLink = (page: Page) => page.getByRole('link', { name: '外站', exact: true })
const pluginLink = (page: Page) => page.getByRole('link', { name: '插件', exact: true })
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })
const section = (page: Page, name: string) =>
  page.locator('section').filter({ has: page.getByRole('heading', { name, exact: true }) })
const chapter = (page: Page, number: number) =>
  page.getByRole('checkbox', { name: new RegExp(`第\\s*${number}\\s*话`) })
const expectItem = (page: Page) => expect(page.getByRole('heading', { name: title, exact: true })).toBeVisible()

async function search(page: Page, query: string) {
  await page.getByPlaceholder('在' + pluginName + '里搜').fill(query)
  await button(page, '搜').click()
}

test.describe('插件关闭', () => {
  test.use({ pluginsEnabled: false })

  test('隐藏外站和管理插件入口，直达外站回首页', async ({ page, server, api }) => {
    expect((await api(sources)).status()).toBe(404)
    expect((await api(plugins)).status()).toBe(404)
    await signIn(page, server.url)
    await expect(externalLink(page)).toHaveCount(0)
    await page.goto(server.url + '/admin')
    await expect(page).toHaveURL(/\/admin(?:\/|$)/)
    await expect(pluginLink(page)).toHaveCount(0)
    await page.goto(server.url + '/sources')
    await expect(page).toHaveURL(server.url + '/')
  })
})

test('从文件安装确认权限，切换启用状态和普通账号可见性', async ({ page, browser, server, api }) => {
  const list = await api(plugins)
  expect(list.status()).toBe(200)
  expect(await list.json()).toMatchObject({ installed: [], secretsConfigured: true })
  await createReader(api)
  await signIn(page, server.url)
  await page.goto(server.url + '/admin')
  await pluginLink(page).click()
  await expect(page).toHaveURL(server.url + '/admin/plugins')
  await button(page, '从文件安装…').click()
  await page.getByLabel(/\.wasm/i).setInputFiles(pluginWasm)
  await page.getByLabel(/plugin\.json/i).setInputFiles(pluginManifest)
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByText('site.test', { exact: false }).first()).toBeVisible()
  await expect(dialog.getByText('*.img.test', { exact: false }).first()).toBeVisible()
  await expect(dialog.getByText(/明文 http/)).toBeVisible()
  await expect(dialog.getByText(/没有签名|未签名/)).toBeVisible()
  await dialog.getByRole('button', { name: '同意并安装' }).click()
  const installed = section(page, '已装')
  await expect(installed.getByText(pluginName, { exact: true })).toBeVisible()
  const toggle = installed.getByRole('button', { name: '启用', exact: true })
  await toggle.click()
  await expect(installed.getByText('已停用', { exact: true })).toBeVisible()
  await expect(externalLink(page)).toHaveCount(0)
  await toggle.click()
  await expect(installed.getByText('已停用', { exact: true })).toHaveCount(0)
  await expect(externalLink(page)).toBeVisible()

  const readerContext = await browser.newContext()
  try {
    const readerPage = await readerContext.newPage()
    await signIn(readerPage, server.url, reader)
    await expect(externalLink(readerPage)).toHaveCount(0)
    for (const access of ['所有人', '只有管理员']) {
      const saved = page.waitForResponse(response => response.url().endsWith(plugins + '/fake-ts')
        && response.request().method() === 'PATCH')
      await installed.getByRole('button', { name: access, exact: true }).click()
      expect((await saved).ok()).toBe(true)
      await readerPage.reload()
      if (access === '所有人') await expect(externalLink(readerPage)).toBeVisible()
      else await expect(externalLink(readerPage)).toHaveCount(0)
    }
  } finally {
    await readerContext.close()
  }
})

test('添加签名仓库，安装后升级抽屉只标新增域名', async ({ page, server, api, mockSite }) => {
  const added = await api(repos, { method: 'POST', data: { url: mockSite.repoUrl } })
  expect(added.status(), '用真实接口验签并读取 Node 仓库').toBe(200)
  const { id } = await added.json()
  expect((await api(repos + '/' + id, { method: 'DELETE' })).ok()).toBe(true)
  await signIn(page, server.url)
  await page.goto(server.url + '/admin/plugins')
  await page.getByPlaceholder(/仓库地址/).fill(mockSite.repoUrl)
  await button(page, '添加').click()
  await expect(section(page, '仓库').getByText(repoName, { exact: true })).toBeVisible()
  await expect(section(page, '仓库').getByText('签名有效', { exact: true })).toBeVisible()
  const available = section(page, '可安装')
  await expect(available.getByText(pluginName, { exact: true })).toBeVisible()
  await available.getByRole('button', { name: '安装…', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('button', { name: '同意并安装' }).click()
  await expect(section(page, '已装').getByText(pluginName, { exact: true })).toBeVisible()
  mockSite.publish(2, '0.2.0', ['extra.test'])
  await page.getByText('全部检查更新', { exact: true }).click()
  await button(page, '看看再升级').click()
  const permission = dialog.getByRole('listitem')
  await expect(permission.filter({ hasText: 'extra.test' })).toContainText('＋')
  await expect(permission.filter({ hasText: 'site.test' })).not.toContainText('＋')
  await expect(dialog.getByRole('button', { name: '同意并升级', exact: true })).toBeEnabled()
})

test('浏览切栏目和翻页，搜索有结果与空结果', async ({ page, server, api }) => {
  await installSource(api)
  await signIn(page, server.url)
  await externalLink(page).click()
  await expect(page).toHaveURL(server.url + browsePath)
  await expect(page.getByText('latest 1-0', { exact: true })).toBeVisible()
  await button(page, '热门').click()
  await expect(page.getByText('popular 1-0', { exact: true })).toBeVisible()
  await button(page, '再看 24 部').click()
  await expect(page.getByText('popular 2-0', { exact: true })).toBeVisible()
  await expect(page.getByText('popular 1-0', { exact: true })).toBeVisible()
  await search(page, '灯塔')
  await expect(page).toHaveURL(url => url.searchParams.get('q') === '灯塔')
  await expect(page.getByText('2 部', { exact: true })).toBeVisible()
  await expect(page.getByText('灯塔 1-0', { exact: true })).toBeVisible()
  await search(page, emptyQuery)
  await expect(page.getByText('没有找到「' + emptyQuery + '」', { exact: true })).toBeVisible()
})

test('需要外站登录时管理员提交抽屉后可继续搜索', async ({ page, server, api }) => {
  await installSource(api)
  const response = await api(source + '/search?' + new URLSearchParams({ q: loginQuery, page: '1' }))
  expect(response.status(), '假站登录要求映射到真实 API').toBe(409)
  expect(await response.json()).toMatchObject({ code: 'login-required' })
  await signIn(page, server.url)
  await page.goto(server.url + browsePath)
  await search(page, loginQuery)
  await expect(page.getByText('这个源要登录', { exact: true })).toBeVisible()
  await button(page, '登录…').click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('账号', { exact: true }).fill(sourceLogin.user)
  await dialog.getByLabel('密码', { exact: true }).fill(sourceLogin.password)
  await dialog.getByRole('button', { name: '登录', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await search(page, loginQuery)
  await expect(page.getByText(loginQuery + ' 1-0', { exact: true })).toBeVisible()
})

test('假站返回 403 时显示站点打不开和重试入口', async ({ page, server, api }) => {
  await installSource(api)
  const response = await api(source + '/search?' + new URLSearchParams({ q: forbiddenQuery, page: '1' }))
  expect(response.status(), '假站 403 映射到真实 API').toBe(502)
  expect(await response.json()).toMatchObject({ code: 'network' })
  await signIn(page, server.url)
  await page.goto(server.url + browsePath)
  await search(page, forbiddenQuery)
  await expect(page.getByText('站点打不开', { exact: true })).toBeVisible()
  await expect(button(page, '再试一次')).toBeVisible()
})

test('作品进入阅读器，拼图像素正确并保留第 3 页进度', async ({ page, server, api }) => {
  await installSource(api)
  const chapters = await api(source + '/chapters?item=b1-0')
  expect(chapters.status(), '假站章节验签').toBe(200)
  expect(await chapters.json()).toMatchObject([{ id: 'c1' }, { id: 'c2' }])
  const session = await api(source + '/pages', { method: 'POST', data: { item: 'b1-0', chapter: 'c1' } })
  expect(session.status(), '假站页图清单解密').toBe(200)
  const pages = await session.json()
  expect(pages.pages).toHaveLength(4)
  for (const [number, type] of [[1, 'image/webp'], [2, 'image/png']] as const) {
    const image = await api(source + '/image/' + pages.session + '/' + number)
    expect(image.status(), '真实后端代理并处理合成页图').toBe(200)
    expect(image.headers()['content-type']).toBe(type)
  }
  await signIn(page, server.url)
  await page.goto(server.url + itemPath)
  await expectItem(page)
  await page.getByRole('link', { name: '第 1 话', exact: true }).click()
  await expect(page.getByText('外站 · ' + pluginName, { exact: true })).toBeVisible()
  const stage = page.locator('.comic-reader')
  const firstImage = stage.locator('.reader-image:not(.reader-preload)[data-page="1"][data-state="ready"] img')
  await expect(firstImage).toBeVisible()
  const pixels = await firstImage.evaluate(async (image: HTMLImageElement) => {
    await image.decode()
    const canvas = document.createElement('canvas')
    canvas.width = image.naturalWidth
    canvas.height = image.naturalHeight
    const ctx = canvas.getContext('2d')!
    ctx.drawImage(image, 0, 0)
    return {
      size: [canvas.width, canvas.height],
      top: Array.from(ctx.getImageData(8, 0, 1, 1).data),
      bottom: Array.from(ctx.getImageData(8, 19, 1, 1).data),
    }
  })
  expect(pixels).toEqual({ size: [16, 20], top: [0, 100, 180, 255], bottom: [225, 100, 180, 255] })
  for (const number of [2, 3]) {
    await button(page, '下一页').click()
    await expect(stage).toHaveAttribute('data-current', String(number))
  }
  await button(page, '退出阅读器').click()
  await expect(page).toHaveURL(server.url + itemPath)
  await expect(page.getByText(/第\s*3\s*\/\s*4\s*页/)).toBeVisible()
  await page.getByRole('link', { name: '接着读第 1 话', exact: true }).click()
  await expect(stage).toHaveAttribute('data-current', '3')
})

test.describe('外站存书', () => {
  test.use({ fileWrites: true })

  async function addLibrary(api: Api, directory: string, name: string, writable = false) {
    await mkdir(directory)
    const created = await api('/api/v1/libraries', { method: 'POST', data: { name, root: directory } })
    expect(created.ok(), '添加合成书库').toBe(true)
    const { id } = await created.json()
    if (writable) {
      const changed = await api(root + '/libraries/' + id + '/file-writes', {
        method: 'PATCH', data: { allowFileWrites: true },
      })
      expect(changed.ok(), '打开合成书库写权限').toBe(true)
    }
    return id
  }

  test('选两话存进可写书库，任务完成后打开书库书', async ({ page, server, api }) => {
    await installSource(api)
    const writable = '外站收藏'
    const fixtures = dirname(server.shelf)
    await addLibrary(api, join(fixtures, 'source-ro'), '只读书库')
    const libraryId = await addLibrary(api, join(fixtures, 'source-rw'), writable, true)
    const libraries = await api(sources + '/writable-libraries')
    expect(await libraries.json()).toEqual([{ id: libraryId, name: writable }])
    await signIn(page, server.url)
    await page.goto(server.url + itemPath)
    await expectItem(page)
    await expect(chapter(page, 1)).toHaveCount(0)
    await button(page, '选几话存进书库').click()
    await chapter(page, 1).check()
    await chapter(page, 2).check()
    const chooser = page.getByRole('combobox', { name: '书库' })
    await expect(chooser.getByRole('option', { name: '只读书库' })).toHaveCount(0)
    await chooser.selectOption({ label: writable })
    const submitted = page.waitForResponse(response => response.url().endsWith(source + '/save')
      && response.request().method() === 'POST')
    await button(page, '存进书库').click()
    expect((await submitted).status()).toBe(202)
    await page.goto(server.url + '/sources/saves')
    const open = page.getByRole('link', { name: '打开', exact: true })
    await expect(open).toHaveCount(2, { timeout: 20_000 })
    const jobs = await api(sources + '/saves')
    const done = (await jobs.json()).filter((job: { state: string }) => job.state === 'done')
    expect(done).toHaveLength(2)
    expect(await open.evaluateAll(links => links.map(link => link.getAttribute('href'))))
      .toEqual(expect.arrayContaining(done.map((job: { bookId: string }) => '/books/' + job.bookId)))
    await open.first().click()
    await expect(page).toHaveURL(/\/books\/[^/?#]+$/)
    await expect(page.getByRole('heading', { name: /第 [12] 话/ })).toBeVisible()
  })

  test('只有只读书库时存书按钮禁用', async ({ page, server, api }) => {
    await installSource(api)
    await addLibrary(api, join(dirname(server.shelf), 'source-ro'), '只读书库')
    const libraries = await api(sources + '/writable-libraries')
    expect(await libraries.json()).toEqual([])
    await signIn(page, server.url)
    await page.goto(server.url + itemPath)
    await expectItem(page)
    await expect(button(page, '没有可写的书库')).toBeDisabled()
  })
})

test('普通账号没有存书与登录操作，受限账号看不到成人源', async ({ page, browser, server, api }) => {
  await createReader(api)
  await createReader(api, restricted, true)
  await installSource(api, 'all')
  await installSource(api, 'all', true)
  await signIn(page, server.url, reader)
  await page.goto(server.url + browsePath)
  await expect(page.getByRole('link', { name: adultName, exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: '管理', exact: true })).toHaveCount(0)
  await page.goto(server.url + '/admin/plugins')
  await expect(page).toHaveURL(server.url + '/')
  await page.goto(server.url + itemPath)
  await expectItem(page)
  await expect(button(page, '选几话存进书库')).toHaveCount(0)
  await expect(button(page, '没有可写的书库')).toHaveCount(0)
  await page.goto(server.url + browsePath)
  await search(page, loginQuery)
  await expect(page.getByText('请管理员登录', { exact: false })).toBeVisible()
  await expect(button(page, '登录…')).toHaveCount(0)

  const restrictedContext = await browser.newContext()
  try {
    const restrictedPage = await restrictedContext.newPage()
    await signIn(restrictedPage, server.url, restricted)
    await restrictedPage.goto(server.url + browsePath)
    await expect(restrictedPage.getByRole('heading', { name: pluginName, exact: true })).toBeVisible()
    await expect(restrictedPage.getByRole('link', { name: adultName, exact: true })).toHaveCount(0)
  } finally {
    await restrictedContext.close()
  }
})

test('360×640 深色的管理、浏览、作品和存书进度页无横向滚动', async ({ page, server, api }) => {
  await installSource(api)
  await page.setViewportSize({ width: 360, height: 640 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await signIn(page, server.url)
  for (const [path, name] of [
    ['/admin/plugins', '插件'], [browsePath, pluginName], [itemPath, title], ['/sources/saves', '存书进度'],
  ]) {
    await page.goto(server.url + path)
    await expect(page.getByRole('heading', { name, exact: true })).toBeVisible()
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'ink')
    const widths = await page.evaluate(() => ({
      viewport: document.documentElement.clientWidth,
      content: document.documentElement.scrollWidth,
    }))
    expect(widths).toEqual({ viewport: 360, content: 360 })
  }
})
