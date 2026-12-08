import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { repo, test } from './server'

const email = 'triage@example.test'
const password = 'Fixture-only-password-42'

async function seed(request: APIRequestContext, server: { url: string; shelf: string }) {
  const claimed = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': email, 'X-Komga-Password': password },
  })
  expect(claimed.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(email + ':' + password).toString('base64') }
  async function call(path: string, method = 'GET', data?: unknown) {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), path + ' ' + response.status()).toBe(true)
    return response.status() === 204 ? undefined : response.json()
  }
  const root = join(dirname(server.shelf), 'triage')
  execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root])
  await call('/api/v1/libraries', 'POST', { name: '海边书库', root })
  const books = () => call('/api/v1/books?size=10&media_status=READY')
  await expect.poll(async () => (await books()).content.length, { timeout: 20_000 }).toBe(4)
  const rows = (await books()).content as { id: string; seriesId: string; libraryId: string; metadata: { title: string } }[]
  return { call, rows, seriesId: rows.find(book => book.metadata.title === '灯塔来信')!.seriesId }
}

async function openWall(page: Page, url: string) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
  await page.goto(url + '/libraries/all')
}

test('书墙、筛书和清单使用真实个人状态与按需缩略图', async ({ page, server, request, context }, info) => {
  const { call, rows, seriesId } = await seed(request, server)
  await page.route('**/api/ext/display-titles', route => route.fulfill({ json: { books: {}, series: {} } }))
  await page.route('**/api/ext/ratings', route => route.fulfill({ json: {} }))
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  page.on('console', message => {
    if (message.type() === 'error') errors.push(message.text() + ' ' + message.location().url)
  })
  const mobile = page.viewportSize()!.width < 700
  const touch = mobile ? await context.newCDPSession(page) : undefined

  async function gesture(target: ReturnType<Page['locator']>, dx: number, dy: number, hold = 0) {
    await target.scrollIntoViewIfNeeded()
    const box = (await target.boundingBox())!
    const x = Math.round(box.x + box.width / 2)
    const y = Math.round(box.y + box.height / 2)
    if (touch) {
      await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] })
      if (hold) await expect(page.getByRole('button', { name: '完成', exact: true })).toBeVisible()
      if (dx || dy) {
        for (let step = 1; step <= 4; step++) {
          await touch.send('Input.dispatchTouchEvent', {
            type: 'touchMove', touchPoints: [{ x: x + dx * step / 4, y: y + dy * step / 4 }],
          })
        }
      }
      await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    } else {
      await page.mouse.move(x, y)
      await page.mouse.down()
      if (hold) await expect(page.getByRole('button', { name: '完成', exact: true })).toBeVisible()
      if (dx || dy) await page.mouse.move(x + dx, y + dy, { steps: 4 })
      await page.mouse.up()
    }
  }

  async function capture(name: string) {
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    if (mobile && name.startsWith('sieve-')) {
      await expect.poll(async () => {
        const action = (await page.getByRole('button', { name: '不想看', exact: true }).boundingBox())!
        const dock = (await page.locator('.mobile-nav').boundingBox())!
        return action.y + action.height <= dock.y
      }).toBe(true)
    }
    if (process.env.M6_7A_CAPTURE !== '1') return
    const shots = join(repo, 'docs/progress/shots/m6-7a')
    await mkdir(shots, { recursive: true })
    await page.evaluate(async () => {
      await document.fonts.ready
      const visible = [...document.images].filter(image => {
        const rect = image.getBoundingClientRect()
        return rect.top < innerHeight && rect.bottom > 0
      })
      await Promise.all(visible.map(image => image.decode().catch(() => {})))
    })
    await page.screenshot({ path: join(shots, info.project.name + '-' + name + '.jpg'), type: 'jpeg', quality: 80, animations: 'disabled' })
  }

  // The new wall hides explicit series state even if compatible clients show it.
  if (mobile) await call('/api/rr/v1/preferences', 'PATCH', { showHiddenInCompatibleClients: true })
  const seriesPath = '/api/rr/v1/series/' + seriesId + '/state'
  const cover = page.locator(`a[href="/series/${seriesId}"] img`).first()
  const navigation = page.getByRole('navigation', { name: '书墙与筛选' })
  const done = page.getByRole('button', { name: '完成', exact: true })
  const hideSeries = page.getByRole('button', { name: '划掉 海风来信', exact: true })
  await openWall(page, server.url)
  await expect(cover).toBeVisible()
  await gesture(cover, 0, 0, 1)
  await capture('wall-edit')
  await hideSeries.click()
  await expect(cover).toHaveCount(0)
  await expect.poll(() => call(seriesPath)).toMatchObject({ hidden: true })
  await page.getByRole('button', { name: '撤销', exact: true }).click()
  await expect(cover).toBeVisible()
  await expect.poll(() => call(seriesPath)).toMatchObject({ hidden: false })
  await done.click()
  if (mobile) await gesture(cover, 0, 0, 1)
  else await cover.click({ button: 'right' })
  await hideSeries.click()
  await expect.poll(() => call(seriesPath)).toMatchObject({ hidden: true })
  await page.reload()
  await expect(page.locator('a.series-card').first()).toBeVisible()
  await expect(cover).toHaveCount(0)

  await navigation.getByRole('link', { name: '筛书', exact: true }).click()
  await expect(page.getByRole('heading', { name: '筛书', exact: true })).toBeVisible()
  const card = page.getByTestId('sieve-card')
  const bookId = async () => {
    await expect(card).toHaveAttribute('data-book-id', /.+/)
    return (await card.getAttribute('data-book-id'))!
  }
  const state = (id: string) => call('/api/rr/v1/books/' + id + '/state')
  const other = rows.find(book => book.seriesId !== seriesId)!
  expect(await bookId()).toBe(other.id)
  await call('/api/v1/books/' + other.id + '/read-progress', 'PATCH', { completed: true })
  await page.getByRole('button', { name: '没读过', exact: true }).click()
  await expect(page.getByText('这一组筛完了')).toBeVisible()
  await expect(page.getByRole('button', { name: '没读过', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await page.getByRole('button', { name: '全部', exact: true }).click()
  expect(await bookId()).toBe(other.id)

  const thumbnails: number[] = []
  page.on('request', request => {
    const match = new URL(request.url()).pathname.match(new RegExp('/books/' + other.id + '/pages/(\\d+)/thumbnail$'))
    if (match) thumbnails.push(Number(match[1]))
  })
  await expect(card.getByRole('img')).toBeVisible()
  expect(thumbnails).toEqual([])
  for (const number of [1, 2]) {
    const loaded = page.waitForResponse(response => response.url().endsWith(`/books/${other.id}/pages/${number}/thumbnail`))
    await card.getByRole('button', { name: '下一页预览', exact: true }).click()
    expect((await loaded).ok()).toBe(true)
    expect(thumbnails).toEqual(Array.from({ length: number }, (_, index) => index + 1))
  }
  await capture('sieve-page')
  await page.keyboard.press('ArrowLeft')
  await expect.poll(() => state(other.id)).toMatchObject({ hidden: true, want: false })
  await expect(page.getByText('今天筛了 1 本 · 划掉 1 · 想读 0')).toBeVisible()
  await page.keyboard.press('Backspace')
  expect(await bookId()).toBe(other.id)
  await expect.poll(() => state(other.id)).toMatchObject({ hidden: false, want: false })
  await page.keyboard.press('ArrowUp')
  await expect(page.getByText('今天筛了 1 本 · 划掉 0 · 想读 0')).toBeVisible()
  await expect.poll(() => state(other.id)).toMatchObject({ hidden: false, want: false })
  await page.keyboard.press('Meta+z')
  await expect(page.getByText('今天筛了 0 本 · 划掉 0 · 想读 0')).toBeVisible()

  const separatelyHidden = rows.find(book => book.metadata.title === '灯塔来信')!
  await call('/api/rr/v1/books/' + separatelyHidden.id + '/state', 'PATCH', { hidden: true })
  await navigation.getByRole('link', { name: '清单', exact: true }).click()
  await expect(page.getByRole('button', { name: '不想看 (2)', exact: true })).toBeVisible()
  const hiddenSeries = page.locator(`a[href="/series/${seriesId}"]`)
  await expect(hiddenSeries).toBeVisible()
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await capture('list-hidden')
  await page.getByRole('button', { name: '找回 海风来信', exact: true }).click()
  await expect.poll(() => call(seriesPath)).toMatchObject({ hidden: false })
  await expect.poll(() => state(separatelyHidden.id)).toMatchObject({ hidden: true })
  await page.getByRole('button', { name: '找回 灯塔来信', exact: true }).click()
  await expect.poll(() => state(separatelyHidden.id)).toMatchObject({ hidden: false })
  await call(seriesPath, 'PATCH', { favorite: true })
  await call('/api/rr/v1/books/' + separatelyHidden.id + '/state', 'PATCH', { favorite: true })
  await page.reload()
  await page.getByRole('button', { name: '喜欢 (2)', exact: true }).click()
  await expect(hiddenSeries).toBeVisible()
  await expect(page.locator(`a[href="/books/${separatelyHidden.id}"]`)).toBeVisible()
  await capture('list-favorite')
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await page.getByRole('button', { name: '移出喜欢 海风来信', exact: true }).click()
  await expect.poll(() => call(seriesPath)).toMatchObject({ favorite: false, hidden: false })
  await page.getByRole('button', { name: '移出喜欢 灯塔来信', exact: true }).click()
  await expect(page.getByText('还没有喜欢的书')).toBeVisible()
  await navigation.getByRole('link', { name: '书墙', exact: true }).click()
  await expect(cover).toBeVisible()

  await navigation.getByRole('link', { name: '筛书', exact: true }).click()
  const wanted = await bookId()
  await capture('sieve-cover')
  await page.keyboard.press('ArrowRight')
  await expect.poll(() => state(wanted)).toMatchObject({ hidden: false, want: true })
  await expect(card).not.toHaveAttribute('data-book-id', wanted)
  const dragged = await bookId()
  await gesture(card, -104, 0)
  await expect.poll(() => state(dragged)).toMatchObject({ hidden: true, want: false })
  await expect(page.getByText('今天筛了 2 本 · 划掉 1 · 想读 1')).toBeVisible()
  await page.reload()
  await expect(page.getByText('今天筛了 2 本 · 划掉 1 · 想读 1')).toBeVisible()
  await navigation.getByRole('link', { name: '清单', exact: true }).click()
  await expect(page.locator(`a[href="/books/${dragged}"]`)).toBeVisible()
  await page.getByRole('button', { name: '想读 (1)', exact: true }).click()
  await expect(page.locator(`a[href="/books/${wanted}/read"]`)).toBeVisible()
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await capture('list-want')
  const title = rows.find(book => book.id === wanted)!.metadata.title
  await page.getByRole('button', { name: '移出想读 ' + title, exact: true }).click()
  await expect.poll(() => state(wanted)).toMatchObject({ hidden: false, want: false })
  await expect(page.getByRole('button', { name: '想读 (0)', exact: true })).toBeVisible()
  await call(seriesPath, 'PATCH', { want: true })
  await page.reload()
  await page.getByRole('button', { name: '想读 (1)', exact: true }).click()
  await expect(hiddenSeries).toBeVisible()
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await page.getByRole('button', { name: '移出想读 海风来信', exact: true }).click()
  await expect.poll(() => call(seriesPath)).toMatchObject({ hidden: false, want: false })
  await page.clock.setFixedTime(new Date(Date.now() + 24 * 60 * 60 * 1000))
  await navigation.getByRole('link', { name: '筛书', exact: true }).click()
  await expect(page.getByText('今天筛了 0 本 · 划掉 0 · 想读 0')).toBeVisible()
  await navigation.getByRole('link', { name: '书墙', exact: true }).click()
  await page.getByRole('link', { name: '海边书库', exact: true }).click()
  // Wait for the library route so the tab links carry the library query.
  await expect(page).toHaveURL(server.url + '/libraries/' + encodeURIComponent(rows[0].libraryId))
  await expect(navigation.getByRole('link', { name: '筛书', exact: true }))
    .toHaveAttribute('href', '/sieve?library=' + encodeURIComponent(rows[0].libraryId))
  await navigation.getByRole('link', { name: '筛书', exact: true }).click()
  await expect(page).toHaveURL(server.url + '/sieve?library=' + encodeURIComponent(rows[0].libraryId))
  await navigation.getByRole('link', { name: '书墙', exact: true }).click()
  await expect(page).toHaveURL(server.url + '/libraries/' + encodeURIComponent(rows[0].libraryId))
  expect(errors).toEqual([])
})
