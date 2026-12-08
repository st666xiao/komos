import { expect, type APIRequestContext, type Page, type TestInfo } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { pendingProgressKey } from '../src/lib/reader-progress'
import { repo, test } from './server'

const email = 'epub-fixture@example.test'
const password = 'Fixture-only-password-42'

async function seed(request: APIRequestContext, server: { url: string; shelf: string }, s4Navigation = false) {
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

  const root = join(dirname(server.shelf), 'epub-books')
  execFileSync('python3', [join(repo, 'web/e2e/generate-epub.py'), root, ...(s4Navigation ? ['--s4-navigation'] : [])])
  await call('/api/v1/libraries', 'POST', { name: 'EPUB 测试书库', root })
  const load = () => call('/api/v1/books?size=20&media_status=READY')
  await expect.poll(async () => {
    const { content } = await load()
    return content.map((row: { name: string; metadata: { title: string } }) => row.metadata.title || row.name)
  }, { timeout: 20_000 }).toEqual(expect.arrayContaining(['灯塔与船票', '山海札记']))
  const { content } = await load()
  const byTitle = (title: string) => content.find((row: { name: string; metadata: { title: string } }) => (row.metadata.title || row.name) === title)
  return { lighthouse: byTitle('灯塔与船票'), verticalBook: byTitle('山海札记'), call }
}

const activeIframe = '.epub-stage iframe:not([aria-hidden="true"])'

function activeFrame(page: Page) {
  return page.frameLocator(activeIframe).first()
}

const expectLayout = expect.configure({ soft: true, timeout: 2_000 })

async function expectFrameBetweenBars(page: Page, orientation: string) {
  await expectLayout.poll(() => page.locator(activeIframe).first().evaluate(iframe => {
    const { top, bottom } = iframe.getBoundingClientRect()
    const mast = document.querySelector('.epub-mast')!.getBoundingClientRect()
    const ruler = document.querySelector('.epub-ruler')!.getBoundingClientRect()
    return Math.max(Math.abs(mast.bottom - top), Math.abs(bottom - ruler.top))
  }), orientation + '的正文应完整位于刊头与标尺之间').toBeLessThanOrEqual(1)
}

async function expectReaderTheme(page: Page, dark: boolean) {
  await expectLayout.poll(() => page.locator(activeIframe).first().evaluate(element => {
    const iframe = element as HTMLIFrameElement
    const mast = getComputedStyle(document.querySelector('.epub-mast')!).backgroundColor
    const ruler = getComputedStyle(document.querySelector('.epub-ruler')!).backgroundColor
    const body = iframe.contentWindow!.getComputedStyle(iframe.contentDocument!.documentElement).backgroundColor
    const [red, green, blue] = body.match(/[\d.]+/g)!.map(Number)
    const brightness = 0.2126 * red + 0.7152 * green + 0.0722 * blue
    return { sameBackground: mast === body && ruler === body, dark: brightness < 128 }
  }), '刊头、标尺与正文应使用同一主题底色').toEqual({ sameBackground: true, dark })
}

async function expectHorizontalColumns(page: Page, columns: number) {
  const layout = () => page.locator(activeIframe).first().evaluate(element => {
    const iframe = element as HTMLIFrameElement
    const doc = iframe.contentDocument!
    const win = iframe.contentWindow!
    const count = Number(win.getComputedStyle(doc.documentElement).columnCount)
    const zoom = Number(win.getComputedStyle(doc.body).zoom)
    const range = doc.createRange()
    const lineLengths = Array.from(doc.querySelectorAll('p')).flatMap(paragraph => {
      range.selectNodeContents(paragraph)
      const glyphWidth = parseFloat(win.getComputedStyle(paragraph).fontSize) * zoom
      return Array.from(range.getClientRects(), line => line.width / glyphWidth)
    })
    return { count, longestLine: Math.max(0, ...lineLengths) }
  })
  await expectLayout.poll(async () => (await layout()).count, '横排的实际分栏').toBe(columns)
  await expectLayout.poll(async () => {
    const { longestLine } = await layout()
    return longestLine > 0 ? longestLine : Infinity
  }, '横排最长一行折算的汉字数').toBeLessThanOrEqual(41)
}

