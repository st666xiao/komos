import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { createServer, type Server } from 'node:http'
import { dirname, join } from 'node:path'
import { deflateSync, gzipSync } from 'node:zlib'
import { repo, test as baseTest } from './server'

const adminEmail = 'profiles-admin@example.test'
const readerEmail = 'profiles-reader@example.test'
const password = 'Fixture-only-password-42'

function crc32(buf: Buffer): number {
  let c = 0xffffffff
  for (let i = 0; i < buf.length; i++) {
    c ^= buf[i]
    for (let k = 0; k < 8; k++) {
      c = (c >>> 1) ^ (c & 1 ? 0xedb88320 : 0)
    }
  }
  return (c ^ 0xffffffff) >>> 0
}

function pngChunk(type: string, data: Buffer): Buffer {
  const len = Buffer.alloc(4)
  len.writeUInt32BE(data.length, 0)
  const typeBuf = Buffer.from(type, 'ascii')
  const crcBuf = Buffer.alloc(4)
  crcBuf.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])), 0)
  return Buffer.concat([len, typeBuf, data, crcBuf])
}

function makePng(width: number, height: number, rgb: [number, number, number]): Buffer {
  const rowSize = 1 + width * 3
  const raw = Buffer.alloc(rowSize * height)
  for (let y = 0; y < height; y++) {
    const off = y * rowSize
    raw[off] = 0
    for (let x = 0; x < width; x++) {
      const p = off + 1 + x * 3
      raw[p] = rgb[0]
      raw[p + 1] = rgb[1]
      raw[p + 2] = rgb[2]
    }
  }
  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(width, 0)
  ihdr.writeUInt32BE(height, 4)
  ihdr[8] = 8
  ihdr[9] = 2
  const idat = deflateSync(raw)
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    pngChunk('IHDR', ihdr),
    pngChunk('IDAT', idat),
    pngChunk('IEND', Buffer.alloc(0)),
  ])
}

interface MockExternalHandle {
  baseUrl: string
  setPixivFail: (fail: boolean) => void
}

