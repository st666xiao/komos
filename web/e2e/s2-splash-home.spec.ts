import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { repo, test } from './server'

test.use({ serverEnv: { KOMGA_RS_ART_DUTY_PERCENT: '100' } })

const admin = 's2-admin@example.test'
const password = 'Fixture-only-password-42'

const GENERATE_PY = `
from pathlib import Path
import struct, sys, zlib
from zipfile import ZIP_STORED, ZipFile

def chunk(kind, payload):
    return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload) & 0xffffffff)

def png(w, h, rgb):
    row = bytes([0]) + bytes(rgb) * w
    rows = row * h
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    return b"\\x89PNG\\r\\n\\x1a\\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")

def make_cbz(path: Path, pages):
    path.parent.mkdir(parents=True, exist_ok=True)
    with ZipFile(path, "w", ZIP_STORED) as z:
        for i, (w, h, rgb) in enumerate(pages, 1):
            z.writestr(f"{i:02d}.png", png(w, h, rgb))

root = Path(sys.argv[1])
# 含相邻等高竖版彩页（02 & 03 均为 480x720 彩色）的书
make_cbz(root / "[社团测试 (画师测试)] 彩页合集A" / "01.cbz", [
    (480, 720, (130, 130, 130)),
    (480, 720, (215, 70, 60)),
    (480, 720, (55, 145, 210)),
    (480, 720, (120, 120, 120)),
])
make_cbz(root / "[社团测试 (画师测试)] 彩页合集B" / "01.cbz", [
    (480, 720, (90, 170, 80)),
    (480, 720, (210, 140, 50)),
    (480, 720, (180, 75, 165)),
    (480, 720, (140, 140, 140)),
])
make_cbz(root / "[社团测试 (画师测试)] 彩页合集C" / "01.cbz", [
    (480, 720, (165, 95, 200)),
    (480, 720, (70, 180, 160)),
    (480, 720, (200, 160, 60)),
    (480, 720, (110, 110, 110)),
])
make_cbz(root / "普通连载测试" / "01.cbz", [
    (480, 720, (100, 100, 100)),
    (480, 720, (200, 80, 90)),
    (480, 720, (90, 120, 200)),
    (480, 720, (120, 120, 120)),
])
`

async function setupData(request: APIRequestContext, url: string) {
  const claim = await request.post(url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': admin, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(admin + ':' + password).toString('base64') }
  async function call(path: string, method = 'GET', data?: unknown) {
    const res = await request.fetch(url + path, { headers, method, data })
    expect(res.ok(), `${method} ${path} -> ${res.status()}`).toBe(true)
    const text = await res.text()
    return text ? JSON.parse(text) : undefined
  }
  const shelf = join(dirname(url.replace('http://', '').replace(':', '_')), 's2-shelf')
  return { call, shelf }
}

async function login(page: Page, url: string) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(admin)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
}