async function expectVerticalTextWithinFrame(page: Page) {
  await expectLayout.poll(() => page.locator(activeIframe).first().evaluate(element => {
    const iframe = element as HTMLIFrameElement
    const doc = iframe.contentDocument!
    const { innerWidth, innerHeight } = iframe.contentWindow!
    const range = doc.createRange()
    const visibleColumns = Array.from(doc.querySelectorAll('p')).flatMap(paragraph => {
      range.selectNodeContents(paragraph)
      return Array.from(range.getClientRects()).filter(rect => rect.right > 0 && rect.left < innerWidth)
    })
    return visibleColumns.length > 0 && visibleColumns.every(rect => rect.top >= 1 && rect.bottom <= innerHeight - 1)
  }), '竖排可见列首尾的文字都在 iframe 内').toBe(true)
}

async function selectQuoteInIframe(page: Page, text: string) {
  const frame = await activeFrame(page)
  await expect(frame.getByText(text).first()).toBeVisible()
  await page.locator('.epub-stage iframe:not([aria-hidden="true"])').first().evaluate((iframe, targetText) => {
    const el = iframe as HTMLIFrameElement
    const doc = el.contentDocument!
    const win = el.contentWindow!
    const walker = doc.createTreeWalker(doc.body, NodeFilter.SHOW_TEXT)
    let node: Node | null
    while ((node = walker.nextNode())) {
      const value = node.textContent ?? ''
      const index = value.indexOf(targetText)
      if (index >= 0) {
        const range = doc.createRange()
        range.setStart(node, index)
        range.setEnd(node, index + targetText.length)
        const sel = win.getSelection()!
        sel.removeAllRanges()
        sel.addRange(range)
        doc.dispatchEvent(new Event('selectionchange'))
        const rect = range.getBoundingClientRect()
        const targetEl = node.parentElement ?? doc.body
        targetEl.dispatchEvent(new win.PointerEvent('pointerup', {
          bubbles: true,
          isPrimary: true,
          pointerType: 'mouse',
          clientX: rect.left + 8,
          clientY: rect.top + 8,
        }))
        return
      }
    }
    throw new Error('Text not found in iframe: ' + targetText)
  }, text)
}

