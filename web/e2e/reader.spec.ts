import { expect, type APIRequestContext, type Page, type Response } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { copyFile, mkdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { pendingProgressKey } from '../src/lib/reader-progress'
import { repo, test } from './server'

const email = 'reader-fixture@example.test'
const password = 'Fixture-only-password-42'

async function seed(request: APIRequestContext, server: { url: string; shelf: string }, onePage = false) {
  const claim = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': email, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(email + ':' + password).toString('base64') }
  async function call(path: string, method = 'GET', data?: unknown) {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), path + ': ' + response.status()).toBe(true)
    return response.status() === 204 ? undefined : response.json()
  }

  const root = join(dirname(server.shelf), 'readers')
  execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root, ...(onePage ? ['--one-page'] : [])])
  const fixtures = join(repo, 'tests/fixtures')
  const generated = join(dirname(server.shelf), 'formats')
  const pdfDir = join(generated, 'pdf')
  const epubDir = join(generated, 'epub')
  execFileSync('python3', [join(fixtures, 'gen_pdf.py'), pdfDir])
  execFileSync('python3', [join(fixtures, 'gen_epub.py'), epubDir])
  await mkdir(join(root, 'PDF'))
  await mkdir(join(root, 'EPUB'))
  await copyFile(join(pdfDir, 'Pages.pdf'), join(root, 'PDF/Pages.pdf'))
  for (const name of ['Fixed', 'Images', 'Nav']) {
    await copyFile(join(epubDir, name + '.epub'), join(root, 'EPUB', name + '.epub'))
  }
  execFileSync('python3', [join(fixtures, 'gen_rar.py'), join(root, 'RAR.cbr'), '--version', '4'])
  await call('/api/v1/libraries', 'POST', { name: '阅读测试', root })
  const load = () => call('/api/v1/books?size=40&media_status=READY')
  await expect.poll(async () => {
    const { content } = await load()
    return content.map((row: { name: string; metadata: { title: string } }) => [row.name, row.metadata.title]).flat()
  }, { timeout: 20_000 }).toEqual(expect.arrayContaining(['潮汐手札', '远海回声', 'Pages', 'Fixed', 'Images', 'Nav', 'RAR', ...(onePage ? ['只有一页'] : [])]))
  const { content } = await load()
  const by = (name: string) => content.find((row: { name: string; metadata: { title: string } }) => row.name === name || row.metadata.title === name)
  const first = by('潮汐手札')
  const second = by('远海回声')
  const alternate = by('灯塔来信')
  await call('/api/v1/books/' + first.id + '/read-progress', 'PATCH', { page: 3 })
  const list = await call('/api/v1/readlists', 'POST', { name: '合成阅读顺序', ordered: true, bookIds: [first.id, alternate.id, second.id] })
  return { first, alternate, list, single: by('只有一页'), pdf: by('Pages'), fixed: by('Fixed'), images: by('Images'), epub: by('Nav'), rar: by('RAR'), call }
}

