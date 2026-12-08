import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { deflateSync } from 'node:zlib'
import { repo, test } from './server'

const admin = 'g1a-admin@example.test'
const reader = 'g1a-reader@example.test'
const password = 'Fixture-only-password-42'

function makePng(width: number, height: number, rgb: [number, number, number]): Buffer {
  const row = Buffer.alloc(1 + width * 3)
  row[0] = 0
  for (let x = 0; x < width; x += 1) {
    row[1 + x * 3] = rgb[0]
    row[2 + x * 3] = rgb[1]
    row[3 + x * 3] = rgb[2]
  }
  const raw = Buffer.concat(Array.from({ length: height }, () => row))
  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(width, 0)
  ihdr.writeUInt32BE(height, 4)
  ihdr[8] = 8
  ihdr[9] = 2
  const crcTable = new Uint32Array(256)
  for (let n = 0; n < 256; n += 1) {
    let c = n
    for (let k = 0; k < 8; k += 1) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1)
    crcTable[n] = c >>> 0
  }
  function chunk(type: string, data: Buffer): Buffer {
    const typeBuf = Buffer.from(type, 'ascii')
    const lenBuf = Buffer.alloc(4)
    lenBuf.writeUInt32BE(data.length, 0)
    const crcBuf = Buffer.alloc(4)
    let crc = 0xffffffff
    for (const byte of Buffer.concat([typeBuf, data])) {
      crc = crcTable[(crc ^ byte) & 0xff] ^ (crc >>> 8)
    }
    crcBuf.writeUInt32BE((crc ^ 0xffffffff) >>> 0, 0)
    return Buffer.concat([lenBuf, typeBuf, data, crcBuf])
  }
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(raw)),
    chunk('IEND', Buffer.alloc(0)),
  ])
}

async function seed(request: APIRequestContext, server: { url: string; shelf: string }) {
  const claim = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': admin, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(admin + ':' + password).toString('base64') }
  async function call(path: string, method = 'GET', data?: unknown) {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), path + ' ' + response.status()).toBe(true)
    return response.status() === 204 ? undefined : response.json()
  }
  const root = join(dirname(server.shelf), 'g1a-library')
  execFileSync('python3', [join(repo, 'web/e2e/generate-find-read.py'), root])
  await call('/api/v1/libraries', 'POST', { name: '海边书库', root })
  const books = () => call('/api/v1/books?size=10&media_status=READY')
  await expect.poll(async () => (await books()).content.length, { timeout: 20_000 }).toBe(4)
  const rows = (await books()).content as { id: string; seriesId: string; metadata: { title: string } }[]
  const running = rows.find(book => book.metadata.title === '潮汐手札')!
  await call('/api/v2/users', 'POST', {
    email: reader,
    password,
    roles: ['PAGE_STREAMING'],
  })
  return { running, call }
}

async function login(page: Page, url: string, email: string) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
}