test('S2：冷启动海报墙、旧键迁移、三档开屏与今日刊完整功能全视口验收', async ({ page, server, request }, info) => {
  const { call } = await setupData(request, server.url)
  const shelfDir = join(dirname(server.shelf), 's2-books')
  execFileSync('python3', ['-c', GENERATE_PY, shelfDir])
  await call('/api/v1/libraries', 'POST', { name: 'S2合成漫画', root: shelfDir })

  await expect.poll(
    async () => (await call('/api/v1/books?size=20&media_status=READY&deleted=false')).content.length,
    { timeout: 20_000 },
  ).toBe(4)

  const booksRes = (await call('/api/v1/books?size=20&sort=createdDate,desc')) as {
    content: { id: string; seriesId: string; seriesTitle: string; metadata: { title: string } }[]
  }
  const books = booksRes.content
  for (const [i, b] of books.entries()) {
    await call(`/api/v1/books/${b.id}/metadata`, 'PATCH', {
      title: `${b.seriesTitle || '测试册'}-${i + 1}`,
      titleLock: true,
      authors: [{ name: '画师测试', role: 'penciller' }],
      authorsLock: true,
      tags: ['全彩', '日常'],
      tagsLock: true,
    })
  }
  const progressBook = books[3]!
  await call(`/api/v1/books/${progressBook.id}/read-progress`, 'PATCH', { page: 2 })
  await call(`/api/v1/books/${books[2]!.id}/read-progress`, 'PATCH', { page: 4, completed: true })

  // 等待后台 A15 采样完成，便于头条展示多条与彩页
  await expect.poll(
    async () => {
      const art = await call('/api/rr/v1/home/art?limit=12')
      return Boolean(art.lead && art.pool.length >= 2)
    },
    { timeout: 30_000 },
  ).toBe(true)

  const errors: string[] = []
  page.on('console', msg => {
    if (msg.type() === 'error' && !/503/.test(msg.text())) {
      errors.push(msg.text())
    }
  })
  page.on('pageerror', err => errors.push(err.message))

  const shouldCapture =
    process.env.S2_CAPTURE === '1' &&
    ['1440x900-light', '1440x900-dark', '390x844-light', '390x844-dark'].includes(info.project.name)
  const shotsDir = join(repo, 'docs/progress/shots/s2')
  async function snap(name: string) {
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    if (shouldCapture) {
      await mkdir(shotsDir, { recursive: true })
      await page.screenshot({
        path: join(shotsDir, `${info.project.name}-${name}.png`),
        animations: 'disabled',
      })
    }
  }

  // Mock 外站评分：前两本共享同一作品键 w 以验证榜栏版本合并
  await page.route('**/api/ext/ratings', route =>
    route.fulfill({
      json: {
        [books[0]!.id]: { eh: 4.9, w: 'work-shared-1' },
        [books[1]!.id]: { eh: 4.5, w: 'work-shared-1' },
        [books[2]!.id]: { eh: 4.3, w: 'work-single-2' },
      },
    }),
  )
  await page.route('**/api/ext/display-titles', route =>
    route.fulfill({ json: { version: '1', books: {}, series: {} } }),
  )

  // 1. 冷启动登录页：内置 7 张图海报墙，无模糊背景，图片不放大
  await page.goto(server.url + '/login')
  const loginArt = page.locator('.art[data-posters="bundled"][data-stage="wall"]')
  await expect(loginArt).toBeVisible()
  await expect(loginArt.locator('.poster-wall__hero img').first()).toBeVisible()
  const blurCheck = await loginArt.evaluate(el => {
    const imgs = [...el.querySelectorAll('img')]
    return imgs.every(img => getComputedStyle(img).filter === 'none')
  })
  expect(blurCheck).toBe(true)
  await snap('login-wall')

  // 2. 登录前写入旧 localStorage 键，验证首次登录迁入用户偏好并在 /me/display 回显
  await page.evaluate(() => {
    localStorage.setItem('komga.splash.mode', 'first')
    localStorage.setItem('komga.dailyArt.coversOnly', 'true')
    localStorage.setItem('komga.login.wall.enabled', 'false')
  })
  await login(page, server.url)

  await expect.poll(async () => {
    const prefs = await page.evaluate(async () => {
      const r = await fetch('/api/rr/v1/preferences')
      return r.json()
    })
    return `${prefs.splashMode}:${prefs.dailyArtCoversOnly}:${prefs.loginWallEnabled}`
  }).toBe('first:true:false')

  await page.goto(server.url + '/me/display')
  const splashSelect = page.getByLabel('开屏动画')
  const coversSwitch = page.getByRole('switch', { name: '只用封面' })
  const wallSwitch = page.getByRole('switch', { name: '登录海报墙' })
  await expect(splashSelect).toHaveValue('first')
  await expect(coversSwitch).toHaveAttribute('aria-checked', 'true')
  await expect(wallSwitch).toHaveAttribute('aria-checked', 'false')
  await expect(page.locator('.g5-savebar .meta')).toContainText('没有未保存的改动')

  // 切回默认 home + 开启登录海报墙 + 关闭只用封面
  await splashSelect.selectOption('home')
  await expect(splashSelect).toHaveValue('home')
  await coversSwitch.click()
  await expect(coversSwitch).toHaveAttribute('aria-checked', 'false')
  await wallSwitch.click()
  await expect(wallSwitch).toHaveAttribute('aria-checked', 'true')

  // 开屏画面：默认海报，选择记到账号里；「看一眼」停到点一下为止
  const styleRow = page.getByTestId('splash-style-row')
  const styleSelect = page.getByLabel('开屏画面')
  await expect(styleSelect).toHaveValue('poster')
  await styleSelect.selectOption('daily')
  await expect.poll(async () => (await page.request.get(server.url + '/api/rr/v1/preferences')).json().then(p => p.splashStyle)).toBe('daily')
  await styleSelect.selectOption('poster')
  await expect.poll(async () => (await page.request.get(server.url + '/api/rr/v1/preferences')).json().then(p => p.splashStyle)).toBe('poster')
  await styleRow.getByRole('button', { name: '看一眼' }).click()
  const preview = page.locator('.splash-screen--full[role="status"]')
  await expect(preview).toBeVisible()
  await preview.dispatchEvent('pointerdown')
  await expect(preview).toBeHidden({ timeout: 3000 })
  await expect(page).toHaveURL(server.url + '/me/display')

  // 3. SPA 返回首页触发约 1 秒 brief 开屏，点击跳过不穿透，8 秒冷却期不重复放
  if (info.project.use.hasTouch) {
    await page.getByRole('navigation', { name: '底部导航' }).getByRole('link', { name: '今日刊', exact: true }).click()
  } else {
    await page.locator('.top').getByRole('link', { name: /Komos|今日刊/ }).first().click()
  }
  await expect(page).toHaveURL(server.url + '/')
  const briefSplash = page.locator('.splash-screen--brief[role="status"]')
  await expect(briefSplash).toBeVisible()
  await briefSplash.dispatchEvent('pointerdown')
  await expect(briefSplash).toBeHidden({ timeout: 3000 })

  // 冷却期内去往搜索页再回首页，不应再次出现开屏
  await page.goto(server.url + '/search')
  await page.waitForTimeout(100)
  if (info.project.use.hasTouch) {
    await page.getByRole('navigation', { name: '底部导航' }).getByRole('link', { name: '今日刊', exact: true }).click()
  } else {
    await page.locator('.top').getByRole('link', { name: /Komos|今日刊/ }).first().click()
  }
  await expect(page).toHaveURL(server.url + '/')
  await expect(page.locator('.splash-screen')).toHaveCount(0)

  // 4. 验证 full 开屏（清除 seen 刷新）与阅读器不放开屏
  await page.evaluate(() => sessionStorage.removeItem('komga.splash.seen'))
  await page.reload()
  const fullSplash = page.locator('.splash-screen--full[role="status"]')
  await expect(fullSplash).toBeVisible()
  await expect(fullSplash.getByText('点击跳过')).toBeAttached()
  await fullSplash.dispatchEvent('pointerdown')
  await expect(fullSplash).toBeHidden({ timeout: 3000 })

  await page.evaluate(() => sessionStorage.removeItem('komga.splash.seen'))
  await page.goto(server.url + `/books/${books[0]!.id}/read`)
  await expect(page.locator('.splash-screen')).toHaveCount(0)

  // 5. 回到首页验收全部今日刊功能
  await page.evaluate(() => sessionStorage.setItem('komga.splash.seen', '1'))
  await page.goto(server.url + '/')
  await expect(page.locator('.mast-say')).toContainText('近 7 天新到 4 本')
  await expect(page.locator('.mast-say')).toContainText('1 本没读完')

  // 书库卡数量 & 快捷入口
  await expect(page.locator('.lib-card').first()).toContainText('4 本')
  for (const label of ['全部书库', '合集', '馆藏榜', '筛书', '清单']) {
    await expect(page.locator('.quick').getByRole('link', { name: label })).toBeVisible()
  }

  // 头条：双单页拼跨页（右到左：page 3 在左，page 2 在右）、多条轮换、双按钮
  const lead = page.locator('.lead')
  await expect(lead.locator('.lead-pair')).toBeVisible({ timeout: 10_000 })
  const pairImgs = lead.locator('.lead-pair img')
  await expect(pairImgs).toHaveCount(2)
  await expect(pairImgs.nth(0)).toHaveAttribute('src', /\/pages\/3\/thumbnail$/)
  await expect(pairImgs.nth(1)).toHaveAttribute('src', /\/pages\/2\/thumbnail$/)
  await expect(lead.locator('.source')).toContainText('彩色跨页 · P 2–3')
  await expect(lead.getByRole('link', { name: '从这一页开始读' })).toBeVisible()
  await expect(lead.getByRole('link', { name: '详情' })).toBeVisible()
  if (!info.project.use.hasTouch) {
    await expect(lead.locator('.lead-collage .lead-tile')).toHaveCount(2)
  }
  const secondPageBtn = lead.locator('.lead-page-btn').nth(1)
  await expect(secondPageBtn).toBeVisible()
  await secondPageBtn.click()
  await expect(lead.locator('.lead-counter')).toContainText('02 /')

  // 接着读：N 本未完 + 相对时间
  const cont = page.getByRole('region', { name: '接着读' })
  await expect(cont.getByRole('link', { name: /1 本未完/ })).toBeVisible()
  await expect(cont.locator('.continue-ago')).toContainText('今天')

  // 今日一册：一行资料 + 推荐理由 + 换一本
  const pickSec = page.getByRole('region', { name: '今日一册' })
  await expect(pickSec.locator('.pick-meta')).toContainText('4 页')
  await expect(pickSec.locator('.pick-why')).toBeVisible()
  const beforeTitle = await pickSec.locator('.pick b').textContent()
  await pickSec.getByRole('button', { name: '换一本' }).click()
  const afterTitle = await pickSec.locator('.pick b').textContent()
  expect(afterTitle).not.toBe(beforeTitle)

  await snap('home-top')

  // 榜栏小行：作者与版本合并标记
  const rankSec = page.getByRole('region', { name: '馆藏榜' })
  await expect(rankSec.locator('.rank-author').first()).toContainText('画师测试')
  await expect(rankSec.locator('.rank-versions-btn').first()).toContainText('另有 1 个版本')

  // 今日标签：本数与看全部
  const tagSec = page.getByRole('region', { name: '今日标签' })
  await expect(tagSec.locator('.tag-num').first()).toContainText('4')
  await expect(tagSec.locator('.tag-pane a').first()).toContainText('看全部 4 本')

  // 新到（分组、本数、新气泡）与作者专栏（扇形 3 封面、馆藏与没读）
  const newSec = page.locator('.arrivals-wrap')
  await expect(newSec.locator('.day-head')).toContainText('今天')
  await expect(newSec.locator('.day-count').first()).toContainText('4 本')
  await expect(newSec.locator('.new-bubble').first()).toContainText('新')
  await expect(newSec.getByRole('link', { name: '全部 →', exact: true })).toBeVisible()

  const makerSec = page.locator('.maker-spot')
  await expect(makerSec).toBeVisible()
  await expect(makerSec.locator('.fan-item')).toHaveCount(3)
  await expect(makerSec).toContainText('馆藏 4 本 · 没读 3 本')
  await makerSec.scrollIntoViewIfNeeded()
  await snap('home-lower')

  // 6. 切回单图 KenBurns 舞台后退出登录验证
  await page.goto(server.url + '/me/display')
  await page.getByRole('switch', { name: '登录海报墙' }).click()
  await expect(page.getByRole('switch', { name: '登录海报墙' })).toHaveAttribute('aria-checked', 'false')

  if (info.project.use.hasTouch) {
    await page.getByRole('navigation', { name: '底部导航' }).getByRole('link', { name: '我的' }).click()
    await page.locator('.me-room .side').getByRole('button', { name: '退出登录' }).click()
  } else {
    await page.locator('.acct > button').click()
    await page.locator('#acct-menu').getByRole('button', { name: '退出登录' }).click()
  }
  await expect(page).toHaveURL(server.url + '/login')
  const singleStage = page.locator('.art[data-stage="single"]')
  await expect(singleStage).toBeVisible()
  const singleImg = singleStage.locator('.kenburns-renderer__media img').first()
  await expect(singleImg).toBeVisible()
  const noUpscale = await singleImg.evaluate(img => {
    const el = img as HTMLImageElement
    const rect = el.getBoundingClientRect()
    return el.naturalWidth > 0 && rect.width <= el.naturalWidth + 0.5 && rect.height <= el.naturalHeight + 0.5
  })
  expect(noUpscale).toBe(true)
  await snap('login-single')

  expect(errors).toEqual([])
})