test('漫画阅读器用真后端保存进度，翻页与切换版式', async ({ page, server, request }, info) => {
  test.setTimeout(100_000)
  page.setDefaultTimeout(8_000)
  const { first, alternate, list, pdf, fixed, images, epub, rar, call } = await seed(request, server)
  const errors: string[] = []
  const fixedResourceUrl = server.url + '/api/v1/books/' + fixed.id + '/resource/OPS/'
  page.on('pageerror', error => errors.push(error.message))
  page.on('console', message => {
    if (message.type() !== 'error') return
    const text = message.text()
    const url = message.location().url
    if (/\b503\b/.test(text) && /\/api\/ext\//.test(url)) return
    // Chromium can report scripts blocked by the deliberately sandboxed EPUB frame.
    const blockedFrame = ['one.xhtml', 'two.xhtml'].some(file => text ===
      `Blocked script execution in '${fixedResourceUrl}${file}' because the document's frame is sandboxed and the 'allow-scripts' permission is not set.`)
    if (blockedFrame) return
    errors.push(text + ' ' + url)
  })
  const open = (id: string, query = '') => page.goto(server.url + '/books/' + id + '/read' + query)
  const stage = page.locator('.comic-reader')
  const go = (name: string) => page.getByRole('button', { name, exact: true }).click()
  const at = (n: number) => expect(stage).toHaveAttribute('data-current', String(n))
  const visiblePages = page.locator('.reader-image:not(.reader-preload)')
  const decoded = (n: number) => expect(visiblePages.locator('img').and(page.locator(`[data-page="${n}"][data-state="ready"] img`))).toBeVisible()
  async function setting(label: string, value: string) {
    await go('阅读设置')
    const saving = page.waitForResponse(res => res.url().endsWith('/preferences') && res.request().method() === 'PATCH')
    await page.getByRole('combobox', { name: label, exact: true }).selectOption(value)
    expect((await saving).ok()).toBe(true)
    await go('关闭')
  }
  async function shot(name: string) {
    if (process.env.M6_3_CAPTURE !== '1') return
    const shots = join(repo, 'docs/progress/shots/m6-3')
    await mkdir(shots, { recursive: true })
    await page.evaluate(() => document.fonts.ready.then(() => undefined))
    await page.screenshot({ path: join(shots, info.project.name + '-' + name + '.jpg'), type: 'jpeg', quality: 80, animations: 'disabled' })
  }

  await page.goto(server.url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await go('登录')
  await expect(page).toHaveURL(server.url + '/')
  await page.goto(server.url + '/books/' + first.id)
  await page.getByRole('link', { name: '接着读', exact: true }).click()
  await at(3)
  await decoded(3)
  await shot('mast')
  await go('下一页')
  await at(4)
  const bookPath = '/api/v1/books/' + first.id
  await expect.poll(async () => (await call(bookPath)).readProgress.page).toBe(4)
  await expect.poll(async () => (await call(bookPath + '/progression')).locator.locations.position).toBe(4)
  await page.reload()
  await at(4)
  await go('退出阅读器')
  await expect(page).toHaveURL(server.url + '/books/' + first.id)
  const sessions = '/api/rr/v1/books/' + first.id + '/read-sessions'
  await expect.poll(async () => {
    const result = await call(sessions)
    return result.length >= 2 && result.every((item: { endedAt: string | null }) => item.endedAt)
  }).toBe(true)

  const beforePrivate = (await call(sessions)).length
  await open(first.id, '?page=2&incognito=true')
  await at(2)
  await go('下一页')
  await at(3)
  await expect.poll(async () => (await call(bookPath)).readProgress.page).toBe(4)
  expect((await call(sessions)).length).toBe(beforePrivate)
  await setting('分页版式', 'spread')
  await go('首页')
  await go('下一页')
  await decoded(2)
  await expect(visiblePages).toHaveCount(1)
  await go('下一页')
  await decoded(3)
  const viewport = page.viewportSize()!
  if (viewport.height > viewport.width) {
    await expect(visiblePages).toHaveCount(1)
    await expect(visiblePages.and(page.locator('[data-page="4"]'))).toHaveCount(0)
  } else {
    await decoded(4)
    await expect(visiblePages).toHaveCount(2)
  }
  await shot('spread')
  await setting('分页版式', 'single')
  await setting('阅读方向', 'rtl')
  await page.keyboard.press('ArrowLeft')
  await at(4)
  await page.keyboard.press('ArrowRight')
  await at(3)
  await page.keyboard.press('m')
  await expect(page.locator('.reader-hairline')).toHaveCSS('height', '2px')
  await shot('hidden')
  await page.keyboard.press('m')
  for (const skin of ['spine', 'dial', 'mast']) {
    await setting('阅读器外观', skin)
    await page.reload()
    await expect(stage).toHaveAttribute('data-skin', skin)
    await decoded(3)
    await shot(skin)
  }

  await setting('阅读方向', 'strip')
  await expect(page.locator('.reader-strip')).toBeVisible()
  await decoded(3)
  await shot('strip')
  await go('下一页')
  await at(4)
  await go('阅读设置')
  await shot('settings')
  await go('关闭')
  await setting('阅读方向', 'ltr')
  await go('收藏此页')
  await expect(page.getByRole('button', { name: '取消收藏此页' })).toBeVisible()
  await page.goto(server.url)
  await expect(page.locator(`.pool a[href="/books/${first.id}?page=4"]`)).toBeVisible()
  await page.goto(server.url + '/readlists/' + list.id)
  await page.getByRole('link', { name: /从第 1 本接着读/ }).click()
  await page.getByRole('link', { name: '接着读', exact: true }).click()
  await expect(page).toHaveURL(/context=readlist:/)
  await go('末页')
  await go('下一页')
  await expect(page.getByText('再按一次确认进入下一本')).toBeVisible()
  await go('下一页')
  await expect(page).toHaveURL(new RegExp('/books/' + alternate.id + '/read'))
  await go('退出阅读器')
  await expect(page).toHaveURL(new RegExp('/books/' + first.id))

  await test.step('PDF 首页首次出图并翻到第 2 页', async () => {
    const pdfPages = '/api/v1/books/' + pdf.id + '/pages/'
    const responses = new Map<string, Response>()
    function pdfImagePath(response: Response) {
      const { origin, pathname } = new URL(response.url())
      if (origin === server.url && pathname.startsWith(pdfPages) && response.request().resourceType() === 'fetch') {
        return pathname
      }
    }
    function capturePdfResponse(response: Response) {
      const path = pdfImagePath(response)
      if (path) responses.set(path, response)
    }
    async function pdfDecoded(n: number) {
      // PDF rasterization has its own budget; keep the usual visibility assertion after the response.
      const path = pdfPages + n
      const response = responses.get(path) ?? await page.waitForResponse(
        response => pdfImagePath(response) === path, { timeout: 30_000 },
      )
      expect(response.status(), `PDF 第 ${n} 页的图片响应`).toBe(200)
      expect(await response.finished()).toBeNull()
      await decoded(n)
    }
    // The second page can finish preloading before the next-page button is clicked.
    page.on('response', capturePdfResponse)
    try {
      await open(pdf.id, '?page=1')
      await pdfDecoded(1)
      await go('下一页')
      await pdfDecoded(2)
    } finally {
      page.off('response', capturePdfResponse)
    }
  })
  await expect.poll(async () => (await call('/api/v1/books/' + pdf.id + '/progression'))?.locator.locations?.position).toBe(2)
  await go('⋯ 管理')
  const pdfDownload = page.waitForEvent('download')
  await go('下载当前页')
  expect((await pdfDownload).suggestedFilename()).toBe(`${pdf.metadata.title || pdf.name} - p002.pdf`)
  await open(rar.id, '?page=1')
  await decoded(1)
  await go('下一页')
  await decoded(2)
  await go('⋯ 管理')
  const rarDownload = page.waitForEvent('download')
  await go('下载当前页')
  expect((await rarDownload).suggestedFilename()).toBe(`${rar.metadata.title || rar.name} - p002.png`)
  await open(images.id, '?page=1')
  await decoded(1)
  await go('下一页')
  await decoded(2)
  await open(fixed.id, '?page=1')
  await expect(page.frameLocator('iframe').getByText(/Synthetic chapter text/)).toBeVisible()
  await go('下一页')
  await expect(page.frameLocator('iframe').getByText('Second short chapter.')).toBeVisible()
  await expect.poll(async () => (await call('/api/v1/books/' + fixed.id + '/progression'))?.locator.href).toBe('OPS/two.xhtml')
  await open(epub.id)
  await expect(page).toHaveURL(/\/read\/epub$/)
  await go('退出阅读器')
  await expect(page).toHaveURL(server.url + '/books/' + epub.id)

  await open(first.id, '?page=4&incognito=true')
  await at(4)
  await decoded(4)
  const pageRequests: string[] = []
  page.on('request', req => {
    if (new URL(req.url()).pathname.endsWith('/pages/4') || new URL(req.url()).pathname.endsWith('/pages/5')) pageRequests.push(req.url())
  })
  await expect(page.locator('[data-page="5"]')).toHaveAttribute('data-state', 'ready')
  pageRequests.length = 0
  const times = await page.evaluate(async () => {
    const stage = document.querySelector('.comic-reader')!
    const values: number[] = []
    for (let i = 0; i < 20; i++) {
      const target = i % 2 ? 4 : 5
      const view = () => stage.querySelector(`[data-page="${target}"][data-state="ready"]`)
      for (let frame = 0; !view() && frame < 240; frame++) await new Promise(requestAnimationFrame)
      const preloaded = view()
      if (!preloaded?.classList.contains('reader-preload')) throw new Error('Missing decoded preload')
      const start = performance.now()
      document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key: i % 2 ? 'ArrowLeft' : 'ArrowRight', bubbles: true }))
      const before = values.length
      for (let frame = 0; frame < 120; frame++) {
        await new Promise(requestAnimationFrame)
        if (view() === preloaded && !preloaded.classList.contains('reader-preload') && preloaded.getBoundingClientRect().width > 0) {
          values.push(performance.now() - start)
          break
        }
      }
      if (values.length === before) throw new Error('Preloaded page did not render: ' + target)
    }
    return values
  })
  expect(pageRequests).toEqual([])
  expect(times).toHaveLength(20)
  const sorted = times.sort((a, b) => a - b)
  console.log(`M6-3 ${info.project.name} p50=${sorted[9].toFixed(1)}ms p95=${sorted[18].toFixed(1)}ms`)
  await go('缩略图')
  await page.getByRole('combobox', { name: '每页缩略图数量' }).selectOption('6')
  await page.getByRole('dialog').getByRole('button', { name: '下一页', exact: true }).click()
  await go('第 8 页')
  await at(8)
  await go('快捷键')
  await expect(page.getByRole('dialog')).toContainText('Home / End')
  await go('关闭')
  await call('/api/v1/series/' + first.seriesId + '/metadata', 'PATCH', { readingDirection: 'RIGHT_TO_LEFT', readingDirectionLock: true })
  await open(first.id, '?page=3&incognito=true')
  await expect(stage).toHaveAttribute('data-direction', 'rtl')
  await go('阅读设置')
  const direction = page.getByRole('combobox', { name: '阅读方向' })
  await expect(direction).toBeEnabled()
  await expect(direction).toHaveValue('rtl')
  await direction.selectOption('vertical')
  await expect(stage).toHaveAttribute('data-direction', 'vertical')
  expect(errors).toEqual([])
})