test('可重排 EPUB 阅读器支持翻页、目录、书签划线、搜索、主题字体、竖排只滚动与离线补写', async ({ page, context, server, request }, info: TestInfo) => {
  test.setTimeout(120_000)
  page.setDefaultTimeout(10_000)
  const { lighthouse, verticalBook, call } = await seed(request, server)
  const errors: string[] = []
  const warnings = new Set<string>()
  let allowOfflineFailure = false
  page.on('pageerror', error => errors.push(error.message))
  page.on('console', message => {
    if (message.type() === 'warning') {
      warnings.add(message.text())
    }
    if (message.type() === 'error') {
      const text = message.text()
      const loc = message.location().url
      if (/\b503\b/.test(text) && /\/api\/ext\//.test(loc)) return
      if (allowOfflineFailure && /ERR_INTERNET_DISCONNECTED|Failed to load resource|apiNetwork/.test(text)) return
      errors.push(text + ' ' + loc)
    }
  })

  async function shot(name: string) {
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    if (process.env.M6_4_CAPTURE !== '1') return
    if (info.project.name.startsWith('1024x768-') && ['toc', 'bm', 'sr'].includes(name)) return
    const shots = join(repo, 'docs/progress/shots/m6-4')
    await mkdir(shots, { recursive: true })
    await page.evaluate(() => document.fonts.ready.then(() => undefined))
    await page.screenshot({ path: join(shots, info.project.name + '-' + name + '.jpg'), type: 'jpeg', quality: 80, animations: 'disabled' })
  }

  const go = (name: string) => page.getByRole('button', { name, exact: true }).click()
  const stage = page.locator('.epub-reader')

  // 1. 从单本页「开始阅读」进入可重排 EPUB
  await page.goto(server.url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await go('登录')
  await expect(page).toHaveURL(server.url + '/')

  await page.goto(server.url + '/books/' + lighthouse.id)
  await page.getByRole('link', { name: '开始阅读', exact: true }).click()
  await expect(page).toHaveURL(new RegExp('/books/' + lighthouse.id + '/read/epub'))
  await expect(stage).toHaveAttribute('data-ready', 'true')
  await expect((await activeFrame(page)).getByText(/港口规定晚上六点/).first()).toBeVisible()
  const dark = info.project.name.endsWith('-dark')
  await expect(page.locator('html')).toHaveAttribute('data-theme', dark ? 'ink' : 'paper')
  await expectReaderTheme(page, dark)
  await expectFrameBetweenBars(page, '横排')
  if (info.project.name.startsWith('1440x900-')) await expectHorizontalColumns(page, 2)
  await shot('body')

  // 2. 翻页后保存 R2 locator，刷新后回到同一位置
  await go('下一页')
  await expect.poll(async () => (await call('/api/v1/books/' + lighthouse.id + '/progression'))?.locator.locations.progression ?? 0).toBeGreaterThan(0)
  const savedAfterTurn = await call('/api/v1/books/' + lighthouse.id + '/progression')
  await page.reload()
  await expect(stage).toHaveAttribute('data-ready', 'true')
  await expect.poll(async () => Number(await stage.getAttribute('data-position'))).toBe(savedAfterTurn.locator.locations.position)
  expect(await stage.getAttribute('data-href')).toBe(savedAfterTurn.locator.href)

  // 3. 无痕阅读不写进度与会话
  const sessionsUrl = '/api/rr/v1/books/' + lighthouse.id + '/read-sessions'
  const sessionsBefore = (await call(sessionsUrl)).length
  await page.goto(server.url + '/books/' + lighthouse.id + '/read/epub?incognito=true')
  await expect(stage).toHaveAttribute('data-ready', 'true')
  await expect(page.getByText('无痕阅读')).toBeVisible()
  await go('下一页')
  const afterIncognito = await call('/api/v1/books/' + lighthouse.id + '/progression')
  expect(afterIncognito.locator.href).toBe(savedAfterTurn.locator.href)
  expect(afterIncognito.locator.locations.progression).toBe(savedAfterTurn.locator.locations.progression)
  expect((await call(sessionsUrl)).length).toBe(sessionsBefore)

  // 回到普通模式继续
  await page.goto(server.url + '/books/' + lighthouse.id + '/read/epub')
  await expect(stage).toHaveAttribute('data-ready', 'true')

  // 4. 目录跳转（多级目录跳到第一章与第三章子节）
  await go('目录')
  await expect(page.locator('.epub-drawer')).toBeVisible()
  await shot('toc')
  await page.locator('.epub-toc').getByRole('link', { name: /第一章 · 防波堤/ }).click()
  await expect.poll(async () => await stage.getAttribute('data-href')).toBe('OPS/ch1.xhtml')
  await expect((await activeFrame(page)).getByText('所谓值班，其实就是替一座城市记住它自己还醒着。')).toBeVisible()

  // 5. 加书签与划线（带笔记），刷新后还在，能删除
  await page.getByRole('button', { name: '书签', exact: true }).click()
  await expect(page.locator('.epub-drawer')).toBeVisible()
  await go('添加当前位置书签')
  await go('关闭')
  await selectQuoteInIframe(page, '所谓值班，其实就是替一座城市记住它自己还醒着。')
  await expect(page.locator('.epub-selbar')).toBeVisible()
  await shot('selbar')
  const created = page.waitForResponse(res => res.url().endsWith('/annotations') && res.request().method() === 'POST')
  await page.locator('.epub-selbar').getByRole('button', { name: '红' }).click()
  expect((await created).status()).toBe(201)
  await page.getByRole('button', { name: '书签', exact: true }).click()
  await expect(page.locator('.epub-bml')).toContainText('所谓值班')
  await expect(page.locator('.epub-toast')).toBeHidden()
  await shot('bm')

  await page.reload()
  await expect(stage).toHaveAttribute('data-ready', 'true')
  await page.getByRole('button', { name: '书签', exact: true }).click()
  await expect(page.locator('.epub-bml')).toContainText('所谓值班')
  await expect(page.locator('.epub-bml')).toContainText('书签')
  await page.locator('.epub-bml .epub-bm-item').first().getByRole('button', { name: '删除' }).click()
  await page.locator('.epub-bml .epub-bm-item').first().getByRole('button', { name: '删除' }).click()
  await expect(page.locator('.epub-bml .epub-bm-item')).toHaveCount(0)

  // 6. 全书搜索第 3 章关键词「旧船票」并跳转
  await page.locator('.epub-dtabs').getByRole('button', { name: '搜索', exact: true }).click()
  await page.locator('.epub-sr input[type="search"]').fill('旧船票')
  await page.locator('.epub-sr').getByRole('button', { name: '搜索', exact: true }).click()
  await expect(page.locator('.epub-sr-res a')).toHaveCount(13)
  await expect(page.locator('.epub-sr-res a').first()).toContainText('第三章')
  await shot('sr')
  await page.locator('.epub-sr-res a').first().click()
  await expect.poll(async () => await stage.getAttribute('data-href')).toBe('OPS/ch3.xhtml')
  await expect((await activeFrame(page)).getByText(/旧船票/).first()).toBeVisible()

  // 7. 切换主题（黄）、字体（OpenDyslexic）、分页与滚动切换
  await go('排版')
  const readerTheme = (name: string) => page.locator('#epub-themes').getByRole('button', { name, exact: true }).click()
  await readerTheme('墨')
  await expectReaderTheme(page, true)
  await readerTheme('纸')
  await expectReaderTheme(page, false)
  await page.locator('#epub-themes').getByRole('button', { name: '黄', exact: true }).click()
  await expect(stage).toHaveAttribute('data-reader-theme', 'sepia')
  await expectReaderTheme(page, false)
  if (info.project.name.startsWith('1440x900-')) {
    await go('单栏')
    await expectHorizontalColumns(page, 1)
    await go('自动分栏')
    await expectHorizontalColumns(page, 2)
  }
  await page.locator('#epub-fonts').getByRole('button', { name: /OpenDyslexic/ }).click()
  await shot('type')

  // 8. 分页与滚动切换
  await page.locator('#epub-flow').getByRole('button', { name: '连续滚动', exact: true }).click()
  await expect(stage).toHaveAttribute('data-flow', 'scroll')
  await expect(activeFrame(page).locator('html')).toHaveCSS('column-count', 'auto')
  await page.locator('#epub-flow').getByRole('button', { name: '翻页', exact: true }).click()
  await expect(stage).toHaveAttribute('data-flow', 'paginated')
  await expect(activeFrame(page).locator('html')).toHaveCSS('column-count', /^[12]$/)

  // 切换竖排并刷新保持
  const saveVertOn = page.waitForResponse(res =>
    res.url().endsWith('/preferences') && res.request().method() === 'PATCH'
    && res.request().postDataJSON()?.epubReader?.vertical === 'on')
  await page.getByRole('button', { name: /竖排（中日文书）/ }).click()
  expect((await saveVertOn).ok()).toBe(true)
  await expect(stage).toHaveAttribute('data-vertical', 'true')
  await expect(page.getByText('竖排只支持滚动')).toBeVisible()
  await expect(page.locator('#epub-flow').getByRole('button', { name: '翻页', exact: true })).toBeDisabled()
  await expect(page.locator('#epub-flow').getByRole('button', { name: '连续滚动', exact: true })).toHaveAttribute('aria-pressed', 'true')

  await page.reload()
  await expect(stage).toHaveAttribute('data-ready', 'true')
  await expect(stage).toHaveAttribute('data-reader-theme', 'sepia')
  await expect(stage).toHaveAttribute('data-vertical', 'true')

  // 切回横排后恢复原来的分页设置
  await go('排版')
  const saveVertOff = page.waitForResponse(res =>
    res.url().endsWith('/preferences') && res.request().method() === 'PATCH'
    && res.request().postDataJSON()?.epubReader?.vertical === 'auto')
  await page.getByRole('button', { name: /竖排（中日文书）/ }).click()
  expect((await saveVertOff).ok()).toBe(true)
  await expect(stage).toHaveAttribute('data-vertical', 'false')
  await expect(stage).toHaveAttribute('data-flow', 'paginated')
  await expect(page.locator('#epub-flow').getByRole('button', { name: '翻页', exact: true })).toBeEnabled()
  await page.locator('#epub-themes').getByRole('button', { name: '跟随全站', exact: true }).click()
  await go('关闭')

  // 隐藏界面时的 2px 细进度线
  const stageBox = (await page.locator('.epub-stage').boundingBox())!
  await page.mouse.click(stageBox.x + stageBox.width / 2, stageBox.y + stageBox.height / 2)
  await expect(page.locator('.epub-hairline')).toHaveCSS('height', '2px')
  await shot('hidden')
  await page.mouse.click(stageBox.x + stageBox.width / 2, stageBox.y + stageBox.height / 2)

  // 9 & 10. 声明竖排的中文书：默认竖排、只滚动提示、按一次下一页留在同一章且章内进度增加、刷新回到同一位置
  await page.goto(server.url + '/books/' + verticalBook.id + '/read/epub')
  await expect(stage).toHaveAttribute('data-ready', 'true')
  await expect(stage).toHaveAttribute('data-vertical', 'true')
  await go('排版')
  await expect(page.getByText('竖排只支持滚动')).toBeVisible()
  await expect(page.locator('#epub-flow').getByRole('button', { name: '翻页', exact: true })).toBeDisabled()
  await go('关闭')
  await expectFrameBetweenBars(page, '竖排')
  await expectVerticalTextWithinFrame(page)
  await expectReaderTheme(page, dark)
  await shot('vertical')

  const vHrefBefore = await stage.getAttribute('data-href')
  const vProgBefore = Number(await stage.getAttribute('data-progression'))
  await go('下一页')
  await expect.poll(async () => Number(await stage.getAttribute('data-progression'))).toBeGreaterThan(vProgBefore)
  expect(await stage.getAttribute('data-href')).toBe(vHrefBefore)
  await expect.poll(async () => (await call('/api/v1/books/' + verticalBook.id + '/progression'))?.locator.locations.progression ?? 0).toBeGreaterThan(0)
  const vSaved = await call('/api/v1/books/' + verticalBook.id + '/progression')
  const account = await call('/api/v2/users/me')
  const pendingKey = pendingProgressKey(account.id, verticalBook.id)
  // 模拟上次服务端已保存、但浏览器关闭前未清掉本地待同步记录。
  await page.evaluate(({ key, saved }) => {
    localStorage.setItem(key, JSON.stringify(saved))
  }, { key: pendingKey, saved: vSaved })
  const replayed: string[] = []
  const progressionPath = '/api/v1/books/' + verticalBook.id + '/progression'
  const trackWrite = (req: import('@playwright/test').Request) => {
    if (req.method() === 'PUT' && req.url().endsWith(progressionPath)) replayed.push(req.postDataJSON().modified)
  }
  page.on('request', trackWrite)
  await page.reload()
  await expect(stage).toHaveAttribute('data-ready', 'true')
  await expect.poll(async () => Number(await stage.getAttribute('data-progression'))).toBeCloseTo(vSaved.locator.locations.progression, 2)
  expect(await stage.getAttribute('data-href')).toBe(vSaved.locator.href)
  await expect.poll(() => page.evaluate(key => localStorage.getItem(key), pendingKey)).toBeNull()
  expect(replayed).not.toContain(vSaved.modified)
  page.off('request', trackWrite)

  // 11. 模拟离线：翻页显示「离线待同步」，恢复联网后补写进度
  allowOfflineFailure = true
  await context.setOffline(true)
  const offlineBefore = Number(await stage.getAttribute('data-progression'))
  await go('下一页')
  await expect.poll(async () => Number(await stage.getAttribute('data-progression'))).toBeGreaterThan(offlineBefore)
  await expect(stage).toHaveAttribute('data-sync', 'pending')
  await expect(page.getByText('离线待同步', { exact: true })).toBeVisible()
  const offlineTarget = Number(await stage.getAttribute('data-progression'))

  await context.setOffline(false)
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(stage).toHaveAttribute('data-sync', 'synced')
  await expect.poll(async () => (await call('/api/v1/books/' + verticalBook.id + '/progression')).locator.locations.progression).toBeCloseTo(offlineTarget, 2)
  await expect.poll(() => page.evaluate(key => localStorage.getItem(key), pendingKey)).toBeNull()
  allowOfflineFailure = false

  for (const w of warnings) console.log('CONSOLE_WARNING:', w)
  expect(errors).toEqual([])
})

test('2000 章 EPUB2（标准 NCX DOCTYPE）开书 5 秒内出正文且可跳转第 1000 章', async ({ page, server, request }) => {
  test.setTimeout(90_000)
  page.setDefaultTimeout(15_000)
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

  const root = join(dirname(server.shelf), 'large-ncx-books')
  execFileSync('python3', [join(repo, 'web/e2e/generate-epub.py'), '--large-ncx', root])
  await call('/api/v1/libraries', 'POST', { name: '长目录 EPUB 测试库', root })
  const load = () => call('/api/v1/books?size=20&media_status=READY')
  await expect.poll(async () => {
    const { content } = await load()
    return content.map((row: { name: string; metadata: { title: string } }) => row.metadata.title || row.name)
  }, { timeout: 30_000 }).toEqual(expect.arrayContaining(['千章长卷']))
  const { content } = await load()
  const book = content.find((row: { name: string; metadata: { title: string } }) => (row.metadata.title || row.name) === '千章长卷')
  expect(book).toBeTruthy()

  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  page.on('console', message => {
    if (message.type() === 'error') {
      const text = message.text()
      const loc = message.location().url
      if (/\b503\b/.test(text) && /\/api\/ext\//.test(loc)) return
      // 这本合成书没有封面，首页取封面得 404
      if (/\b404\b/.test(text) && /\/thumbnail$/.test(loc)) return
      errors.push(text + ' ' + loc)
    }
  })

  await page.goto(server.url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(server.url + '/')

  const stage = page.locator('.epub-reader')
  const openStart = Date.now()
  await page.goto(server.url + '/books/' + book.id + '/read/epub')
  await expect(stage).toHaveAttribute('data-ready', 'true')
  await expect((await activeFrame(page)).getByText('第 1 章正文').first()).toBeVisible()
  const openMs = Date.now() - openStart
  console.log('LARGE_NCX_OPEN_MS:', openMs)
  expect(openMs).toBeLessThan(5_000)

  await expect(page.locator('.epub-toc a')).toHaveCount(0)
  expect(await page.locator('.epub-ruler-ch').count()).toBeLessThanOrEqual(30)

  await page.locator('.epub-tl button[aria-label="目录"]').click()
  await expect(page.locator('.epub-drawer.open')).toBeVisible()
  await expect(page.locator('.epub-toc a')).toHaveCount(2000)

  const chapter1000 = page.locator('.epub-toc a', { hasText: /^第 1000 章/ }).first()
  await chapter1000.scrollIntoViewIfNeeded()
  await chapter1000.click()
  await expect.poll(async () => await stage.getAttribute('data-href')).toBe('OEBPS/Text/ch1000.xhtml')
  await expect((await activeFrame(page)).getByText('第 1000 章正文').first()).toBeVisible()

  expect(errors).toEqual([])
})

async function signInS4(page: Page, url: string) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
}

test('S4 §2 EPUB 从详情选择无痕，重排阅读及退出不写进度或会话', async ({ page, server, request }) => {
  const { lighthouse, call } = await seed(request, server)
  await signInS4(page, server.url)
  const detailUrl = server.url + '/books/' + lighthouse.id
  const bookPath = '/api/v1/books/' + lighthouse.id
  const progressionPath = bookPath + '/progression'
  const sessionsPath = '/api/rr/v1/books/' + lighthouse.id + '/read-sessions'
  const before = [
    (await call(bookPath)).readProgress,
    await call(progressionPath),
    await call(sessionsPath),
  ]
  const writes: string[] = []
  page.on('request', request => {
    const path = new URL(request.url()).pathname
    if (request.method() !== 'GET' && (
      path === bookPath + '/read-progress' || path === progressionPath || path.startsWith(sessionsPath)
    )) writes.push(path)
  })

  for (const doujin of [false, true]) {
    if (doujin) await call('/api/rr/v1/libraries/' + lighthouse.libraryId + '/kind', 'PATCH', { rrKind: 'doujin' })
    await page.goto(detailUrl)
    if (doujin) await expect(page.getByTestId('doujin-detail')).toBeVisible()
    await page.getByRole('button', { name: '阅读选项' }).click()
    await page.getByRole('link', { name: '无痕阅读', exact: true }).click()
    await expect(page).toHaveURL(url => url.pathname.endsWith('/read/epub') && url.searchParams.get('incognito') === 'true')
    const stage = page.locator('.epub-reader')
    await expect(stage).toHaveAttribute('data-ready', 'true')
    const initial = await stage.getAttribute('data-progression')
    await page.getByRole('button', { name: '下一页', exact: true }).click()
    await expect.poll(() => stage.getAttribute('data-progression')).not.toBe(initial)
    await page.getByRole('button', { name: '退出阅读器', exact: true }).click()
    await expect(page).toHaveURL(detailUrl)
  }

  expect(writes).toEqual([])
  expect([
    (await call(bookPath)).readProgress,
    await call(progressionPath),
    await call(sessionsPath),
  ]).toEqual(before)
})

test('S4 §6 EPUB 地标、出版物页码、目录和正文链接进入书内历史', async ({ page, server, request }) => {
  const { lighthouse } = await seed(request, server, true)
  await signInS4(page, server.url)
  await page.goto(server.url + '/books/' + lighthouse.id + '/read/epub?incognito=true')
  const stage = page.locator('.epub-reader')
  await expect(stage).toHaveAttribute('data-ready', 'true')
  const go = (name: string) => page.getByRole('button', { name, exact: true }).click()
  const drawer = page.locator('.epub-drawer')
  const href = (chapter: number) => expect(stage).toHaveAttribute('data-href', `OPS/ch${chapter}.xhtml`)
  const position = () => stage.evaluate(element => [
    element.getAttribute('data-href'),
    element.getAttribute('data-position'),
    element.getAttribute('data-progression'),
  ])

  await go('下一页')
  await expect.poll(async () => Number(await stage.getAttribute('data-progression'))).toBeGreaterThan(0)
  const origin = await position()
  await go('目录')
  await drawer.getByRole('link', { name: /第一章 · 防波堤/ }).click()
  await href(1)
  const destination = await position()
  await go('后退')
  await expect.poll(position).toEqual(origin)
  await go('前进')
  await expect.poll(position).toEqual(destination)

  await go('目录')
  await drawer.getByRole('button', { name: '地标', exact: true }).click()
  await drawer.getByRole('link', { name: '正文地标', exact: true }).click()
  await href(2)
  await expect(activeFrame(page).getByText('搪瓷杯注记', { exact: true })).toBeVisible()
  await go('后退')
  await expect.poll(position).toEqual(destination)

  await go('目录')
  await drawer.getByRole('button', { name: '出版物页码', exact: true }).click()
  await drawer.getByRole('link', { name: '57', exact: true }).click()
  await href(3)
  await expect(activeFrame(page).getByText('第七级台阶', { exact: true })).toBeVisible()
  await go('后退')
  await expect.poll(position).toEqual(destination)
  await go('前进')
  await href(3)

  await go('目录')
  await drawer.getByRole('link', { name: /序 · 港口的规定/ }).click()
  await href(0)
  const inlineOrigin = await position()
  await activeFrame(page).getByRole('link', { name: '查看搪瓷杯注记' }).click()
  await href(2)
  await go('后退')
  await expect.poll(position).toEqual(inlineOrigin)
  await go('前进')
  await href(2)
})
