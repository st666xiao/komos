import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { repo, test } from './server'

const admin = 'find-read@example.test'
const reader = 'find-reader@example.test'
const password = 'Fixture-only-password-42'

async function seed(request: APIRequestContext, server: { url: string; shelf: string }) {
  const response = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': admin, 'X-Komga-Password': password },
  })
  expect(response.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(admin + ':' + password).toString('base64') }
  async function call(path: string, method = 'GET', data?: unknown) {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), path + ' ' + response.status()).toBe(true)
    return response.status() === 204 ? undefined : response.json()
  }
  const root = join(dirname(server.shelf), 'find-read')
  execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root])
  await call('/api/v1/libraries', 'POST', { name: '海边书库', root })
  const books = () => call('/api/v1/books?size=10&media_status=READY')
  await expect.poll(async () => (await books()).content.length, { timeout: 20_000 }).toBe(4)
  const rows = (await books()).content as { id: string; seriesId: string; metadata: { title: string } }[]
  const book = (title: string) => rows.find(book => book.metadata.title === title)!
  const [first, running, next, restricted] = ['灯塔来信', '潮汐手札', '远海回声', '受限测试原名'].map(book)
  await call('/api/v1/books/' + first.id + '/read-progress', 'PATCH', { completed: true })
  await call('/api/v1/books/' + running.id + '/read-progress', 'PATCH', { page: 8 })
  await call('/api/rr/v1/books/' + running.id + '/pinned-pages/8', 'PUT')
  await call('/api/v1/series/' + restricted.seriesId + '/metadata', 'PATCH', { ageRating: 18, ageRatingLock: true })
  await call('/api/v2/users', 'POST', {
    email: reader, password, roles: ['PAGE_STREAMING'],
    ageRestriction: { age: 12, restriction: 'EXCLUDE' },
  })
  const list = await call('/api/v1/readlists', 'POST', {
    name: '沿海旅行书单', summary: '从灯塔出发，沿着海岸读到远海。',
    ordered: true, bookIds: [first.id, running.id, restricted.id, next.id],
  })
  return { first, running, next, restricted, list, call }
}

async function login(page: Page, url: string, email: string) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
}