test('漫画页图忙时等待重试，耗尽后可以手动恢复', async ({ page, request, server }) => {
  const { first } = await seed(request, server)
  await page.goto(server.url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(server.url + '/')

  const attempts: number[] = []
  let busy = true
  await page.route('**/api/v1/books/' + first.id + '/pages/3?*', async route => {
    attempts.push(Date.now())
    if (busy) await route.fulfill({ status: 503, headers: { 'Retry-After': '1' } })
    else await route.continue()
  })
  await page.goto(server.url + '/books/' + first.id + '/read?page=3')
  const current = page.locator('.reader-image[data-page="3"]')
  await expect.poll(() => attempts.length).toBe(1)
  await expect(current.getByRole('status')).toBeVisible()
  const retry = current.getByRole('button', { name: /重试/ })
  await expect(retry).toBeVisible({ timeout: 10_000 })
  expect(attempts).toHaveLength(4)
  for (let i = 1; i < attempts.length; i++) expect(attempts[i]! - attempts[i - 1]!).toBeGreaterThanOrEqual(950)
  busy = false
  await retry.click()
  await expect(current).toHaveAttribute('data-state', 'ready')
  expect(attempts).toHaveLength(5)
})

async function signInS4(page: Page, url: string) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
}

test('S4 §5 漫画辅助请求失败仍出页图，书籍或页清单失败进入错误页', async ({ page, server, request }) => {
  test.setTimeout(100_000)
  const { first, list } = await seed(request, server)
  await signInS4(page, server.url)
  const bookPath = '/api/v1/books/' + first.id
  const seriesPath = '/api/v1/series/' + first.seriesId
  const stage = page.locator('.comic-reader')

  const cases = [
    { path: '/api/rr/v1/preferences', optional: true },
    { path: seriesPath, optional: true },
    { path: seriesPath + '/books', optional: true },
    { path: '/api/rr/v1/books/' + first.id + '/pinned-pages', optional: true },
    { path: bookPath + '/progression', optional: true },
    { path: '/api/v1/readlists/' + list.id, optional: true, inList: true },
    { path: bookPath, optional: false },
    { path: bookPath + '/pages', optional: false },
  ]

  for (const { path, optional, inList } of cases) {
    await test.step(path, async () => {
      const matches = (url: URL) => url.pathname === path
      await page.route(matches, route => route.fulfill({
        status: 503, json: { status: 503, message: '合成接口故障' },
      }))
      const fault = page.waitForResponse(response => matches(new URL(response.url())) && response.status() === 503)
      const suffix = inList ? '&context=' + encodeURIComponent('readlist:' + list.id) : ''
      await page.goto(server.url + '/books/' + first.id + '/read?page=3' + suffix)
      await fault
      if (optional) {
        await expect(stage).toHaveAttribute('data-current', '3')
        await expect(stage.locator('.reader-image[data-page="3"][data-state="ready"] img')).toBeVisible()
        await expect(stage.getByRole('alert')).toHaveCount(0)
        await page.keyboard.press('ArrowRight')
        await expect(stage).toHaveAttribute('data-current', '4')
      } else {
        await expect(stage.getByRole('alert')).toBeVisible()
        await expect(stage.getByRole('button', { name: '重试', exact: true })).toBeVisible()
        await expect(stage.locator('.reader-stage')).toHaveCount(0)
      }
      await page.unroute(matches)
    })
  }
})

