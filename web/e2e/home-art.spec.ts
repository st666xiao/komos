import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { dirname, join } from 'node:path'
import { test } from './server'

test.use({ serverEnv: { KOMGA_RS_ART_DUTY_PERCENT: '100' } })

const admin = 'art-admin@example.test'
const reader = 'art-reader@example.test'
const password = 'Fixture-only-password-42'

const GENERATE_PY = `
from pathlib import Path
import struct, sys, zlib
from zipfile import ZIP_STORED, ZipFile

def chunk(kind, payload):
    return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload) & 0xffffffff)

def png(w, h, rgb):
    rows = bytearray()
    row = bytes([0]) + bytes(rgb) * w
    rows = row * h
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    return b"\\x89PNG\\r\\n\\x1a\\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")

def make_cbz(path: Path, color):
    path.parent.mkdir(parents=True, exist_ok=True)
    with ZipFile(path, "w", ZIP_STORED) as z:
        z.writestr("01.png", png(240, 360, (120, 120, 120)))
        z.writestr("02.png", png(720, 360, color))
        z.writestr("03.png", png(240, 360, color))
        z.writestr("04.png", png(240, 360, (140, 140, 140)))

main_root = Path(sys.argv[1])
priv_root = Path(sys.argv[2])
colors = [(210, 50, 50), (45, 160, 80), (50, 95, 210), (210, 150, 40), (160, 60, 180)]
for i, c in enumerate(colors, 1):
    make_cbz(main_root / f"ArtSeries{i:02d}" / "01.cbz", c)
make_cbz(priv_root / "PrivateArtSeries" / "01.cbz", (220, 30, 120))
`

async function setupAuth(request: APIRequestContext, url: string) {
  const claim = await request.post(url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': admin, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(admin + ':' + password).toString('base64') }
  return async function call(path: string, method = 'GET', data?: unknown) {
    const res = await request.fetch(url + path, { headers, method, data })
    expect(res.ok(), `${method} ${path} -> ${res.status()}`).toBe(true)
    const text = await res.text()
    return text ? JSON.parse(text) : undefined
  }
}

async function login(page: Page, url: string, email: string) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
}

test('今日刊头条与彩页图池使用全库彩页接口并遵守权限与收藏优先', async ({ page, browser, server, request }, info) => {
  const call = await setupAuth(request, server.url)
  const base = dirname(server.shelf)
  const mainShelf = join(base, 'art-main')
  const privShelf = join(base, 'art-priv')
  execFileSync('python3', ['-c', GENERATE_PY, mainShelf, privShelf])

  const mainLib = await call('/api/v1/libraries', 'POST', { name: '彩页主库', root: mainShelf })
  await call('/api/v1/libraries', 'POST', { name: '彩页私库', root: privShelf })

  await expect.poll(
    async () => (await call('/api/v1/books?size=20&media_status=READY&deleted=false')).content.length,
    { timeout: 20_000 },
  ).toBe(6)

  await call('/api/v2/users', 'POST', {
    email: reader,
    password,
    roles: ['PAGE_STREAMING'],
    sharedLibraries: { all: false, libraryIds: [mainLib.id] },
  })

  // 等待后台 AnalyzeBookArt 跑完合成库
  let artData: { lead: { bookId: string; page: number; kind: string; isColor: boolean } | null; pool: { bookId: string; seriesId: string; page: number; isColor: boolean }[] } = { lead: null, pool: [] }
  await expect.poll(
    async () => {
      artData = await call('/api/rr/v1/home/art?day=2026-12-01&limit=12')
      return Boolean(artData.lead && artData.pool.length >= 4)
    },
    { timeout: 30_000 },
  ).toBe(true)

  const errors: string[] = []
  const attachListeners = (p: Page) => {
    p.on('console', msg => {
      if (msg.type() === 'error') errors.push(msg.text())
    })
    p.on('pageerror', err => errors.push(err.message))
  }
  attachListeners(page)

  await page.route('**/api/ext/ratings', route => route.fulfill({ json: {} }))
  await page.route('**/api/ext/display-titles', route => route.fulfill({ json: { version: '1', books: {}, series: {} } }))

  await login(page, server.url, admin)
  const leadLink = page.locator('.lead-art')
  await expect(leadLink).toBeVisible()
  await expect(leadLink.locator('img')).toHaveAttribute(
    'src',
    /\/api\/v1\/books\/[^/]+\/pages\/\d+\?contentNegotiation=false$/,
  )
  await expect(leadLink.locator('.source')).toContainText('彩色跨页 · P')
  const leadHref = await leadLink.getAttribute('href')
  expect(leadHref).toMatch(/^\/books\/[^/]+\?page=\d+$/)

  const poolSection = page.getByRole('region', { name: '彩页图池' })
  const rightPins = poolSection.locator('.pools > div').nth(1).locator('.pins a')
  await expect(rightPins).toHaveCount(4)
  await expect(rightPins.first().locator('.colored')).toHaveCount(1)
  await expect(rightPins.first().locator('img')).toHaveAttribute(
    'src',
    /\/api\/v1\/books\/[^/]+\/pages\/\d+\/thumbnail$/,
  )

  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)

  // 点击头条跳到对应的书和页
  await leadLink.click()
  await expect(page).toHaveURL(server.url + leadHref!)

  // 收藏某本书的第 4 页（灰度页），头条应切到收藏页且图池右半边仍显示 4 张
  const mainBooks = (await call(`/api/v1/books?library_id=${mainLib.id}&size=10`)).content as { id: string }[]
  const pinnedBookId = mainBooks[0].id
  await call(`/api/rr/v1/books/${pinnedBookId}/pinned-pages/4`, 'PUT')
  await page.goto(server.url + '/')
  await expect(leadLink).toHaveAttribute('href', `/books/${pinnedBookId}?page=4`)
  await expect(leadLink.locator('.source')).toContainText('收藏页 · P 4')
  await expect(poolSection.locator('.pools > div').nth(0).locator(`a[href="/books/${pinnedBookId}?page=4"]`)).toHaveCount(1)
  await expect(rightPins).toHaveCount(4)

  // 受限账号只能看到主库彩页，不能看到私库彩页
  const privBooks = (await call('/api/v1/books?size=20')).content as { id: string; libraryId: string }[]
  const privBookIds = new Set(privBooks.filter(b => b.libraryId !== mainLib.id).map(b => b.id))
  expect(privBookIds.size).toBe(1)

  const fresh = await browser.newContext({
    viewport: page.viewportSize(),
    colorScheme: info.project.use.colorScheme,
    hasTouch: info.project.use.hasTouch,
  })
  try {
    const guest = await fresh.newPage()
    attachListeners(guest)
    await guest.route('**/api/ext/ratings', route => route.fulfill({ json: {} }))
    await guest.route('**/api/ext/display-titles', route => route.fulfill({ json: { version: '1', books: {}, series: {} } }))
    await login(guest, server.url, reader)
    const readerArt = await guest.evaluate(async () => {
      const res = await fetch('/api/rr/v1/home/art?day=2026-12-01&limit=12')
      return res.json()
    }) as { lead: { bookId: string } | null; pool: { bookId: string }[] }
    if (readerArt.lead) expect(privBookIds.has(readerArt.lead.bookId)).toBe(false)
    for (const item of readerArt.pool) {
      expect(privBookIds.has(item.bookId)).toBe(false)
    }
    expect(await guest.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  } finally {
    await fresh.close()
  }

  expect(errors).toEqual([])
})
