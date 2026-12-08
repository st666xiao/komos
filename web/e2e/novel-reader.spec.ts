import { expect, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import {
  addNovelBookViaApi,
  attachNovelErrorMonitors,
  basicAuthHeader,
  claimAndSeedNovelUsers,
  importSourcesViaApi,
  loginViaUi,
  novelAdminEmail,
} from './novel-helpers'
import { startMockNovelSite } from './novel-mock-site'
import { repo, test } from './server'

async function captureL2c(page: Page, projectName: string, stateName: 'closed' | 'toc' | 'clean') {
  const noOverflow = await page.evaluate(
    () => document.documentElement.scrollWidth <= document.documentElement.clientWidth,
  )
  expect(noOverflow, `${projectName}-${stateName} 出现横向滚动条`).toBe(true)
  if (process.env.L2C_CAPTURE !== '1') return
  const dir = join(repo, 'docs/progress/shots/l2c')
  await mkdir(dir, { recursive: true })
  await page.evaluate(async () => {
    await document.fonts.ready
  })
  await page.screenshot({
    path: join(dir, `${projectName}-${stateName}.jpg`),
    type: 'jpeg',
    quality: 80,
    animations: 'disabled',
  })
}

async function seedNovelSourcesAndBook(request: Parameters<typeof claimAndSeedNovelUsers>[0], serverUrl: string) {
  const mockSite = await startMockNovelSite()
  await claimAndSeedNovelUsers(request, serverUrl)
  const sources = mockSite.buildPrimarySources().filter(s => ['青灯阁', '长街书屋'].includes(String(s.bookSourceName)))
  await importSourcesViaApi(request, serverUrl, sources)
  const book = await addNovelBookViaApi(request, serverUrl, {
    sourceUrl: `${mockSite.baseUrl}#a`,
    bookUrl: `${mockSite.baseUrl}/book/1?site=a`,
    name: '蛊真人',
    author: '蛊真人',
  })
  return { mockSite, book }
}

test.describe('小说阅读器 L2c 验收', () => {
  test.use({
    serverEnv: {
      KOMGA_RS_NOVEL_ENABLED: 'true',
      KOMGA_RS_NOVEL_ALLOW_PRIVATE_NETWORKS: 'true',
      KOMGA_RS_NOVEL_SEARCH_TIMEOUT_SECS: '3',
    },
  })

  test('阅读进度恢复、跨章翻页、标尺跳章与缓存绿条', async ({ page, server, request }, info) => {
    test.setTimeout(90_000)
    const { mockSite, book } = await seedNovelSourcesAndBook(request, server.url)
    const { consoleErrors, pageErrors } = await attachNovelErrorMonitors(page)
    try {
      await loginViaUi(page, server.url, novelAdminEmail)

      await page.goto(server.url + `/novel/books/${encodeURIComponent(book.id)}`)
      await page.getByRole('link', { name: /开始阅读|接着读/ }).click()
      await expect(page).toHaveURL(new RegExp(`/novel/books/${book.id}/read/1$`))
      await expect(page.locator('.nr-article')).toContainText('这是来自a的第1章正文内容')

      await captureL2c(page, info.project.name, 'closed')

      // 翻过第 1 章末页，自动进入第 2 章
      for (let i = 0; i < 20; i++) {
        const url = page.url()
        if (url.endsWith('/read/2')) break
        if (info.project.use.hasTouch && i === 0) {
          const box = await page.locator('.nr-stage').boundingBox()
          expect(box).not.toBeNull()
          await page.mouse.move(box!.x + box!.width * 0.8, box!.y + box!.height * 0.5)
          await page.mouse.down()
          await page.mouse.move(box!.x + box!.width * 0.15, box!.y + box!.height * 0.5, { steps: 6 })
          await page.mouse.up()
        } else {
          await page.keyboard.press('ArrowRight')
        }
        await page.waitForTimeout(80)
      }
      await expect(page).toHaveURL(new RegExp(`/novel/books/${book.id}/read/2$`))
      await expect(page.locator('.nr-article')).toContainText('这是来自a的第2章正文内容')

      // 在第 2 章内再翻一页，产生章内偏移
      await page.keyboard.press('ArrowRight')
      await expect.poll(async () => {
        const offset = await page.locator('.novel-reader').getAttribute('data-chapter-offset')
        return Number(offset ?? '0')
      }).toBeGreaterThan(0)
      const savedOffset = Number(await page.locator('.novel-reader').getAttribute('data-chapter-offset'))

      // 等待后 5 章预取完成并在标尺显示绿条和「● 后 5 章已缓存」
      await expect(page.locator('.nr-ruler-foot')).toContainText(/后 \d+ 章已缓存/, { timeout: 15_000 })
      const cachedRatio = await page.evaluate(() => {
        const track = document.querySelector('.nr-ruler-track')!.getBoundingClientRect()
        const bar = document.querySelector('.nr-ruler-cached')!.getBoundingClientRect()
        return bar.width / track.width
      })
      expect(cachedRatio).toBeGreaterThan(0)

      // 离开阅读页回书架，检查进度变化，再点「接着读」回到上次章内位置
      await expect(page.locator('.nr-sync')).toHaveAttribute('data-sync', 'synced')
      await page.goto(server.url + '/novel')
      await expect(page.locator('.hero')).toContainText('第 2 章')
      await page.locator('.hero').getByRole('link', { name: /接着读/ }).click()
      await expect(page).toHaveURL(new RegExp(`/novel/books/${book.id}/read/2$`))
      await expect.poll(async () => {
        const offset = await page.locator('.novel-reader').getAttribute('data-chapter-offset')
        return Number(offset ?? '0')
      }).toBe(savedOffset)

      // 核对标尺绿条比例与目录里「缓」的数量一致
      await page.getByRole('button', { name: /目录/ }).click()
      const tocDrawer = page.locator('.nr-drawer')
      await expect(tocDrawer).toBeVisible()
      const cachedInToc = await tocDrawer.locator('.nr-toc a .c').count()
      expect(cachedInToc).toBeGreaterThanOrEqual(5)
      expect(Math.abs(cachedRatio - cachedInToc / 120)).toBeLessThan(0.03)
      await page.getByRole('button', { name: '关闭' }).click()

      // 点击标尺跳章
      const trackBox = await page.locator('.nr-ruler-track').boundingBox()
      expect(trackBox).not.toBeNull()
      await page.mouse.click(trackBox!.x + trackBox!.width * 0.5, trackBox!.y + trackBox!.height * 0.5)
      await expect(page).not.toHaveURL(new RegExp(`/read/2$`))

      expect(pageErrors).toEqual([])
      expect(consoleErrors).toEqual([])
    } finally {
      await mockSite.close()
    }
  })

  test('目录抽屉、换源与单章换源', async ({ page, server, request }, info) => {
    test.setTimeout(90_000)
    const { mockSite, book } = await seedNovelSourcesAndBook(request, server.url)
    const { consoleErrors, pageErrors } = await attachNovelErrorMonitors(page)
    try {
      await loginViaUi(page, server.url, novelAdminEmail)

      await page.goto(server.url + `/novel/books/${encodeURIComponent(book.id)}/read/71`)
      await expect(page.locator('.nr-article')).toContainText('第 70 章')

      await page.getByRole('button', { name: /目录/ }).click()
      const drawer = page.locator('.nr-drawer')
      await expect(drawer).toBeVisible()
      await expect(drawer.locator('.nr-toc-vol')).toHaveCount(2)
      await expect(drawer.locator('.nr-toc a.now')).toContainText('第 70 章')

      // 验证打开目录时当前章自动滚入可视区域
      const inView = await drawer.locator('.nr-toc a.now').evaluate(el => {
        const body = el.closest('.nr-dbody')!.getBoundingClientRect()
        const item = el.getBoundingClientRect()
        return item.top >= body.top - 4 && item.bottom <= body.bottom + 4
      })
      expect(inView).toBe(true)

      // 宽屏时抽屉打开不遮挡正文
      if ((info.project.use.viewport?.width ?? 0) >= 1100) {
        const noOverlap = await page.evaluate(() => {
          const article = document.querySelector('.nr-article')!.getBoundingClientRect()
          const drawerRect = document.querySelector('.nr-drawer')!.getBoundingClientRect()
          return article.right <= drawerRect.left + 2
        })
        expect(noOverlap).toBe(true)
      }

      await captureL2c(page, info.project.name, 'toc')

      // 切到换源抽屉：先测「只这一章」
      await drawer.getByRole('tab', { name: '换源' }).click()
      await expect(drawer.getByText('青灯阁')).toBeVisible()
      const swapAltRow = drawer.locator('.nr-swap-row', { hasText: '长街书屋' })
      await expect(swapAltRow).toBeVisible({ timeout: 10_000 })
      await drawer.getByRole('button', { name: '试一下' }).click()
      await expect(page.locator('.nr-article')).toContainText('这是来自b的第70章正文内容', { timeout: 10_000 })
      await expect(page.locator('.nr-mast-line')).toContainText('青灯阁')

      // 再点击「换」整书换源到长街书屋，停在同一章
      await swapAltRow.getByRole('button', { name: '换', exact: true }).click()
      await expect(page.locator('.nr-mast-line')).toContainText('长街书屋', { timeout: 10_000 })
      await expect(page.locator('.nr-article')).toContainText('第 70 章')

      expect(pageErrors).toEqual([])
      expect(consoleErrors).toEqual([])
    } finally {
      await mockSite.close()
    }
  })

  test('抽屉换源目录核对与假源确认', async ({ page, server, request }) => {
    test.setTimeout(90_000)
    const mockSite = await startMockNovelSite()
    const { consoleErrors, pageErrors } = await attachNovelErrorMonitors(page)
    try {
      await claimAndSeedNovelUsers(request, server.url)
      const primary = mockSite.buildPrimarySources().filter(s => ['青灯阁', '长街书屋'].includes(String(s.bookSourceName)))
      await importSourcesViaApi(request, server.url, [...primary, mockSite.buildFakeTocSource()])
      const book = await addNovelBookViaApi(request, server.url, {
        sourceUrl: `${mockSite.baseUrl}#a`,
        bookUrl: `${mockSite.baseUrl}/book/1?site=a`,
        name: '蛊真人',
        author: '蛊真人',
      })
      await loginViaUi(page, server.url, novelAdminEmail)

      await page.goto(server.url + `/novel/books/${encodeURIComponent(book.id)}/read/10`)
      await expect(page.locator('.nr-article')).toContainText('第 10 章')
      await page.getByRole('button', { name: '换源', exact: true }).click()
      const drawer = page.locator('.nr-drawer')
      await expect(drawer).toBeVisible()

      const realRow = drawer.locator('.nr-swap-row', { hasText: '长街书屋' })
      const fakeRow = drawer.locator('.nr-swap-row', { hasText: '假目录图搜' })
      await expect(realRow).toContainText('目录对得上', { timeout: 15_000 })
      await expect(fakeRow).toContainText('目录对不上', { timeout: 15_000 })

      // 假源排在真源后面
      const rowTexts = await drawer.locator('.nr-swap-row').allInnerTexts()
      const realPos = rowTexts.findIndex(t => t.includes('长街书屋'))
      const fakePos = rowTexts.findIndex(t => t.includes('假目录图搜'))
      expect(fakePos).toBeGreaterThan(realPos)

      // 点「换」出现行内确认，抽屉无横向溢出
      await fakeRow.getByRole('button', { name: '换', exact: true }).click()
      await expect(fakeRow).toContainText('目录对不上：')
      await expect(fakeRow.getByRole('button', { name: '仍然换' })).toBeVisible()
      await expect(fakeRow.getByRole('button', { name: '算了' })).toBeVisible()
      const noDrawerOverflow = await drawer.locator('.nr-dbody').evaluate(
        el => el.scrollWidth <= el.clientWidth + 1,
      )
      expect(noDrawerOverflow).toBe(true)

      // 点「算了」后书源没变
      await fakeRow.getByRole('button', { name: '算了' }).click()
      await expect(fakeRow.getByRole('button', { name: '仍然换' })).toHaveCount(0)
      await expect(page.locator('.nr-mast-line')).toContainText('青灯阁')

      // 真源一键换成功（长街书屋多一章楔子，路由会切到 /read/11 并重挂载阅读器）
      await realRow.getByRole('button', { name: '换', exact: true }).click()
      await expect(page).toHaveURL(/\/read\/11$/, { timeout: 10_000 })
      await expect(page.locator('.nr-mast-line')).toContainText('长街书屋', { timeout: 10_000 })

      // 再次打开抽屉点假源「仍然换」能换过去
      await page.getByRole('button', { name: '换源', exact: true }).click()
      await expect(drawer).toBeVisible()
      await expect(drawer.getByRole('button', { name: '重新测速' })).toBeEnabled({ timeout: 15_000 })
      const fakeRowAfter = drawer.locator('.nr-swap-row', { hasText: '假目录图搜' })
      await expect(fakeRowAfter).toContainText('目录对不上', { timeout: 15_000 })
      await fakeRowAfter.getByRole('button', { name: '换', exact: true }).click()
      await expect(fakeRowAfter.getByRole('button', { name: '仍然换' })).toBeVisible()
      await fakeRowAfter.getByRole('button', { name: '仍然换' }).click()
      await expect(page.locator('.nr-mast-line')).toContainText('假目录图搜', { timeout: 10_000 })

      expect(pageErrors).toEqual([])
      expect(consoleErrors).toEqual([])
    } finally {
      await mockSite.close()
    }
  })

  test('候选陆续出现、点中的行不移位', async ({ page, server, request }) => {
    test.setTimeout(90_000)
    const mockSite = await startMockNovelSite()
    const { consoleErrors, pageErrors } = await attachNovelErrorMonitors(page)
    try {
      await claimAndSeedNovelUsers(request, server.url)
      const primary = mockSite.buildPrimarySources()
      const currentSrc = primary.find(s => s.bookSourceName === '青灯阁')!
      const delayedRealSrc = {
        ...primary.find(s => s.bookSourceName === '长街书屋')!,
        searchUrl: `${mockSite.baseUrl}/search?site=b&delayMs=1400&q={{key}}`,
      }
      const fastFakeSrc = mockSite.buildFakeTocSource()
      await importSourcesViaApi(request, server.url, [currentSrc, delayedRealSrc, fastFakeSrc])

      const book = await addNovelBookViaApi(request, server.url, {
        sourceUrl: `${mockSite.baseUrl}#a`,
        bookUrl: `${mockSite.baseUrl}/book/1?site=a`,
        name: '蛊真人',
        author: '蛊真人',
      })
      await loginViaUi(page, server.url, novelAdminEmail)

      await page.goto(server.url + `/novel/books/${encodeURIComponent(book.id)}/read/10`)
      await expect(page.locator('.nr-article')).toContainText('第 10 章')
      await page.getByRole('button', { name: '换源', exact: true }).click()

      const drawer = page.locator('.nr-drawer')
      await expect(drawer).toBeVisible()

      // 早到的候选先出现时立刻点击「换」，此时延迟的「长街书屋」尚未到达
      const fakeRow = drawer.locator('.nr-swap-row', { hasText: '假目录图搜' })
      await expect(fakeRow).toBeVisible({ timeout: 10_000 })
      await fakeRow.getByRole('button', { name: '换', exact: true }).click()
      await expect(fakeRow.getByRole('button', { name: '仍然换' })).toBeVisible({ timeout: 10_000 })

      const beforeRows = await drawer.locator('.nr-swap-row').allInnerTexts()
      const clickedIndexBefore = beforeRows.findIndex(t => t.includes('假目录图搜'))
      expect(clickedIndexBefore).toBe(0)

      // 等待延迟的更高排名候选「长街书屋」到达且测速结束
      const delayedRow = drawer.locator('.nr-swap-row', { hasText: '长街书屋' })
      await expect(delayedRow).toBeVisible({ timeout: 15_000 })
      await expect(drawer.getByRole('button', { name: '重新测速' })).toBeEnabled({ timeout: 15_000 })

      // 已点中的行必须停在原位，不被后到的更高排序候选挤下去
      const afterRows = await drawer.locator('.nr-swap-row').allInnerTexts()
      const clickedIndexAfter = afterRows.findIndex(t => t.includes('假目录图搜'))
      const delayedIndexAfter = afterRows.findIndex(t => t.includes('长街书屋'))
      expect(clickedIndexAfter).toBe(clickedIndexBefore)
      expect(delayedIndexAfter).toBeGreaterThan(clickedIndexAfter)

      expect(pageErrors).toEqual([])
      expect(consoleErrors).toEqual([])
    } finally {
      await mockSite.close()
    }
  })

  test('只这一章点假源，提示目录对不上、正文没变', async ({ page, server, request }) => {
    test.setTimeout(90_000)
    const mockSite = await startMockNovelSite()
    const { consoleErrors, pageErrors } = await attachNovelErrorMonitors(page)
    try {
      await claimAndSeedNovelUsers(request, server.url)
      const primary = mockSite.buildPrimarySources().filter(s => s.bookSourceName === '青灯阁')
      await importSourcesViaApi(request, server.url, [...primary, mockSite.buildShortFakeTocSource()])
      const book = await addNovelBookViaApi(request, server.url, {
        sourceUrl: `${mockSite.baseUrl}#a`,
        bookUrl: `${mockSite.baseUrl}/book/1?site=a`,
        name: '蛊真人',
        author: '蛊真人',
      })
      await loginViaUi(page, server.url, novelAdminEmail)

      await page.goto(server.url + `/novel/books/${encodeURIComponent(book.id)}/read/10`)
      await expect(page.locator('.nr-article')).toContainText('这是来自a的第10章正文内容')
      await page.getByRole('button', { name: '换源', exact: true }).click()

      const drawer = page.locator('.nr-drawer')
      await expect(drawer).toBeVisible()
      const fromSelect = drawer.locator('select[aria-label="选择单章书源"]')
      await expect(fromSelect).toBeEnabled({ timeout: 15_000 })
      const fakeOptValue = await fromSelect.locator('option', { hasText: '百度图搜假源' }).getAttribute('value')
      expect(fakeOptValue).toBeTruthy()
      await fromSelect.selectOption(fakeOptValue!)

      await drawer.getByRole('button', { name: '试一下' }).click()
      await expect(page.locator('.nr-toast')).toContainText('目录对不上', { timeout: 10_000 })
      await expect(drawer.locator('.nr-override-bar')).toHaveCount(0)
      await expect(page.locator('.nr-article')).toContainText('这是来自a的第10章正文内容')

      expect(pageErrors).toEqual([])
      const unexpectedConsoleErrors = consoleErrors.filter(
        e => !(e.includes('409 (Conflict)') && e.includes('/from-source')),
      )
      expect(unexpectedConsoleErrors).toEqual([])
    } finally {
      await mockSite.close()
    }
  })

  test('净化规则生效、关闭恢复与繁简置灰', async ({ page, server, request }, info) => {
    test.setTimeout(90_000)
    const { mockSite, book } = await seedNovelSourcesAndBook(request, server.url)
    const { consoleErrors, pageErrors } = await attachNovelErrorMonitors(page)
    try {
      await loginViaUi(page, server.url, novelAdminEmail)

      await page.goto(server.url + `/novel/books/${encodeURIComponent(book.id)}/read/1`)
      await expect(page.locator('.nr-article')).toContainText('请记住本站域名测试广告尾巴。')

      await page.getByRole('button', { name: /净化/ }).click()
      const drawer = page.locator('.nr-drawer')
      await expect(drawer).toBeVisible()

      const s2tRow = drawer.locator('.nr-rule', { hasText: '繁体转简体' })
      await expect(s2tRow).toContainText('暂不支持')
      await expect(s2tRow.locator('button[role="switch"]')).toBeDisabled()
      await expect(drawer).toContainText('这一章去掉了 0 处')

      await drawer.getByLabel('规则名称').fill('去掉测试广告尾巴')
      await drawer.getByLabel('匹配正则或文本').fill('请记住本站域名测试广告尾巴。')
      await drawer.getByLabel('替换成').fill('')
      await drawer.getByRole('button', { name: '添加本书规则' }).click()

      await expect(page.locator('.nr-article')).not.toContainText('请记住本站域名测试广告尾巴。', { timeout: 10_000 })
      await expect(drawer).toContainText('这一章去掉了 2 处')
      await captureL2c(page, info.project.name, 'clean')

      const addedRule = drawer.locator('.nr-rule', { hasText: '去掉测试广告尾巴' })
      await addedRule.locator('button[role="switch"]').click()
      await expect(page.locator('.nr-article')).toContainText('请记住本站域名测试广告尾巴。', { timeout: 10_000 })
      await expect(drawer).toContainText('这一章去掉了 0 处')

      expect(pageErrors).toEqual([])
      expect(consoleErrors).toEqual([])
    } finally {
      await mockSite.close()
    }
  })

  test('与 EPUB 阅读器共用排版设置与 GBK TXT 阅读', async ({ page, server, request }) => {
    test.setTimeout(90_000)
    await claimAndSeedNovelUsers(request, server.url)

    // 1. 生成 EPUB 并从 EPUB 阅读器排版面板改字号为 24
    const epubRoot = join(dirname(server.shelf), 'epub-shared-prefs')
    execFileSync('python3', [join(repo, 'web/e2e/generate-epub.py'), epubRoot])
    const authHeaders = basicAuthHeader(novelAdminEmail)
    const libRes = await request.post(server.url + '/api/v1/libraries', {
      headers: authHeaders,
      data: { name: 'EPUB 共享设置库', root: epubRoot },
    })
    expect(libRes.ok()).toBe(true)

    let lighthouseId = ''
    await expect.poll(async () => {
      const res = await request.get(server.url + '/api/v1/books?size=20&media_status=READY', { headers: authHeaders })
      if (!res.ok()) return ''
      const data = await res.json() as { content: Array<{ id: string; name: string; metadata: { title: string } }> }
      const hit = data.content.find(b => (b.metadata.title || b.name) === '灯塔与船票')
      lighthouseId = hit?.id ?? ''
      return lighthouseId
    }, { timeout: 20_000 }).not.toBe('')

    const { consoleErrors, pageErrors } = await attachNovelErrorMonitors(page)
    await loginViaUi(page, server.url, novelAdminEmail)

    await page.goto(server.url + `/books/${encodeURIComponent(lighthouseId)}/read/epub`)
    await expect(page.locator('.epub-reader')).toHaveAttribute('data-ready', 'true', { timeout: 20_000 })
    await page.getByRole('button', { name: '排版' }).click()
    await page.getByRole('slider', { name: '字号' }).fill('24')
    await expect.poll(async () => {
      const res = await request.get(server.url + '/api/rr/v1/preferences', { headers: authHeaders })
      const prefs = await res.json() as { epubReader?: { fontSize?: number } }
      return prefs.epubReader?.fontSize
    }).toBe(24)

    // 2. 上传 GBK TXT 并在小说阅读器里打开，验证共用字号 24px 且 GBK 文本可读
    await page.goto(server.url + '/novel')
    await page.getByRole('button', { name: /导入 TXT \/ EPUB/ }).click()
    const gbkBuffer = execFileSync(
      'python3',
      [
        '-c',
        'import sys; sys.stdout.buffer.write("第一章 初遇山风\\n山风吹过青松林。\\n\\n第二章 石阶药庐\\n陶碗里的水还是温的。\\n".encode("gbk"))',
      ],
    )
    await page.locator('input[type="file"][accept*=".txt"]').setInputFiles({
      name: '山居笔记.txt',
      mimeType: 'text/plain',
      buffer: gbkBuffer,
    })
    await page.getByRole('button', { name: '上传并导入' }).click()
    await expect(page.locator('.shelf .bk', { hasText: '山居笔记' })).toBeVisible({ timeout: 10_000 })

    await page.locator('.shelf .bk', { hasText: '山居笔记' }).click()
    await page.getByRole('link', { name: /开始阅读|接着读/ }).click()
    await expect(page.locator('.nr-article')).toContainText('山风吹过青松林')
    const articleFontSize = await page.locator('.nr-article').evaluate(el => getComputedStyle(el).fontSize)
    expect(articleFontSize).toBe('24px')

    expect(pageErrors).toEqual([])
    expect(consoleErrors).toEqual([])
  })
})