test('S4 §5 漫画输入页码回车，Space 和 Enter 开关栏且帮助一致', async ({ page, server, request }) => {
  const { first } = await seed(request, server)
  await signInS4(page, server.url)
  await page.goto(server.url + '/books/' + first.id + '/read?page=3')
  const stage = page.locator('.comic-reader')
  const chrome = page.locator('.reader-header')
  await expect(stage).toHaveAttribute('data-current', '3')
  await expect(chrome).toBeVisible()

  for (const key of ['Space', 'Enter'] as const) {
    await page.keyboard.press(key)
    await expect(chrome).toBeHidden()
    await expect(stage).toHaveAttribute('data-current', '3')
    await page.keyboard.press(key)
    await expect(chrome).toBeVisible()
  }

  await page.getByRole('button', { name: '跳到页码', exact: true }).click()
  const pageNumber = page.getByLabel('页码', { exact: true })
  await expect(pageNumber).toBeFocused()
  await pageNumber.fill('7')
  await pageNumber.press('Enter')
  await expect(stage).toHaveAttribute('data-current', '7')
  await expect(chrome).toBeVisible()
  const ruler = page.getByRole('slider', { name: '阅读位置' })
  await ruler.evaluate((input: HTMLInputElement) => {
    input.value = '9'
    input.dispatchEvent(new Event('input', { bubbles: true }))
  })
  await expect(page.locator('.reader-cursor b')).toHaveText('009')
  await expect(stage).toHaveAttribute('data-current', '7')
  await ruler.dispatchEvent('change')
  await expect(stage).toHaveAttribute('data-current', '9')
  await page.keyboard.press('ArrowLeft')
  await page.keyboard.press('ArrowLeft')
  await page.getByRole('button', { name: '快捷键', exact: true }).click()
  const help = page.getByRole('dialog', { name: '快捷键', exact: true })
  await expect(help).toContainText(/Space|空格/)
  await expect(help).toContainText(/Enter|回车/)
  await expect(help).toContainText(/方向键.*翻页/)
  await help.getByRole('button', { name: '关闭', exact: true }).click()
  await page.keyboard.press('ArrowRight')
  await expect(stage).toHaveAttribute('data-current', '8')
})