test('系列、单本、搜索和阅读列表使用真后端', async ({ page, browser, server, request }, info) => {
  const { first, running, next, restricted, list } = await seed(request, server)
  const errors: string[] = []
  const pages: number[] = []
  let comments = 0
  function observe(target: Page) {
    target.on('console', message => {
      if (message.type() === 'error' && !(
        /\b503\b/.test(message.text()) && /\/api\/ext\//.test(message.location().url)
      )) errors.push(message.text() + ' ' + message.location().url)
    })
    target.on('pageerror', error => errors.push(error.message))
  }
  observe(page)
  page.on('request', request => {
    const match = new URL(request.url()).pathname.match(new RegExp('/books/' + running.id + '/pages/(\\d+)/thumbnail$'))
    if (match) pages.push(Number(match[1]))
  })

  const shots = join(repo, 'docs/progress/shots/m6-2')
  async function capture(name: string, target = page) {
    expect(await target.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    if (process.env.M6_2_CAPTURE !== '1') return
    await mkdir(shots, { recursive: true })
    await target.evaluate(() => document.fonts.ready.then(() => undefined))
    await target.evaluate(async () => {
      const visible = [...document.images].filter(image => {
        const rect = image.getBoundingClientRect()
        return rect.top < innerHeight && rect.bottom > 0
      })
      await Promise.all(visible.map(image => image.decode().catch(() => {})))
    })
    await target.screenshot({ path: join(shots, `${info.project.name}-${name}.jpg`), type: 'jpeg', quality: 80, animations: 'disabled' })
  }

  async function mockExt(target: Page) {
    await target.route('**/api/ext/books/*', route => route.fulfill({ json: {
      matched: true, title: '潮汐手札 · E 站', url: 'https://e-hentai.org/g/1/fixture/', rating: 4.8,
      tags: [{ raw: 'misc:travel', value: 'travel', value_zh: '旅行', display: '旅行' }],
    } }))
    await target.route('**/api/ext/books/*/comments', route => {
      comments += 1
      return route.fulfill({ json: { matched: true, comments: [{ user: '海边读者', text: '喜欢这一页的颜色。' }] } })
    })
    await target.route('**/api/ext/books/*/dlsite', route => route.fulfill({ json: {
      matched: true, title: '潮汐手札 · DLsite', url: 'https://www.dlsite.com/', rating: 4.6, dl_count: 120, genres: ['海边'],
    } }))
    await target.route('**/api/ext/series/*/bangumi', route => route.fulfill({ json: {
      matched: true, title: 'Letters', title_cn: '海风来信 · Bangumi', url: 'https://bgm.tv/subject/1', rating: 8.3,
    } }))
  }

  await login(page, server.url, admin)
  await page.getByRole('region', { name: '新到' }).locator(`a[href="/series/${running.seriesId}"]`).first().click()
  await expect(page.getByRole('heading', { name: '海风来信', exact: true })).toBeVisible()
  const resume = page.getByRole('link', { name: /接着读 第 2 卷 P 8\/16/ })
  await expect(resume).toHaveAttribute('href', `/books/${running.id}?page=8`)
  await expect(page.getByRole('button', { name: '⋯ 管理' })).toBeVisible()
  for (const name of ['想读', '喜欢']) {
    const state = page.getByRole('button', { name, exact: true })
    await state.click()
    await expect(state).toHaveAttribute('aria-pressed', 'true')
  }
  await page.reload()
  for (const name of ['想读', '喜欢']) {
    await expect(page.getByRole('button', { name, exact: true })).toHaveAttribute('aria-pressed', 'true')
  }
  await capture('series')
  await page.getByRole('heading', { name: '卷册' }).evaluate(heading => heading.scrollIntoView({ block: 'center' }))
  await capture('series-spines')

  await page.goto(server.url + '/me')
  await expect(page.getByRole('heading', { name: '每月读完' })).toBeVisible()
  const thisMonth = new Date().getMonth() + 1
  await expect(page.getByRole('button', { name: `${thisMonth}月 1 本`, exact: true })).toHaveAttribute('aria-pressed', 'true')
  await expect(page.getByRole('row').locator(`a[href="/books/${first.id}"]`)).toBeVisible()
  await page.goto(server.url + '/series/' + running.seriesId)
  await expect(resume).toBeVisible()

  await mockExt(page)
  pages.length = 0
  const fullPage = page.waitForResponse(response => new URL(response.url()).pathname === `/api/v1/books/${running.id}/pages/1`)
  await resume.click()
  const coverResponse = await fullPage
  expect(coverResponse.ok()).toBe(true)
  const mimeType = coverResponse.headers()['content-type']
  const coverFile = { name: 'fixture.' + mimeType.split('/')[1], mimeType, buffer: await coverResponse.body() }
  await expect(page.getByRole('heading', { name: '潮汐手札', exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: '接着读', exact: true })).toHaveAttribute('href', `/books/${running.id}/read?page=8`)
  await expect.poll(() => [...pages].sort((a, b) => a - b)).toEqual([1, 2, 3, 7, 8, 9, 16])
  await expect(page.getByRole('button', { name: '取消收藏第 8 页' })).toBeVisible()
  await capture('book')
  const panel = page.getByRole('region', { name: '外站资料' })
  await expect(panel.getByText('海风来信 · Bangumi')).toBeVisible()
  await expect(panel.getByText('潮汐手札 · DLsite')).toBeVisible()
  await expect(panel.getByText('4.8 / 5', { exact: true })).toBeVisible()
  await expect(panel.getByText('旅行', { exact: true })).toBeVisible()
  await expect(panel.getByText('4.6 / 5', { exact: true })).toBeVisible()
  expect(comments).toBe(0)
  await panel.scrollIntoViewIfNeeded()
  await capture('book-external')
  await panel.getByRole('button', { name: '查看评论' }).click()
  await expect(panel.getByText('喜欢这一页的颜色。')).toBeVisible()
  expect(comments).toBe(1)
  await panel.getByRole('button', { name: '收起评论' }).click()
  await panel.getByRole('button', { name: '查看评论' }).click()
  await expect(panel.getByText('喜欢这一页的颜色。')).toBeVisible()
  expect(comments).toBe(1)
  await page.getByRole('button', { name: /更多页面/ }).click()
  await expect.poll(() => [...pages].sort((a, b) => a - b)).toEqual(Array.from({ length: 16 }, (_, index) => index + 1))
  await expect(page.getByRole('link', { name: /下一卷.*远海回声/ })).toHaveAttribute('href', `/books/${next.id}`)

  if (page.viewportSize()!.width >= 721) {
    const header = page.getByRole('banner').getByRole('searchbox')
    await header.fill('海风来信')
    await page.getByRole('list', { name: '搜索联想' }).getByRole('button', { name: '海风来信', exact: true }).click()
    await expect.poll(() => new URL(page.url()).searchParams.get('q')).toBe('海风来信')
  } else {
    await page.getByRole('navigation', { name: '底部导航' }).getByRole('link', { name: '搜索' }).click()
    const mobileSearch = page.getByRole('searchbox', { name: '搜索馆藏' })
    await mobileSearch.fill('海风来信')
    await mobileSearch.press('Enter')
  }
  await expect(page.getByRole('region', { name: '最佳匹配' })).toContainText('海风来信')
  for (const group of ['系列', '单本', '作者', '标签']) {
    await expect(page.getByRole('button', { name: new RegExp('^' + group + ' ?[0-9]') })).toBeVisible()
  }
  await capture('search')
  const search = page.getByRole('searchbox', { name: '搜索馆藏' })
  await search.fill('作者:合成作者 标签:海岸')
  await search.press('Enter')
  await expect(page.getByRole('region', { name: '最佳匹配' })).toBeVisible()
  await search.fill('作者:不存在的作者')
  await search.press('Enter')
  await expect(page.getByText('没有找到匹配的内容。')).toBeVisible()
  await capture('search-empty')

  await page.goto(server.url + '/readlists')
  await page.getByRole('link', { name: /沿海旅行书单/ }).click()
  const toc = page.getByRole('list', { name: '目录' })
  await expect(toc.getByRole('listitem').nth(0)).toContainText(/1.*灯塔来信.*已读/)
  await expect(toc.getByRole('listitem').nth(1)).toContainText(/2.*潮汐手札.*P 8\/16/)
  await expect(page.getByRole('link', { name: /从第 2 本接着读/ })).toHaveAttribute('href', `/books/${running.id}?page=8`)
  await capture('readlist')
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await page.getByRole('button', { name: '调整第 1 本顺序' }).press('ArrowDown')
  const save = page.waitForResponse(response => response.request().method() === 'PATCH' && response.url().endsWith('/api/v1/readlists/' + list.id))
  await page.getByRole('button', { name: '完成', exact: true }).click()
  expect((await save).status()).toBe(204)
  await expect(page.getByRole('status')).toHaveText('已保存')
  await expect(toc.getByRole('listitem').nth(0)).toContainText('潮汐手札')
  await page.reload()
  await expect(toc.getByRole('listitem').nth(0)).toContainText('潮汐手札')
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await page.getByRole('button', { name: '移除第 2 本' }).click()
  await page.getByRole('button', { name: '完成', exact: true }).click()
  await expect(page.getByRole('status')).toHaveText('已保存')
  await page.reload()
  await expect(toc.getByRole('listitem')).toHaveCount(3)
  await expect(toc.getByText('灯塔来信')).toHaveCount(0)

  await page.goto(server.url + '/series/' + running.seriesId)
  await page.getByRole('button', { name: '⋯ 管理' }).click()
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  const editDrawer = page.getByRole('dialog', { name: '编辑系列' })
  await editDrawer.getByLabel('简介', { exact: true }).fill('在海边合成书库验证元数据保存。')
  await editDrawer.getByRole('button', { name: '保存', exact: true }).click()
  await expect(page.getByRole('status')).toHaveText('已保存')
  await page.getByRole('button', { name: '⋯ 管理' }).click()
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await editDrawer.getByRole('tab', { name: /封面/ }).click()
  const upload = page.waitForResponse(response => response.request().method() === 'POST'
    && new URL(response.url()).pathname === `/api/v1/series/${running.seriesId}/thumbnails`)
  await editDrawer.getByLabel('上传封面图片').setInputFiles(coverFile)
  await editDrawer.getByRole('button', { name: '保存', exact: true }).click()
  expect((await upload).ok()).toBe(true)
  await expect(page.getByRole('status')).toHaveText('已保存')

  const context = await browser.newContext({
    viewport: page.viewportSize()!,
    colorScheme: info.project.name.endsWith('-dark') ? 'dark' : 'light',
  })
  try {
    const limited = await context.newPage()
    observe(limited)
    await login(limited, server.url, reader)
    await limited.goto(server.url + '/series/' + running.seriesId)
    await expect(limited.getByRole('heading', { name: '海风来信', exact: true })).toBeVisible()
    await expect(limited.getByRole('button', { name: '⋯ 管理' })).toHaveCount(0)
    const disabled = limited.waitForResponse('**/api/ext/books/' + running.id)
    await limited.goto(server.url + '/books/' + running.id)
    expect((await disabled).status()).toBe(503)
    await expect(limited.getByRole('region', { name: '外站资料' })).toHaveCount(0)
    await mockExt(limited)
    await limited.goto(server.url + '/books/' + running.id)
    await expect(limited.getByRole('region', { name: '外站资料' })).toBeVisible()
    await expect(limited.getByRole('button', { name: '⋯ 管理' })).toHaveCount(0)
    await expect(limited.getByRole('button', { name: '手动绑定' })).toHaveCount(0)
    await limited.goto(server.url + '/readlists/' + list.id)
    await expect(limited.getByText('1 本受限内容')).toBeVisible()
    await expect(limited.getByText('受限测试原名')).toHaveCount(0)
    await expect(limited.locator(`img[src*="${restricted.id}"]`)).toHaveCount(0)
    await limited.getByText('1 本受限内容').evaluate(entry => entry.scrollIntoView({ block: 'center' }))
    await capture('readlist-restricted', limited)
  } finally {
    await context.close()
  }
  expect(errors).toEqual([])
})

test('系列页展示 Bangumi 外站资料，绑定入口仅管理员可见', async ({ page, browser, server, request }, info) => {
  const { running } = await seed(request, server)
  const path = '/series/' + running.seriesId
  const sourceUrl = 'https://bgm.tv/subject/1'
  const errors: string[] = []
  const externalPaths: string[] = []

  async function mockExternal(target: Page) {
    target.on('console', message => {
      if (message.type() === 'error') errors.push(message.text() + ' ' + message.location().url)
    })
    target.on('pageerror', error => errors.push(error.message))
    await target.route('**/api/ext/**', route => {
      const pathname = new URL(route.request().url()).pathname
      externalPaths.push(pathname)
      switch (pathname) {
        case '/api/ext/display-titles':
          return route.fulfill({ json: { books: {}, series: { [running.seriesId]: { zh: '海风来信（中文显示名）' } } } })
        case '/api/ext/ratings':
          return route.fulfill({ json: {} })
        case '/api/ext' + path + '/bangumi':
          return route.fulfill({ json: {
            matched: true, source: 'bangumi', title: 'Sea Breeze Letters', title_cn: '海风来信',
            url: sourceUrl, rating: 8.3, summary: '沿海小镇的邮差把一封迟到的信送回灯塔。',
            tags: [{ name: '旅行', count: 18 }, { name: '日常', count: 10 }],
          } })
        default:
          errors.push('意外的外站请求 ' + pathname)
          return route.fulfill({ json: {} })
      }
    })
  }

  await mockExternal(page)
  await login(page, server.url, admin)
  await page.goto(server.url + path)
  await expect(page.getByRole('heading', { name: '海风来信（中文显示名）', exact: true })).toBeVisible()
  const panel = page.getByRole('region', { name: '外站资料' })
  await expect(panel.getByRole('link', { name: 'bgm.tv 打开 ↗' })).toHaveAttribute('href', sourceUrl)
  await expect(panel.getByText('8.3', { exact: true })).toBeVisible()
  await expect(panel.getByText('沿海小镇的邮差把一封迟到的信送回灯塔。')).toBeVisible()
  await expect(panel.getByText('旅行', { exact: true })).toBeVisible()
  expect(externalPaths.filter(pathname => pathname.endsWith('/bangumi'))).toEqual(['/api/ext' + path + '/bangumi'])
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  await expect(panel.getByRole('button', { name: '重新查找' })).toBeVisible()

  const limited = await browser.newPage({ viewport: page.viewportSize()! })
  try {
    await mockExternal(limited)
    await login(limited, server.url, reader)
    await limited.goto(server.url + path)
    const limitedPanel = limited.getByRole('region', { name: '外站资料' })
    await expect(limitedPanel.getByRole('link', { name: 'bgm.tv 打开 ↗' })).toBeVisible()
    await expect(limitedPanel.getByRole('button', { name: '重新查找' })).toHaveCount(0)
  } finally {
    await limited.close()
  }
  expect(errors).toEqual([])

  if (process.env.M6_7C_CAPTURE === '1') {
    const shots = join(repo, 'docs/progress/shots/m6-7c')
    await mkdir(shots, { recursive: true })
    await page.evaluate(() => document.fonts.ready.then(() => undefined))
    await panel.evaluate(element => element.scrollIntoView({ block: 'center' }))
    await page.screenshot({ path: join(shots, `${info.project.name}-series-bangumi.jpg`), type: 'jpeg', quality: 80, animations: 'disabled' })
  }
})

test('S4 §1 普通账号可以标记单本、系列和同人本，进度按账号保存', async ({ page, server, request }) => {
  const { running, restricted } = await seed(request, server)
  const adminHeaders = { Authorization: 'Basic ' + Buffer.from(admin + ':' + password).toString('base64') }
  const readerHeaders = { Authorization: 'Basic ' + Buffer.from(reader + ':' + password).toString('base64') }
  const bookPath = '/api/v1/books/' + running.id
  await login(page, server.url, reader)

  await page.goto(server.url + '/books/' + running.id)
  await expect(page.getByRole('button', { name: '⋯ 管理' })).toHaveCount(0)
  await page.getByRole('button', { name: '标为已读', exact: true }).click()
  await expect(page.locator('.progress-card strong')).toHaveText('已读')
  await page.getByRole('button', { name: '标为未读', exact: true }).click()
  await expect(page.locator('.progress-card strong')).toHaveText('未读')

  await page.goto(server.url + '/series/' + running.seriesId)
  await expect(page.getByRole('button', { name: '⋯ 管理' })).toHaveCount(0)
  await page.getByRole('button', { name: '标为已读', exact: true }).click()
  await expect(page.locator('.series-progress b')).toHaveText('读完 3 / 3 册')
  await page.getByRole('button', { name: '标为未读', exact: true }).click()
  await expect(page.locator('.series-progress b')).toHaveText('读完 0 / 3 册')

  const forbidden = await request.patch(server.url + '/api/v1/books/' + restricted.id + '/read-progress', {
    headers: readerHeaders, data: { completed: true },
  })
  expect(forbidden.status()).toBe(403)
  const adminOnly = await request.patch(server.url + bookPath + '/metadata', {
    headers: readerHeaders, data: { title: '普通账号不能修改' },
  })
  expect(adminOnly.status()).toBe(403)

  const response = await request.get(server.url + bookPath, { headers: adminHeaders })
  const { libraryId, readProgress } = await response.json()
  expect(readProgress.page).toBe(8)
  const kind = await request.patch(server.url + '/api/rr/v1/libraries/' + libraryId + '/kind', {
    headers: adminHeaders, data: { rrKind: 'doujin' },
  })
  expect(kind.ok()).toBe(true)

  await page.goto(server.url + '/books/' + running.id)
  const doujin = page.getByTestId('doujin-detail')
  await expect(doujin).toBeVisible()
  await expect(doujin.getByRole('button', { name: '⋯ 管理' })).toHaveCount(0)
  await doujin.getByRole('button', { name: '标为已读', exact: true }).click()
  async function doujinProgress() {
    const detail = await request.get(server.url + bookPath, { headers: readerHeaders })
    expect(detail.ok()).toBe(true)
    return (await detail.json()).readProgress
  }
  await expect.poll(doujinProgress).toMatchObject({ completed: true })
  await doujin.getByRole('button', { name: '标为未读', exact: true }).click()
  await expect.poll(doujinProgress).toBeNull()
})

test('S4 §2 漫画详情和同人详情的无痕入口不写阅读进度或会话', async ({ page, server, request }) => {
  const { running, call } = await seed(request, server)
  const bookPath = '/api/v1/books/' + running.id
  const sessionsPath = '/api/rr/v1/books/' + running.id + '/read-sessions'
  const before = await call(bookPath)
  const sessions = await call(sessionsPath)
  await login(page, server.url, admin)

  const writes: string[] = []
  page.on('request', request => {
    const path = new URL(request.url()).pathname
    if (request.method() !== 'GET' && (
      path === bookPath + '/read-progress' || path === bookPath + '/progression' || path.startsWith(sessionsPath)
    )) writes.push(path)
  })

  for (const doujin of [false, true]) {
    if (doujin) await call('/api/rr/v1/libraries/' + before.libraryId + '/kind', 'PATCH', { rrKind: 'doujin' })
    await page.goto(server.url + '/books/' + running.id)
    if (doujin) await expect(page.getByTestId('doujin-detail')).toBeVisible()
    await page.getByRole('button', { name: '阅读选项' }).click()
    const incognito = page.getByRole('link', { name: '无痕阅读', exact: true })
    expect(new URL((await incognito.getAttribute('href'))!, server.url).searchParams.get('incognito')).toBe('true')
    await incognito.click()
    await expect(page.getByText('无痕阅读', { exact: true })).toBeVisible()
    const readerStage = page.locator('.comic-reader')
    await expect(readerStage).toHaveAttribute('data-current', /\d+/)
    const current = Number(await readerStage.getAttribute('data-current'))
    await page.getByRole('button', { name: '下一页', exact: true }).click()
    await expect(readerStage).toHaveAttribute('data-current', String(current + 1))
    await page.getByRole('button', { name: '退出阅读器', exact: true }).click()
    await expect(page).toHaveURL(server.url + '/books/' + running.id)
  }

  expect(writes).toEqual([])
  expect((await call(bookPath)).readProgress).toEqual(before.readProgress)
  expect(await call(sessionsPath)).toEqual(sessions)
})

test('S4 §3 单本与同人详情的收藏同步个人清单', async ({ page, server, request }) => {
  const { first, running, call } = await seed(request, server)
  const { libraryId } = await call('/api/v1/books/' + first.id)
  await login(page, server.url, reader)

  for (const [book, doujin] of [[first, false], [running, true]] as const) {
    if (doujin) await call('/api/rr/v1/libraries/' + libraryId + '/kind', 'PATCH', { rrKind: 'doujin' })
    await page.goto(server.url + '/books/' + book.id)
    if (doujin) await expect(page.getByTestId('doujin-detail')).toBeVisible()
    const toggle = page.getByRole('button', { name: '喜欢', exact: true })
    await expect(toggle).toHaveAttribute('aria-pressed', 'false')
    await toggle.click()
    await expect(toggle).toHaveAttribute('aria-pressed', 'true')
    await page.reload()
    await expect(toggle).toHaveAttribute('aria-pressed', 'true')
  }

  await page.goto(server.url + '/hidden')
  await page.getByRole('button', { name: '喜欢 (2)', exact: true }).click()
  for (const book of [first, running]) {
    await expect(page.locator('.list-grid a[href="/books/' + book.id + '"]')).toBeVisible()
  }
  await page.goto(server.url + '/books/' + running.id)
  const favorite = page.getByRole('button', { name: '喜欢', exact: true })
  await favorite.click()
  await expect(favorite).toHaveAttribute('aria-pressed', 'false')
  await page.goto(server.url + '/hidden')
  await page.getByRole('button', { name: '喜欢 (1)', exact: true }).click()
  await expect(page.locator('.list-grid a[href="/books/' + first.id + '"]')).toBeVisible()
  await expect(page.locator('.list-grid a[href="/books/' + running.id + '"]')).toHaveCount(0)
})

test('S4 §4 同人详情拥有分页预览、可持久收藏单页、所属书单和相邻卷', async ({ page, server, request }) => {
  const { first, running, next, list, call } = await seed(request, server)
  const { libraryId } = await call('/api/v1/books/' + running.id)
  await call('/api/rr/v1/libraries/' + libraryId + '/kind', 'PATCH', { rrKind: 'doujin' })
  await login(page, server.url, reader)
  await page.goto(server.url + '/books/' + running.id)
  const detail = page.getByTestId('doujin-detail')
  await expect(detail).toBeVisible()

  await expect(page.getByRole('heading', { name: '翻一翻', exact: true })).toBeVisible()
  await page.getByRole('button', { name: /更多.*页/ }).click()
  const preview = page.getByRole('link', { name: '第 4 页', exact: true })
  await expect(preview).toHaveAttribute('href', '/books/' + running.id + '/read?page=4')
  await expect(preview.locator('img')).toHaveAttribute('src', '/api/v1/books/' + running.id + '/pages/4/thumbnail')
  await page.getByRole('button', { name: '收藏第 4 页', exact: true }).click()
  await expect(page.getByRole('button', { name: '取消收藏第 4 页', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await page.reload()
  await page.getByRole('button', { name: /更多.*页/ }).click()
  await expect(page.getByRole('button', { name: '取消收藏第 4 页', exact: true })).toHaveAttribute('aria-pressed', 'true')

  await expect(page.getByRole('link', { name: '沿海旅行书单', exact: true })).toHaveAttribute('href', '/readlists/' + list.id)
  await expect(page.getByRole('link', { name: /上一卷.*灯塔来信/ })).toHaveAttribute('href', '/books/' + first.id)
  await expect(page.getByRole('link', { name: /下一卷.*远海回声/ })).toHaveAttribute('href', '/books/' + next.id)
})

function changeS4ShelfFixture(dbPath: string, sql: string, ...values: string[]) {
  execFileSync('python3', ['-c', `
import sqlite3
import sys
with sqlite3.connect(sys.argv[1]) as db:
    db.execute(sys.argv[2], sys.argv[3:])
`, dbPath, sql, ...values])
}

test('S4 §7 单本书墙组合标签、作者角色、分析状态、单册和不可用', async ({ page, server, request }) => {
  const { first, running, next, restricted, call } = await seed(request, server)
  const { libraryId } = await call('/api/v1/books/' + first.id)
  const rows = [
    { book: first, tags: ['海岸', '旅行'], role: 'writer' },
    { book: running, tags: ['海岸', '旅行', '排除标签'], role: 'penciller' },
    { book: next, tags: ['海岸'], role: 'writer' },
    { book: restricted, tags: ['旅行'], role: 'writer' },
  ]
  for (const { book, tags, role } of rows) {
    await call('/api/v1/books/' + book.id + '/metadata', 'PATCH', {
      tags, tagsLock: true,
      authors: [{ name: '同名贡献者', role }], authorsLock: true,
    })
  }
  changeS4ShelfFixture(server.dbPath, 'UPDATE book SET oneshot=1 WHERE id=?', restricted.id)
  changeS4ShelfFixture(server.dbPath, 'UPDATE series SET oneshot=1 WHERE id=?', restricted.seriesId)
  changeS4ShelfFixture(server.dbPath, 'UPDATE media SET status=? WHERE book_id=?', 'ERROR', next.id)
  changeS4ShelfFixture(server.dbPath, 'UPDATE media SET status=? WHERE book_id=?', 'UNKNOWN', restricted.id)

  await login(page, server.url, admin)
  await page.goto(server.url + '/libraries/' + libraryId + '/books')
  const checkBooks = async (...ids: string[]) => {
    await expect(page.locator('.shelf-heading .meta')).toHaveText(ids.length + ' 本')
    const cards = page.locator('.books .bk-link')
    await expect(cards).toHaveCount(ids.length)
    await expect.poll(() => cards.evaluateAll(links => links.map(link => link.getAttribute('href')).sort()))
      .toEqual(ids.map(id => '/books/' + id).sort())
  }
  await checkBooks(first.id, running.id, next.id, restricted.id)
  await page.getByRole('button', { name: '筛选', exact: true }).click()
  const drawer = page.getByRole('complementary', { name: '筛选', exact: true })
  const group = (heading: string) => drawer.locator('section').filter({
    has: page.getByRole('heading', { name: heading, exact: true }),
  })
  const tags = drawer.locator('section').filter({ has: page.getByRole('heading', { name: /^标签/ }) })
  const pickTag = (tag: string) => tags.getByRole('button', { name: new RegExp('^' + tag) })
  const clear = () => drawer.getByRole('button', { name: '清空', exact: true }).click()

  await pickTag('海岸').click()
  await pickTag('旅行').click()
  await tags.getByRole('button', { name: '全部', exact: true }).click()
  await checkBooks(first.id, running.id)
  await pickTag('排除标签').click()
  await pickTag('排除标签').click()
  await checkBooks(first.id)

  await clear()
  const authors = group('作者')
  const artist = authors.getByRole('button', { name: /同名贡献者.*(?:绘|penciller)/i })
    .or(authors.getByRole('button', { name: /^同名贡献者/ }).and(authors.getByTitle('penciller')))
  await artist.click()
  await checkBooks(running.id)

  await clear()
  const analysis = group('分析状态')
  await analysis.getByRole('button', { name: /^分析失败/ }).click()
  await analysis.getByRole('button', { name: /^(未分析|待分析)/ }).click()
  await checkBooks(next.id, restricted.id)

  await clear()
  await drawer.getByRole('button', { name: /^(只看)?单册/ }).click()
  await checkBooks(restricted.id)

  await clear()
  changeS4ShelfFixture(server.dbPath, "UPDATE book SET deleted_at='2026-11-30T01:00:00Z' WHERE id=?", running.id)
  await drawer.getByRole('button', { name: /^(只看)?不可用/ }).click()
  await checkBooks(running.id)
})

test('S4 §7 系列书墙也能按单册与不可用筛选', async ({ page, server, request }) => {
  const { first, restricted, call } = await seed(request, server)
  const { libraryId } = await call('/api/v1/books/' + first.id)
  changeS4ShelfFixture(server.dbPath, 'UPDATE series SET oneshot=1 WHERE id=?', restricted.seriesId)
  changeS4ShelfFixture(server.dbPath, 'UPDATE book SET oneshot=1 WHERE id=?', restricted.id)
  await login(page, server.url, admin)
  await page.goto(server.url + '/libraries/' + libraryId)
  await page.getByRole('button', { name: '筛选', exact: true }).click()
  const drawer = page.getByRole('complementary', { name: '筛选', exact: true })
  const series = page.locator('a.series-card')
  const solo = series.and(page.locator(`[href="/series/${restricted.seriesId}"]`))
  await expect(series).toHaveCount(2)
  await drawer.getByRole('button', { name: /^(只看)?单册/ }).click()
  await expect(series).toHaveCount(1)
  await expect(solo).toBeVisible()
  await drawer.getByRole('button', { name: '清空', exact: true }).click()
  await expect(series).toHaveCount(2)

  changeS4ShelfFixture(server.dbPath, "UPDATE book SET deleted_at='2026-11-30T01:00:00Z' WHERE id=?", restricted.id)
  changeS4ShelfFixture(server.dbPath, "UPDATE series SET deleted_at='2026-11-30T01:00:00Z' WHERE id=?", restricted.seriesId)
  await drawer.getByRole('button', { name: /^(只看)?不可用/ }).click()
  await expect(series).toHaveCount(1)
  await expect(solo).toBeVisible()
})

test('S4 §8 书墙角标区分读完、未读册数、坏档与收藏', async ({ page, server, request }, info) => {
  const { first, running, next, call } = await seed(request, server)
  const { libraryId } = await call('/api/v1/books/' + first.id)
  await call('/api/rr/v1/books/' + running.id + '/state', 'PATCH', { favorite: true })
  await call('/api/rr/v1/series/' + first.seriesId + '/state', 'PATCH', { favorite: true })
  changeS4ShelfFixture(server.dbPath, 'UPDATE media SET status=? WHERE book_id=?', 'ERROR', next.id)
  await login(page, server.url, admin)
  await page.goto(server.url + '/libraries/' + libraryId + '/books')

  const bookCard = (id: string) => page.locator('.bk-cell').filter({
    has: page.locator(`a.bk-link[href="/books/${id}"]`),
  })
  await expect(bookCard(first.id).getByLabel('已读', { exact: true })).toBeVisible()
  await expect(bookCard(running.id).getByLabel(/已收藏|已喜欢/)).toBeVisible()
  await expect(bookCard(running.id).getByLabel('已读', { exact: true })).toHaveCount(0)
  await expect(bookCard(next.id).getByLabel(/坏档|分析失败/)).toBeVisible()
  if (!info.project.use.hasTouch) await bookCard(next.id).hover()
  await expect(bookCard(next.id).getByRole('link', { name: '直接读', exact: true })).toBeHidden()

  await page.goto(server.url + '/libraries/' + libraryId)
  const seriesCard = page.locator(`.wall-cell:has(a.series-card[href="/series/${first.seriesId}"])`)
  await expect(seriesCard.getByLabel(/1.*(?:未读|没读)|(?:未读|没读).*1/)).toBeVisible()
  await expect(seriesCard.getByLabel(/已收藏|已喜欢/)).toBeVisible()
})

test('S4 §8 桌面悬停直读续页，触屏点封面进详情', async ({ page, server, request }, info) => {
  const { running, call } = await seed(request, server)
  const { libraryId } = await call('/api/v1/books/' + running.id)
  await login(page, server.url, admin)
  const libraryPath = '/libraries/' + libraryId
  const cases = [
    { wall: libraryPath + '/books', detail: '/books/' + running.id, link: 'a.bk-link', cell: '.bk-cell' },
    { wall: libraryPath, detail: '/series/' + running.seriesId, link: 'a.series-card', cell: '.wall-cell' },
  ]
  for (const entry of cases) {
    await page.goto(server.url + entry.wall)
    const details = page.locator(entry.link + `[href="${entry.detail}"]`)
    const card = page.locator(entry.cell).filter({ has: details })
    const direct = card.getByRole('link', { name: '直接读', exact: true })
    await expect(details).toBeVisible()
    await expect(direct).toBeHidden()
    if (info.project.use.hasTouch) {
      await details.tap()
      await expect(page).toHaveURL(server.url + entry.detail)
    } else {
      await details.hover()
      await expect(direct).toBeVisible()
      await direct.click()
      await expect(page).toHaveURL(url => url.pathname === '/books/' + running.id + '/read')
      await expect(page.locator('.comic-reader')).toHaveAttribute('data-current', '8')
    }
  }
})