const test = baseTest.extend<{ mockExternal: MockExternalHandle }>({
  mockExternal: async ({}, use) => {
    let pixivFail = false
    let server: Server | undefined
    let baseUrl = ''
    const avatar1001 = makePng(160, 160, [217, 56, 44])
    const avatarEh = makePng(160, 160, [48, 110, 160])
    const avatarKuroi = makePng(120, 120, [40, 40, 48])

    server = createServer((req, res) => {
      const url = new URL(req.url ?? '/', baseUrl || 'http://127.0.0.1')
      if (url.pathname === '/db.raw.json.gz') {
        const payload = {
          version: 6,
          head: { sha: 'ehtag-m7e-rev1' },
          data: [
            {
              namespace: 'artist',
              data: {
                'mizuno mizuno': {
                  name: '水野みずの',
                  intro: `![avatar](${baseUrl}/eh/avatar.png)\n同人作家、插画师，常画夏天的日常故事。`,
                  links: '[Pixiv](https://www.pixiv.net/users/1001)\n[X](https://x.com/mizuno_mz)\n[Fanbox](https://mizuno.fanbox.cc)',
                },
                'kuroi kuro': {
                  name: '黒井くろ',
                  intro: `![avatar](${baseUrl}/eh/kuroi.png)\n社团「くろねこ屋」主笔，专攻短篇日常。`,
                  links: '[Pixiv](https://www.pixiv.net/users/2002)\n[X](https://x.com/kuroi_k)',
                },
                kuroi: {
                  name: '黒井',
                  intro: '另一位名字相近的作家。',
                  links: '[Fanbox](https://kuroi.fanbox.cc)',
                },
                'shiraishi shiro': {
                  name: '白石しろ',
                  intro: '白石测试候选条目。',
                  links: '[Skeb](https://skeb.jp/@shiraishi_s)',
                },
              },
            },
            {
              namespace: 'group',
              data: {
                mizunodou: {
                  name: 'みずのみず堂',
                  intro: '',
                  links: '[DLsite](https://www.dlsite.com/maniax/circle/profile/=/maker_id/RG012345.html)\n[Melonbooks](https://www.melonbooks.co.jp/circle/index.php?circle_id=98765)',
                },
                kuronekoya: {
                  name: 'くろねこ屋',
                  intro: '黒井くろ 所属社团',
                  links: '',
                },
              },
            },
          ],
        }
        const gz = gzipSync(Buffer.from(JSON.stringify(payload), 'utf8'))
        res.writeHead(200, { 'Content-Type': 'application/gzip' })
        res.end(gz)
        return
      }

      if (url.pathname === '/eh/avatar.png') {
        res.writeHead(200, { 'Content-Type': 'image/png' })
        res.end(avatarEh)
        return
      }
      if (url.pathname === '/eh/kuroi.png') {
        res.writeHead(200, { 'Content-Type': 'image/png' })
        res.end(avatarKuroi)
        return
      }
      if (url.pathname === '/pixiv-img/1001.png') {
        res.writeHead(200, { 'Content-Type': 'image/png' })
        res.end(avatar1001)
        return
      }
      if (url.pathname === '/ajax/user/1001') {
        if (pixivFail) {
          res.writeHead(429, { 'Content-Type': 'application/json' })
          res.end(JSON.stringify({ error: true, message: 'Pixiv rate limited (429)' }))
          return
        }
        res.writeHead(200, { 'Content-Type': 'application/json' })
        res.end(JSON.stringify({
          error: false,
          body: {
            userId: '1001',
            name: '水野みずの',
            image: `${baseUrl}/pixiv-img/1001.png`,
            imageBig: `${baseUrl}/pixiv-img/1001.png`,
            comment: 'Pixiv 官方简介：水野みずの，常驻 C 系列同人展。',
            webpage: 'https://mizuno.fanbox.cc',
            social: {
              twitter: { url: 'https://x.com/mizuno_mz' },
            },
          },
        }))
        return
      }
      if (url.pathname === '/ajax/user/2002') {
        res.writeHead(200, { 'Content-Type': 'application/json' })
        res.end(JSON.stringify({
          error: false,
          body: {
            userId: '2002',
            name: '黒井くろ',
            image: '',
            imageBig: '',
            comment: '',
            webpage: '',
            social: [],
          },
        }))
        return
      }
      res.writeHead(404)
      res.end()
    })

    await new Promise<void>(resolve => {
      server!.listen(0, '127.0.0.1', () => resolve())
    })
    const addr = server.address()
    if (!addr || typeof addr === 'string') throw new Error('mockExternal failed to bind')
    baseUrl = `http://127.0.0.1:${addr.port}`

    try {
      await use({
        baseUrl,
        setPixivFail: fail => { pixivFail = fail },
      })
    } finally {
      await new Promise<void>(resolve => server!.close(() => resolve()))
    }
  },
  serverEnv: async ({ mockExternal }, use) => {
    await use({
      KOMGA_RS_EHTAG_DB_URL: `${mockExternal.baseUrl}/db.raw.json.gz`,
      KOMGA_RS_PIXIV_BASE_URL: mockExternal.baseUrl,
      KOMGA_RS_PIXIV_MIN_INTERVAL_MS: '20',
    })
  },
})

async function seed(
  request: APIRequestContext,
  server: { url: string; shelf: string; dbPath: string; dataDir: string },
) {
  const claim = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': adminEmail, 'X-Komga-Password': password },
  })
  expect(claim.ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(adminEmail + ':' + password).toString('base64') }
  async function call<T = any>(path: string, method = 'GET', data?: unknown): Promise<T> {
    const response = await request.fetch(server.url + path, { headers, method, data })
    expect(response.ok(), path + ' ' + response.status()).toBe(true)
    return response.status() === 204 ? (undefined as T) : response.json()
  }

  const root = join(dirname(server.shelf), 'profiles-lib')
  execFileSync('python3', [join(repo, 'web/e2e/generate-creators.py'), root])

  // Append 黒井くろ (with circle くろねこ屋) and 白石しろ (no E-Hentai tags) for candidate workflows.
  execFileSync('python3', [
    '-c',
    `
import sys
from pathlib import Path
from zipfile import ZipFile, ZIP_STORED
root = Path(sys.argv[1])
src = next(root.rglob("*.cbz"))
with ZipFile(src, "r") as zin:
    items = [(n, zin.read(n)) for n in zin.namelist()]
for rel in [
    "くろねこ屋/黒猫ノート/(C105) [くろねこ屋 (黒井くろ)] 黒猫ノート [中文].cbz",
    "白猫亭/白猫日記/(C104) [白猫亭 (白石しろ)] 白猫日記 [中文].cbz",
]:
    p = root / rel
    p.parent.mkdir(parents=True, exist_ok=True)
    with ZipFile(p, "w", compression=ZIP_STORED) as zout:
        for n, d in items:
            zout.writestr(n, d)
`,
    root,
  ])

  await call('/api/v1/libraries', 'POST', { name: '同人書庫', root })

  let books: { id: string; seriesId: string; url: string }[] = []
  await expect.poll(async () => {
    const res = await call<{ content: typeof books }>('/api/v1/books?size=100&media_status=READY')
    books = res.content
    return books.length
  }, { timeout: 30_000 }).toBe(71)

  // Seed ext_book_tag for 水野みずの (artist) and みずのみず堂 (group); leave 黒井くろ and 白石しろ untagged.
  const mizunoBook = books.find(b => b.url.includes('夏の終わりのアクアリウム'))!
  execFileSync('python3', [
    '-c',
    `
import sqlite3, sys
db = sqlite3.connect(sys.argv[1], timeout=10.0)
bid = sys.argv[2]
db.execute("INSERT INTO ext_book_tag(book_id, namespace, value, ord) VALUES (?, 'artist', 'mizuno mizuno', 0)", (bid,))
db.execute("INSERT INTO ext_book_tag(book_id, namespace, value, ord) VALUES (?, 'group', 'mizunodou', 0)", (bid,))
db.commit()
`,
    server.dbPath,
    mizunoBook.id,
  ])

  await call('/api/v2/users', 'POST', {
    email: readerEmail,
    password,
    roles: ['PAGE_STREAMING'],
  })

  return { call, books }
}