test('漫画首屏进度、关页抢发与重新打开', async ({ page, server, request }) => {
  const { first, single, call } = await seed(request, server, true)
  const path = `/api/v1/books/${first.id}`
  const readerUrl = server.url + `/books/${first.id}/read`
  await call(path + '/read-progress', 'DELETE')
  await signInS4(page, server.url)

  const imageGate = Promise.withResolvers<void>()
  const imagePath = `**${path}/pages/1?*`
  await page.route(imagePath, async route => { await imageGate.promise; await route.continue() })
  try {
    await page.goto(readerUrl)
    await expect(page.locator('.reader-image[data-page="1"]')).toHaveAttribute('data-state', 'loading')
    expect((await call(path)).readProgress).toBeNull()
  } finally {
    imageGate.resolve()
  }
  await expect.poll(async () => (await call(path)).readProgress?.page).toBe(1)
  await page.unroute(imagePath)

  const oldWriteGate = Promise.withResolvers<void>()
  const oldWriteStarted = Promise.withResolvers<void>()
  const writes: number[] = []
  const progressionPath = `**${path}/progression`
  await page.route(progressionPath, async route => {
    if (route.request().method() === 'PUT') {
      const number = route.request().postDataJSON().locator.locations.position
      writes.push(number)
      if (number === 2) { oldWriteStarted.resolve(); await oldWriteGate.promise }
    }
    await route.continue()
  })
  try {
    await page.keyboard.press('ArrowRight')
    await oldWriteStarted.promise
    await page.keyboard.press('ArrowRight')
    await page.evaluate(() => {
      window.dispatchEvent(new PageTransitionEvent('pagehide'))
      window.dispatchEvent(new PageTransitionEvent('pagehide'))
    })
    await expect.poll(async () => (await call(path)).readProgress?.page).toBe(3)
    expect(writes).toEqual([2, 3])
  } finally {
    oldWriteGate.resolve()
  }
  await page.unrouteAll({ behavior: 'wait' })
  expect((await call(path)).readProgress.page).toBe(3)

  const account = await call('/api/v2/users/me')
  const saved = await call(path + '/progression')
  const key = pendingProgressKey(account.id, first.id)
  const pending = {
    modified: new Date(Math.max(Date.now(), Date.parse(saved.modified)) + 1).toISOString(),
    locator: { href: '05.png', type: 'image/png', locations: { position: 5, totalProgression: 5 / 16 } },
  }
  await page.evaluate(({ key, pending }) => localStorage.setItem(key, JSON.stringify(pending)), { key, pending })
  await page.goto(server.url + '/books/' + first.id)
  await page.getByRole('link', { name: '接着读', exact: true }).click()
  await expect(page.locator('.comic-reader')).toHaveAttribute('data-current', '5')
  await expect.poll(async () => (await call(path)).readProgress.page).toBe(5)
  await expect.poll(() => page.evaluate(key => localStorage.getItem(key), key)).toBeNull()
  await page.goto(server.url + '/books/' + first.id)
  await page.getByRole('link', { name: '从头读', exact: true }).click()
  await expect(page.locator('.reader-image[data-page="1"]')).toHaveAttribute('data-state', 'ready')
  await page.getByRole('button', { name: '退出阅读器', exact: true }).click()
  expect((await call(path)).readProgress.page).toBe(5)

  await call(path + '/read-progress', 'PATCH', { completed: true })
  await page.goto(readerUrl)
  await expect(page.locator('.reader-image[data-page="1"]')).toHaveAttribute('data-state', 'ready')
  await page.getByRole('button', { name: '退出阅读器', exact: true }).click()
  expect((await call(path)).readProgress).toMatchObject({ page: 16, completed: true })

  await page.goto(server.url + `/books/${single.id}/read`)
  await expect.poll(async () => (await call(`/api/v1/books/${single.id}`)).readProgress).toMatchObject({ page: 1, completed: true })

  await call(path + '/read-progress', 'DELETE')
  await call('/api/rr/v1/preferences', 'PATCH', { comicReader: { layout: 'noCover' } })
  await page.goto(readerUrl + '?page=3')
  const portrait = page.viewportSize()!.height > page.viewportSize()!.width
  await expect(page.locator('.reader-image:not(.reader-preload)[data-state="ready"]')).toHaveCount(portrait ? 1 : 2)
  await expect.poll(async () => (await call(path)).readProgress?.page).toBe(portrait ? 3 : 4)
})