test('G1a 系列与单本编辑抽屉、锁字段、校验与封面管理使用真后端', async ({ page, browser, server, request }, info) => {
  const { running, call } = await seed(request, server)
  const errors: string[] = []
  function observe(target: Page) {
    target.on('console', message => {
      if (message.type() === 'error' && !(
        /\b503\b/.test(message.text()) && /\/api\/ext\//.test(message.location().url)
      )) errors.push(message.text() + ' ' + message.location().url)
    })
    target.on('pageerror', error => errors.push(error.message))
  }
  observe(page)

  const shots = join(repo, 'docs/progress/shots/g1a')
  async function capture(name: string, target = page) {
    expect(await target.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    if (process.env.G1A_CAPTURE !== '1') return
    await mkdir(shots, { recursive: true })
    await target.evaluate(() => document.fonts.ready.then(() => undefined))
    await target.evaluate(async () => {
      const visible = [...document.images].filter(image => {
        const rect = image.getBoundingClientRect()
        return rect.top < innerHeight && rect.bottom > 0
      })
      await Promise.all(visible.map(image => image.decode().catch(() => {})))
    })
    await target.screenshot({
      path: join(shots, `${info.project.name}-${name}.jpg`),
      type: 'jpeg',
      quality: 80,
      animations: 'disabled',
    })
  }

  await login(page, server.url, admin)

  // 1. Series editing: validation, locks, dirty counts, unsaved confirmation, in-place refresh, unlock
  await page.goto(server.url + '/series/' + running.seriesId)
  await expect(page.getByRole('heading', { name: '海风来信', exact: true })).toBeVisible()
  await page.getByRole('button', { name: '⋯ 管理' }).click()
  await page.getByRole('button', { name: '编辑', exact: true }).click()

  const seriesDrawer = page.getByRole('dialog', { name: '编辑系列' })
  await expect(seriesDrawer).toBeVisible()
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)

  let seriesPatchCount = 0
  page.on('request', req => {
    if (req.method() === 'PATCH' && req.url().includes(`/api/v1/series/${running.seriesId}/metadata`)) {
      seriesPatchCount += 1
    }
  })

  // Validation checks: non-numeric ageRating/totalBookCount, then invalid link protocol
  await seriesDrawer.getByLabel('年龄分级', { exact: true }).fill('abc')
  await seriesDrawer.getByLabel('总册数', { exact: true }).fill('abc')
  await seriesDrawer.getByRole('button', { name: '保存', exact: true }).click()
  expect(seriesPatchCount).toBe(0)
  await expect(seriesDrawer).toBeVisible()
  await expect(seriesDrawer.getByText(/数字/).first()).toBeVisible()

  await seriesDrawer.getByLabel('年龄分级', { exact: true }).fill('')
  await seriesDrawer.getByLabel('总册数', { exact: true }).fill('')
  await seriesDrawer.getByRole('tab', { name: /链接/ }).click()
  await seriesDrawer.getByRole('button', { name: /加一行/ }).click()
  await seriesDrawer.getByLabel('链接标签').last().fill('非http链接')
  await seriesDrawer.getByLabel('链接地址').last().fill('ftp://example.com')

  await seriesDrawer.getByRole('button', { name: '保存', exact: true }).click()
  expect(seriesPatchCount).toBe(0)
  await expect(seriesDrawer).toBeVisible()
  await expect(seriesDrawer.getByText(/http:\/\/|https:\/\//)).toBeVisible()

  // Remove invalid link, discard validation edits, then reopen cleanly for title & summary edit
  await seriesDrawer.getByRole('button', { name: '关闭', exact: true }).click()
  await seriesDrawer.getByRole('button', { name: '放弃改动' }).click()
  await expect(seriesDrawer).toBeHidden()

  await page.getByRole('button', { name: '⋯ 管理' }).click()
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await expect(seriesDrawer).toBeVisible()
  await seriesDrawer.getByLabel('标题', { exact: true }).fill('海风来信 · 修订')
  await seriesDrawer.getByLabel('简介', { exact: true }).fill('修订后的系列简介内容。')

  await expect(seriesDrawer.getByRole('tab', { name: /基本.*2/ })).toBeVisible()
  await expect(seriesDrawer.getByText(/改了 2 项/)).toBeVisible()
  await expect(seriesDrawer.getByRole('button', { name: '标题锁', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await expect(seriesDrawer.getByRole('button', { name: '简介锁', exact: true })).toHaveAttribute('aria-pressed', 'true')

  await capture('series-basic')

  // Unsaved confirmation on × and Esc
  await seriesDrawer.getByRole('button', { name: '关闭', exact: true }).click()
  await expect(seriesDrawer.getByText(/未保存/)).toBeVisible()
  await seriesDrawer.getByRole('button', { name: '继续编辑' }).click()
  await expect(seriesDrawer.getByLabel('标题', { exact: true })).toHaveValue('海风来信 · 修订')

  await page.keyboard.press('Escape')
  await expect(seriesDrawer.getByText(/未保存/)).toBeVisible()
  await seriesDrawer.getByRole('button', { name: '继续编辑' }).click()

  // Save and verify in-place update + reload persistence + backend locks
  const seriesSave = page.waitForResponse(res =>
    res.request().method() === 'PATCH' && res.url().endsWith(`/api/v1/series/${running.seriesId}/metadata`),
  )
  await seriesDrawer.getByRole('button', { name: '保存', exact: true }).click()
  expect((await seriesSave).status()).toBe(204)
  await expect(seriesDrawer).toBeHidden()
  await expect(page.getByRole('heading', { name: '海风来信 · 修订', exact: true })).toBeVisible()
  await page.locator('.series-summary summary').click()
  await expect(page.getByText('修订后的系列简介内容。')).toBeVisible()

  await page.reload()
  await expect(page.getByRole('heading', { name: '海风来信 · 修订', exact: true })).toBeVisible()
  const seriesAfterSave = await call(`/api/v1/series/${running.seriesId}`)
  expect(seriesAfterSave.metadata.titleLock).toBe(true)
  expect(seriesAfterSave.metadata.summaryLock).toBe(true)

  // Unlock summary field and save -> lock becomes false
  await page.getByRole('button', { name: '⋯ 管理' }).click()
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await expect(seriesDrawer).toBeVisible()
  const summaryLockBtn = seriesDrawer.getByRole('button', { name: '简介锁', exact: true })
  await expect(summaryLockBtn).toHaveAttribute('aria-pressed', 'true')
  await summaryLockBtn.click()
  await expect(summaryLockBtn).toHaveAttribute('aria-pressed', 'false')
  const unlockSave = page.waitForResponse(res =>
    res.request().method() === 'PATCH' && res.url().endsWith(`/api/v1/series/${running.seriesId}/metadata`),
  )
  await seriesDrawer.getByRole('button', { name: '保存', exact: true }).click()
  expect((await unlockSave).status()).toBe(204)
  await expect(seriesDrawer).toBeHidden()
  const seriesAfterUnlock = await call(`/api/v1/series/${running.seriesId}`)
  expect(seriesAfterUnlock.metadata.summaryLock).toBe(false)
  expect(seriesAfterUnlock.metadata.titleLock).toBe(true)

  // Unsaved discard
  await page.getByRole('button', { name: '⋯ 管理' }).click()
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await seriesDrawer.getByLabel('出版社', { exact: true }).fill('临时出版社')
  await seriesDrawer.getByRole('button', { name: '关闭', exact: true }).click()
  await seriesDrawer.getByRole('button', { name: '放弃改动' }).click()
  await expect(seriesDrawer).toBeHidden()
  const seriesAfterDiscard = await call(`/api/v1/series/${running.seriesId}`)
  expect(seriesAfterDiscard.metadata.publisher).toBe('')

  // 2. Book editing: number + authors + cover management
  await page.goto(server.url + '/books/' + running.id)
  await expect(page.getByRole('heading', { name: '潮汐手札', exact: true })).toBeVisible()
  await page.getByRole('button', { name: '⋯ 管理' }).click()
  await page.getByRole('button', { name: '编辑', exact: true }).click()

  const bookDrawer = page.getByRole('dialog', { name: '编辑单本' })
  await expect(bookDrawer).toBeVisible()
  await bookDrawer.getByLabel('编号', { exact: true }).fill('2.5')
  await bookDrawer.getByRole('tab', { name: /作者/ }).click()
  await bookDrawer.getByRole('button', { name: '删除作者' }).first().click()
  await bookDrawer.getByRole('button', { name: /加一行/ }).click()
  await bookDrawer.getByLabel('作者角色').last().selectOption('penciller')
  await bookDrawer.getByLabel('作者姓名').last().fill('新画师')

  await capture('book-authors')

  const bookSave = page.waitForResponse(res =>
    res.request().method() === 'PATCH' && res.url().endsWith(`/api/v1/books/${running.id}/metadata`),
  )
  await bookDrawer.getByRole('button', { name: '保存', exact: true }).click()
  expect((await bookSave).status()).toBe(204)
  await expect(bookDrawer).toBeHidden()
  await expect(page.getByRole('link', { name: '新画师', exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: '合成作者', exact: true })).toHaveCount(0)

  await page.reload()
  await expect(page.getByRole('link', { name: '新画师', exact: true })).toBeVisible()
  const bookAfterSave = await call(`/api/v1/books/${running.id}`)
  expect(bookAfterSave.metadata.number).toBe('2.5')
  expect(bookAfterSave.metadata.numberLock).toBe(true)
  expect(bookAfterSave.metadata.authorsLock).toBe(true)
  expect(bookAfterSave.metadata.authors).toEqual([{ name: '新画师', role: 'penciller' }])

  // Cover upload, pick page 3, delete uploaded
  const pageThumbRequests: number[] = []
  page.on('request', req => {
    const match = new URL(req.url()).pathname.match(new RegExp(`/api/v1/books/${running.id}/pages/(\\d+)/thumbnail$`))
    if (match) pageThumbRequests.push(Number(match[1]))
  })

  await page.getByRole('button', { name: '⋯ 管理' }).click()
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await bookDrawer.getByRole('tab', { name: /封面/ }).click()
  await expect(bookDrawer.getByRole('button', { name: /选择第 3 页作为封面/ })).toBeVisible()

  const pngBytes = makePng(120, 180, [224, 69, 54])
  await bookDrawer.getByLabel('上传封面图片').setInputFiles({
    name: 'custom-cover.png',
    mimeType: 'image/png',
    buffer: pngBytes,
  })
  await expect(bookDrawer.getByText('待上传')).toBeVisible()
  await capture('book-poster')

  const uploadResPromise = page.waitForResponse(res =>
    res.request().method() === 'POST' && new URL(res.url()).pathname === `/api/v1/books/${running.id}/thumbnails`,
  )
  await bookDrawer.getByRole('button', { name: '保存', exact: true }).click()
  expect((await uploadResPromise).ok()).toBe(true)
  await expect(bookDrawer).toBeHidden()
  await expect(page.locator('.book-head img').first()).toHaveAttribute('src', new RegExp(`/api/v1/books/${running.id}/thumbnail`))

  const thumbsAfterUpload = await call(`/api/v1/books/${running.id}/thumbnails`) as { id: string; type: string; selected: boolean }[]
  const uploadedThumb = thumbsAfterUpload.find(t => t.type === 'USER_UPLOADED')!
  expect(uploadedThumb).toBeTruthy()
  expect(uploadedThumb.selected).toBe(true)

  // Pick page 3 as cover
  await page.getByRole('button', { name: '⋯ 管理' }).click()
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await bookDrawer.getByRole('tab', { name: /封面/ }).click()
  const page5Btn = bookDrawer.getByRole('button', { name: '选择第 5 页作为封面' })
  await page5Btn.scrollIntoViewIfNeeded()
  await expect.poll(() => pageThumbRequests.includes(5)).toBe(true)
  const page3Btn = bookDrawer.getByRole('button', { name: '选择第 3 页作为封面' })
  await expect(page3Btn.locator('img')).toHaveAttribute('src', `/api/v1/books/${running.id}/pages/3/thumbnail`)
  await page3Btn.click()
  const pickSavePromise = page.waitForResponse(res =>
    res.request().method() === 'POST' && new URL(res.url()).pathname === `/api/v1/books/${running.id}/thumbnails`,
  )
  await bookDrawer.getByRole('button', { name: '保存', exact: true }).click()
  expect((await pickSavePromise).ok()).toBe(true)
  await expect(bookDrawer).toBeHidden()

  const thumbsAfterPick = await call(`/api/v1/books/${running.id}/thumbnails`) as { id: string; type: string; selected: boolean }[]
  const page3Thumb = thumbsAfterPick.find(t => t.id !== uploadedThumb.id && t.type === 'USER_UPLOADED')!
  expect(page3Thumb).toBeTruthy()
  expect(page3Thumb.selected).toBe(true)

  // Delete the earlier uploaded thumbnail
  await page.getByRole('button', { name: '⋯ 管理' }).click()
  await page.getByRole('button', { name: '编辑', exact: true }).click()
  await bookDrawer.getByRole('tab', { name: /封面/ }).click()
  await bookDrawer.getByRole('button', { name: '删除上传封面' }).first().click()
  const deletePromise = page.waitForResponse(res =>
    res.request().method() === 'DELETE' && res.url().includes(`/api/v1/books/${running.id}/thumbnails/`),
  )
  await bookDrawer.getByRole('button', { name: '保存', exact: true }).click()
  expect((await deletePromise).ok()).toBe(true)
  await expect(bookDrawer).toBeHidden()

  const thumbsAfterDelete = await call(`/api/v1/books/${running.id}/thumbnails`) as { id: string }[]
  expect(thumbsAfterDelete.some(t => t.id === uploadedThumb.id)).toBe(false)

  // 3. Regular user cannot see management menu or edit button
  const userCtx = await browser.newContext({
    viewport: page.viewportSize()!,
    colorScheme: info.project.name.endsWith('-dark') ? 'dark' : 'light',
  })
  try {
    const readerPage = await userCtx.newPage()
    observe(readerPage)
    await login(readerPage, server.url, reader)
    await readerPage.goto(server.url + '/series/' + running.seriesId)
    await expect(readerPage.getByRole('heading', { name: '海风来信 · 修订', exact: true })).toBeVisible()
    await expect(readerPage.getByRole('button', { name: '⋯ 管理' })).toHaveCount(0)
    await expect(readerPage.getByRole('button', { name: '编辑', exact: true })).toHaveCount(0)
    await readerPage.goto(server.url + '/books/' + running.id)
    await expect(readerPage.getByRole('heading', { name: '潮汐手札', exact: true })).toBeVisible()
    await expect(readerPage.getByRole('button', { name: '⋯ 管理' })).toHaveCount(0)
    await expect(readerPage.getByRole('button', { name: '编辑', exact: true })).toHaveCount(0)
  } finally {
    await userCtx.close()
  }

  expect(errors).toEqual([])
})