async function login(page: Page, url: string, email: string) {
  await page.goto(url + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(url + '/')
}

test('作者与社团资料页面、候选确认、编辑回落、待补名单与管理页入口', async ({ page, browser, server, request, mockExternal }, info) => {
  await seed(request, server)
  const errors: string[] = []
  function observe(target: Page) {
    target.on('pageerror', err => errors.push(err.message))
    target.on('console', msg => {
      if (msg.type() === 'error' && !(/\b503\b/.test(msg.text()) && /\/api\/ext\//.test(msg.location().url))) {
        errors.push(msg.text() + ' ' + msg.location().url)
      }
    })
  }
  observe(page)

  await page.route('**/api/ext/display-titles', route => route.fulfill({ json: { books: {}, series: {} } }))
  await page.route('**/api/ext/ratings', route => route.fulfill({ json: {} }))

  const shots = join(repo, 'docs/progress/shots/m7e')
  async function capture(name: string, target = page) {
    expect(await target.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true)
    if (process.env.M7E_CAPTURE !== '1') return
    await mkdir(shots, { recursive: true })
    await target.evaluate(async () => {
      await document.fonts.ready
      const visible = [...document.images].filter(img => {
        const rect = img.getBoundingClientRect()
        return rect.top < innerHeight && rect.bottom > 0
      })
      await Promise.all(visible.map(img => img.decode().catch(() => {})))
    })
    await target.screenshot({
      path: join(shots, `${info.project.name}-${name}.jpg`),
      type: 'jpeg',
      quality: 80,
      animations: 'disabled',
    })
  }

  await login(page, server.url, adminEmail)

  // 1. 管理页「服务器设置」EhTag 状态、立即同步、重新读取资料库
  await page.goto(server.url + '/admin/settings')
  await expect(page.getByRole('heading', { name: '作者与社团资料' })).toBeVisible()
  await expect(page.getByText('尚未同步')).toBeVisible()
  await page.getByRole('button', { name: '立即同步', exact: true }).click()
  await expect(page.getByRole('status')).toContainText('EhTag 同步完成：6 条词条')
  await expect(page.getByText(/版本 ehtag-m7e-re · 6 条/)).toBeVisible()

  await page.getByRole('button', { name: '重新读取资料库', exact: true }).click()
  await expect(page.getByRole('status')).toContainText('已重新读取资料库：加载 0 份，跳过 0 份')

  // 2. 有资料的作者页（水野みずの）：圆形头像、简介、链接（新窗口 + noopener）、来源小字
  await page.goto(server.url + '/authors/' + encodeURIComponent('水野みずの'))
  const avatarImg = page.locator('.who img.avatar')
  await expect(avatarImg).toBeVisible()
  const avatarStats = await avatarImg.evaluate(el => {
    const img = el as HTMLImageElement
    return {
      radius: getComputedStyle(img).borderRadius,
      loaded: img.complete && img.naturalWidth > 0,
    }
  })
  expect(avatarStats.radius).toBe('50%')
  expect(avatarStats.loaded).toBe(true)
  await expect(page.locator('.bio')).toContainText('Pixiv 官方简介')
  const xLink = page.locator('.links a', { hasText: '@mizuno_mz' })
  await expect(xLink).toHaveAttribute('target', '_blank')
  await expect(xLink).toHaveAttribute('rel', 'noopener noreferrer')
  await expect(page.locator('.src')).toContainText('资料来源：Pixiv')
  await capture('author-profile')

  // 3. 没资料的作者页（黒井くろ）+ 候选确认卡
  await page.goto(server.url + '/authors/' + encodeURIComponent('黒井くろ'))
  await expect(page.locator('.who .avatar.none')).toHaveText('黒')
  await expect(page.locator('.bio')).toHaveCount(0)
  await expect(page.locator('.links')).toHaveCount(0)
  await expect(page.locator('.src')).toHaveCount(0)

  const guessCard = page.locator('.guess')
  await expect(guessCard).toBeVisible()
  await expect(guessCard.locator('.g-row')).toHaveCount(2)
  await expect(guessCard).toContainText('名字完全一致')
  await expect(guessCard).toContainText('词库含社团「くろねこ屋」')
  await capture('author-candidates')

  // 4. 普通用户看不到候选卡、编辑资料和待补资料入口
  const userCtx = await browser.newContext({
    viewport: page.viewportSize()!,
    colorScheme: info.project.name.endsWith('-dark') ? 'dark' : 'light',
  })
  try {
    const userPage = await userCtx.newPage()
    observe(userPage)
    await userPage.route('**/api/ext/display-titles', route => route.fulfill({ json: { books: {}, series: {} } }))
    await userPage.route('**/api/ext/ratings', route => route.fulfill({ json: {} }))
    await login(userPage, server.url, readerEmail)
    await userPage.goto(server.url + '/authors/' + encodeURIComponent('黒井くろ'))
    await expect(userPage.locator('.who .avatar.none')).toHaveText('黒')
    await expect(userPage.locator('.guess')).toHaveCount(0)
    await expect(userPage.getByRole('button', { name: '编辑资料' })).toHaveCount(0)
    await userPage.goto(server.url + '/creators/authors')
    await expect(userPage.getByRole('button', { name: /待补资料/ })).toHaveCount(0)
  } finally {
    await userCtx.close()
  }

  // 5. 拒绝一条候选（消失），接受一条候选（头部出现资料）；全部拒绝后卡片消失
  const weakRow = guessCard.locator('.g-row').filter({ hasText: '名字相近' })
  await weakRow.getByRole('button', { name: '不是', exact: true }).click()
  await expect(guessCard.locator('.g-row')).toHaveCount(1)

  await guessCard.locator('.g-row').first().getByRole('button', { name: '是他', exact: true }).click()
  await expect(guessCard).toHaveCount(0)
  await expect(page.locator('.bio')).toContainText('社团「くろねこ屋」主笔')
  await expect(page.locator('.who img.avatar')).toBeVisible()

  await page.goto(server.url + '/authors/' + encodeURIComponent('白石しろ'))
  await expect(page.locator('.guess .g-row')).toHaveCount(1)
  await page.locator('.guess .g-row').getByRole('button', { name: '不是', exact: true }).click()
  await expect(page.locator('.guess')).toHaveCount(0)

  // 6. 管理员编辑资料：改简介、增删改链接、上传头像预览、Pixiv 失败显示原因、刷新保持、清掉回落 EhTag
  await page.goto(server.url + '/authors/' + encodeURIComponent('水野みずの'))
  await page.locator('.src').getByRole('button', { name: '编辑资料', exact: true }).click()
  const editDlg = page.getByRole('dialog', { name: /编辑作者 \/ 社团资料/ })
  await expect(editDlg).toBeVisible()

  // 触发一次 Pixiv 失败以验收 pixivLastError 显示
  mockExternal.setPixivFail(true)
  await editDlg.getByRole('button', { name: '重新获取 Pixiv', exact: true }).click()
  await expect(editDlg.locator('.cp-pixiv-err')).toContainText('429')
  mockExternal.setPixivFail(false)

  await editDlg.getByLabel('简介').fill('手动编写的水野简介')
  await editDlg.getByRole('button', { name: '+ 添加链接', exact: true }).click()
  await editDlg.locator('.cp-link-url').last().fill('https://fantia.jp/fanclubs/555')
  const customPng = makePng(120, 120, [50, 150, 90])
  await editDlg.locator('input[type="file"]').setInputFiles({
    name: 'custom.png',
    mimeType: 'image/png',
    buffer: customPng,
  })
  await expect(editDlg.locator('img.avatar')).toHaveAttribute('src', /^blob:/)
  await page.locator('.cr-scrim').evaluate(el => { el.scrollTop = 0 })
  await capture('edit-profile-dialog')

  await editDlg.getByRole('button', { name: '保存', exact: true }).click()
  await expect(editDlg).toBeHidden()
  await expect(page.locator('.bio')).toContainText('手动编写的水野简介')
  await expect(page.locator('.links')).toContainText('Fantia')
  await expect(page.locator('.src')).toContainText('我的资料库')

  await page.reload()
  await expect(page.locator('.bio')).toContainText('手动编写的水野简介')
  await expect(page.locator('.links')).toContainText('Fantia')

  // 清掉我的资料 -> 回落到 Pixiv / EhTag 层
  await page.locator('.src').getByRole('button', { name: '编辑资料', exact: true }).click()
  await editDlg.getByRole('button', { name: '清掉我的资料', exact: true }).click()
  await expect(editDlg).toContainText('回落到 Pixiv / EhTag 资料')
  await editDlg.getByRole('button', { name: '确认清除', exact: true }).click()
  await expect(editDlg).toBeHidden()
  await expect(page.locator('.bio')).toContainText('Pixiv 官方简介')
  await expect(page.locator('.src')).toContainText('Pixiv')

  // 7. 社团页（みずのみず堂）：圆形首字 + DLsite/Melonbooks 链接 + 来源小字
  await page.goto(server.url + '/circles/' + encodeURIComponent('みずのみず堂'))
  await expect(page.locator('.who .avatar.none')).toHaveText('み')
  await expect(page.locator('.links')).toContainText('DLsite')
  await expect(page.locator('.links')).toContainText('RG012345')
  await expect(page.locator('.links')).toContainText('Melonbooks')
  await expect(page.locator('.links')).toContainText('circle 98765')
  await expect(page.locator('.src')).toContainText('资料来源：EhTag 词库')

  // 8. 索引页待补资料名单（作者 64 位、社团 64 个，作者/社团各自独立，支持分页、复制与下载 .txt）
  await page.goto(server.url + '/creators/authors')
  const missingAuthorsBtn = page.getByRole('button', { name: '待补资料 64 位', exact: true })
  await expect(missingAuthorsBtn).toBeVisible()
  await missingAuthorsBtn.click()
  const missingDlg = page.getByRole('dialog', { name: /待补资料的作者/ })
  await expect(missingDlg).toBeVisible()
  await expect(missingDlg.locator('.cp-missing-row')).toHaveCount(20)
  await capture('missing-profiles-dialog')

  await missingDlg.getByRole('button', { name: '下一页', exact: true }).click()
  await expect(missingDlg).toContainText('第 2 / 4 页')

  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
  await missingDlg.getByRole('button', { name: '复制名单', exact: true }).click()
  await expect(missingDlg.getByRole('status')).toContainText('已复制全部 64 位名单')

  const [download] = await Promise.all([
    page.waitForEvent('download'),
    missingDlg.getByRole('link', { name: '下载 .txt', exact: true }).click(),
  ])
  expect(download.suggestedFilename()).toBe('missing-authors.txt')
  const stream = await download.createReadStream()
  let txtBody = ''
  if (stream) {
    for await (const chunk of stream) txtBody += chunk.toString('utf8')
  }
  const lines = txtBody.trim().split('\n')
  expect(lines).toHaveLength(64)
  expect(lines).not.toContain('水野みずの')
  expect(lines).not.toContain('黒井くろ')
  expect(lines).toContain('白石しろ')

  await missingDlg.getByRole('button', { name: '关闭', exact: true }).click()
  await expect(missingDlg).toBeHidden()

  // 切到社团标签验证社团待补名单独立
  await page.getByRole('navigation', { name: '书墙与筛选' }).getByRole('link', { name: /社团/ }).click()
  await expect(page).toHaveURL(server.url + '/creators/circles')
  const missingCirclesBtn = page.getByRole('button', { name: '待补资料 64 位', exact: true })
  await expect(missingCirclesBtn).toBeVisible()
  await missingCirclesBtn.click()
  const missingCirclesDlg = page.getByRole('dialog', { name: /待补资料的社团/ })
  await expect(missingCirclesDlg).toBeVisible()
  await expect(missingCirclesDlg).toContainText('FillerCircle_01')
  await expect(missingCirclesDlg).not.toContainText('みずのみず堂')
  await missingCirclesDlg.getByRole('button', { name: '关闭', exact: true }).click()

  expect(errors).toEqual([])
})