test('S4 §5 手机触摸拖页跟手、边缘有阻尼并回弹，减弱动态时仍能翻页', async ({ page, server, request, context }, info) => {
  test.skip(!info.project.use.hasTouch, '仅触屏项目')
  const { first, alternate, list } = await seed(request, server)
  await signInS4(page, server.url)
  const stage = page.locator('.comic-reader')
  const surface = page.locator('.reader-stage')
  const cdp = await context.newCDPSession(page)
  const { width, height } = page.viewportSize()!
  const x = Math.floor(width / 2)
  const y = Math.floor(height / 2)
  const distance = Math.floor(width / 4)
  const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd', at = x) =>
    cdp.send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' ? [] : [{ x: at, y }] })

  async function open(number: number) {
    await page.goto(server.url + '/books/' + first.id + '/read?page=' + number)
    await expect(stage).toHaveAttribute('data-current', String(number))
    const img = surface.locator(`.reader-image[data-page="${number}"][data-state="ready"] img`)
    await expect(img).toBeVisible()
    return img
  }

  const edge = await open(1)
  const edgeX = (await edge.boundingBox())!.x
  await touch('touchStart')
  await touch('touchMove', x + distance)
  const offset = (await edge.boundingBox())!.x - edgeX
  expect(offset).toBeGreaterThan(1)
  expect(offset).toBeLessThan(distance)
  await touch('touchEnd')
  await expect.poll(async () => Math.abs((await edge.boundingBox())!.x - edgeX)).toBeLessThan(1)
  await expect(stage).toHaveAttribute('data-current', '1')

  const middle = await open(3)
  const middleX = (await middle.boundingBox())!.x
  await touch('touchStart')
  // 刻意慢拖。距离足够时仍应翻页。
  await page.waitForTimeout(350)
  await touch('touchMove', x - distance)
  await expect(stage).toHaveAttribute('data-current', '3')
  expect(middleX - (await middle.boundingBox())!.x).toBeGreaterThan(offset)
  await touch('touchEnd')
  await expect(stage).toHaveAttribute('data-current', '4')

  const short = 40
  const next = await open(4)
  const nextX = (await next.boundingBox())!.x
  await touch('touchStart')
  await page.waitForTimeout(260)
  await touch('touchMove', x - short)
  await touch('touchEnd')
  await expect.poll(async () => Math.abs((await next.boundingBox())!.x - nextX)).toBeLessThan(1)
  await expect(stage).toHaveAttribute('data-current', '4')

  // 同样的短距离快速划动，当前页应改变。
  await touch('touchStart')
  await touch('touchMove', x - short)
  await touch('touchEnd')
  await expect(stage).toHaveAttribute('data-current', '5')

  await page.emulateMedia({ reducedMotion: 'reduce' })
  const reduced = await open(3)
  const reducedX = (await reduced.boundingBox())!.x
  await touch('touchStart')
  await touch('touchMove', x - distance)
  expect(Math.abs((await reduced.boundingBox())!.x - reducedX)).toBeLessThan(1)
  await touch('touchEnd')
  await expect(stage).toHaveAttribute('data-current', '4')

  await page.goto(server.url + `/book/${first.id}/read?page=16&context=READLIST&contextId=${list.id}`)
  await expect(stage).toHaveAttribute('data-current', '16')
  await expect(page.locator('.reader-title')).toContainText('合成阅读顺序')
  for (let attempt = 0; attempt < 2; attempt++) {
    await touch('touchStart')
    await touch('touchMove', x - distance)
    await touch('touchEnd')
    if (attempt === 0) await expect(page.getByText('再按一次确认进入下一本')).toBeVisible()
  }
  await expect(page).toHaveURL(new RegExp(`/books/${alternate.id}/read\\?.*context=readlist:${list.id}`))
})

test('S4 §7 选 PDF 后由服务端过滤，列表与计数均为一本', async ({ page, server, request }) => {
  const { first, pdf, call } = await seed(request, server)
  const { libraryId } = await call('/api/v1/books/' + first.id)
  await signInS4(page, server.url)
  await page.goto(server.url + '/libraries/' + libraryId + '/books')
  await expect(page.locator('.books .bk-cell')).toHaveCount(9)

  await page.getByRole('button', { name: '筛选', exact: true }).click()
  const drawer = page.getByRole('complementary', { name: '筛选', exact: true })
  const [response] = await Promise.all([
    page.waitForResponse(response => {
      const url = new URL(response.url())
      const request = response.request()
      const body = request.postData() ?? ''
      return url.pathname === '/api/v1/books/list' && request.method() === 'POST'
        && !url.searchParams.has('wall_feed')
        && body.includes('"format"') && body.includes('"PDF"')
    }),
    drawer.getByRole('button', { name: /^PDF(?:\s|$)/ }).click(),
  ])
  expect(response.ok()).toBe(true)
  expect(await response.json()).toMatchObject({ totalElements: 1, totalPages: 1, content: [{ id: pdf.id }] })
  await expect(page.locator('.shelf-heading .meta')).toHaveText('1 本')
  await expect(page.locator('.books .bk-cell')).toHaveCount(1)
  await expect(page.locator(`a.bk-link[href="/books/${pdf.id}"]`)).toBeVisible()
})
