import { expect, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import {
  addNovelBookViaApi,
  attachNovelErrorMonitors,
  claimAndSeedNovelUsers,
  importSourcesViaApi,
  loginViaUi,
  novelAdminEmail,
  novelReaderEmail,
} from './novel-helpers'
import { startMockNovelSite } from './novel-mock-site'
import { repo, test } from './server'

async function captureL2b(page: Page, projectName: string, shot: string) {
  const noHorizontalOverflow = await page.evaluate(
    () => document.documentElement.scrollWidth <= document.documentElement.clientWidth,
  )
  expect(noHorizontalOverflow, `${shot} 出现横向滚动条`).toBe(true)
  if (process.env.L2B_CAPTURE !== '1') return
  const dir = join(repo, 'docs/progress/shots/l2b')
  await mkdir(dir, { recursive: true })
  await page.evaluate(async () => {
    await document.fonts.ready
  })
  await page.screenshot({
    path: join(dir, `${projectName}-${shot}.jpg`),
    type: 'jpeg',
    quality: 80,
    animations: 'disabled',
  })
}

test('功能开关接口恢复后，在同一会话显示小说和外站入口', async ({ page, server, request }) => {
  await claimAndSeedNovelUsers(request, server.url)
  let available = false
  await page.route('**/api/rr/v1/features', route => available
    ? route.fulfill({ json: { novelEnabled: true, pluginsEnabled: true } })
    : route.fulfill({ status: 503, json: {} }))
  await page.route('**/api/rr/v1/sources', route => route.fulfill({
    json: [{ id: 'fixture-source', name: '测试外站' }],
  }))

  await loginViaUi(page, server.url, novelAdminEmail)
  await expect(page).toHaveURL(server.url + '/')
  const novelLink = page.locator('a[href="/novel"]:visible').first()
  const sourcesLink = page.locator('a[href="/sources"]:visible').first()
  await expect(novelLink).toHaveCount(0)
  await expect(sourcesLink).toHaveCount(0)

  available = true
  await page.locator('a[href="/libraries/all"]:visible').first().click()
  await expect(page).toHaveURL(server.url + '/libraries/all')
  await expect(novelLink).toBeVisible()
  await expect(sourcesLink).toBeVisible()
})

test.describe('小说插件关闭时', () => {
  test.use({
    serverEnv: {
      KOMGA_RS_NOVEL_ENABLED: 'false',
    },
  })

  test('关闭时隐藏入口并拦截直接访问 /novel/*', async ({ page, server, request }) => {
    test.setTimeout(90_000)
    await claimAndSeedNovelUsers(request, server.url)
    await loginViaUi(page, server.url, novelAdminEmail)

    await expect(page.locator('.main-nav a', { hasText: '小说' })).toHaveCount(0)
    await expect(page.locator('.mobile-nav a', { hasText: '小说' })).toHaveCount(0)

    await page.goto(server.url + '/novel')
    await expect(page).toHaveURL(server.url + '/')
    await page.goto(server.url + '/novel/sources')
    await expect(page).toHaveURL(server.url + '/')

    await page.goto(server.url + '/admin/settings')
    await expect(page.getByText(/小说书源：未开启/)).toBeVisible()
  })
})

test.describe('小说（书源）分模块验收', () => {
  test.use({
    serverEnv: {
      KOMGA_RS_NOVEL_ENABLED: 'true',
      KOMGA_RS_NOVEL_ALLOW_PRIVATE_NETWORKS: 'true',
      KOMGA_RS_NOVEL_SEARCH_TIMEOUT_SECS: '3',
    },
  })

  test('书源导入与管理', async ({ page, server, request }, info) => {
    test.setTimeout(90_000)
    const mockSite = await startMockNovelSite()
    const { consoleErrors, pageErrors } = await attachNovelErrorMonitors(page)
    try {
      await claimAndSeedNovelUsers(request, server.url)
      await loginViaUi(page, server.url, novelAdminEmail)

      await page.goto(server.url + '/admin/settings')
      await expect(page.getByText(/小说书源：已开启/)).toBeVisible()

      await page.goto(server.url + '/novel/sources/import')
      await expect(page.getByText('书源能访问任意网站，只导入你信任的来源')).toBeVisible()
      await page.getByPlaceholder(/bookSourceUrl/).fill(JSON.stringify(mockSite.buildPrimarySources()))
      await page.getByRole('button', { name: '检查书源' }).click()
      await expect(page.locator('.sum .ok b')).toHaveText('5')
      await expect(page.locator('.sum .warn b')).toHaveText('1')
      await expect(page.locator('.sum .bad b')).toHaveText('0')
      await page.getByRole('button', { name: '先不测' }).click()
      await page.getByRole('button', { name: /导入 6 个/ }).click()
      await expect(page).toHaveURL(/\/novel\/sources/)
      await expect(page.locator('.st.imported')).toHaveCount(6)

      await page.goto(server.url + '/novel/sources/import')
      await page.getByPlaceholder(/bookSourceUrl/).fill(JSON.stringify(mockSite.buildImportTestBundle()))
      await page.getByRole('button', { name: '检查书源' }).click()
      await expect(page.locator('.sum .ok b')).toHaveText('1')
      await expect(page.locator('.sum .warn b')).toHaveText('1')
      await expect(page.locator('.sum .bad b')).toHaveText('1')
      await expect(page.getByText(/1 个要浏览器渲染/)).toBeVisible()
      await expect(page.getByText(/1 个格式错误/)).toBeVisible()
      await expect(page.getByText(/1 个和已有书源重复/)).toBeVisible()
      await page.getByText(/1 个和已有书源重复/).click()
      await expect(page.getByText('被改名的青灯阁')).toBeVisible()
      await captureL2b(page, info.project.name, 'import')

      await page.getByRole('button', { name: '都保留旧的' }).click()
      await page.getByRole('button', { name: '先不测' }).click()
      await page.getByRole('button', { name: /导入 2 个/ }).click()
      await expect(page).toHaveURL(/\/novel\/sources/)
      await expect(page.locator('.st', { hasText: '青灯阁' })).toBeVisible()
      await expect(page.locator('.st', { hasText: '被改名的青灯阁' })).toHaveCount(0)

      await captureL2b(page, info.project.name, 'sources')
      const rowHeight = await page.locator('.st:not(.h)').first().evaluate(el => el.getBoundingClientRect().height)
      expect(rowHeight).toBeLessThan(68)

      const browserRow = page.locator('.st', { hasText: '旧港书局' })
      await browserRow.locator('button.sw').click()
      await expect(browserRow).toContainText(/停用|能用|未测试|有问题/)
      await browserRow.getByRole('button', { name: '删除' }).click()
      await page.getByRole('button', { name: '确认删除' }).click()
      await expect(page.locator('.st', { hasText: '旧港书局' })).toHaveCount(0)

      const secondHandle = page.locator('.st:not(.h)').nth(1).getByRole('button', { name: /调整.*顺序/ })
      await secondHandle.focus()
      await page.keyboard.press('ArrowUp')
      await expect(page.locator('.st:not(.h)').first()).toContainText('长街书屋')
      await page.reload()
      await expect(page.locator('.st:not(.h)').first()).toContainText('长街书屋')

      await page.locator('.st', { hasText: '验证码书站' }).locator('button.sw').click()
      await page.getByRole('button', { name: '全部测一遍' }).click()
      await expect(page.locator('.test-all-bar')).toBeVisible()
      await expect(page.locator('.test-all-bar')).toBeHidden({ timeout: 25_000 })
      await expect(page.locator('.st', { hasText: '青灯阁' })).toContainText('能用')
      await expect(page.locator('.st', { hasText: '失效书站' })).toContainText('不能用')

      expect(pageErrors).toEqual([])
      expect(consoleErrors).toEqual([])
    } finally {
      await mockSite.close()
    }
  })

  test('书源动态登录与全局验证码', async ({ page, server, request }, info) => {
    test.setTimeout(90_000)
    const mockSite = await startMockNovelSite()
    const { consoleErrors, pageErrors } = await attachNovelErrorMonitors(page)
    try {
      await claimAndSeedNovelUsers(request, server.url)
      await importSourcesViaApi(request, server.url, mockSite.buildPrimarySources())
      await loginViaUi(page, server.url, novelAdminEmail)

      await page.goto(server.url + '/novel/sources')
      const loginRow = page.locator('.st', { hasText: '松间小说' })
      await loginRow.getByRole('button', { name: '登录' }).click()
      const loginDlg = page.getByRole('dialog', { name: /登录「松间小说」/ })
      await expect(loginDlg.getByLabel('账号')).toBeVisible()
      await expect(loginDlg.getByLabel('密码')).toBeVisible()
      await expect(loginDlg.getByLabel('验证码')).toBeVisible()
      await captureL2b(page, info.project.name, 'login-dialog')
      await loginDlg.getByLabel('账号').fill('reader2026')
      await loginDlg.getByLabel('密码').fill('secret123')
      await loginDlg.getByLabel('验证码').fill('K7Q4')
      await loginDlg.getByRole('button', { name: '登录', exact: true }).click()
      await expect(loginDlg).toBeHidden()
      await expect(loginRow).toContainText(/已登录|能用|未测试/)

      const captchaRow = page.locator('.st', { hasText: '验证码书站' })
      await captchaRow.getByRole('button', { name: '测试' }).click()
      const capDlg = page.getByRole('dialog', { name: /验证码/ })
      await expect(capDlg).toBeVisible({ timeout: 10_000 })
      await expect(capDlg.locator('img')).toBeVisible()
      await capDlg.getByPlaceholder('看图输入').fill('K7Q4')
      await capDlg.getByRole('button', { name: '提交' }).click()
      await expect(capDlg).toBeHidden()
      await expect(captchaRow).toContainText('能用', { timeout: 10_000 })

      expect(pageErrors).toEqual([])
      expect(consoleErrors).toEqual([])
    } finally {
      await mockSite.close()
    }
  })

  test('搜书与书架', async ({ page, server, request }, info) => {
    test.setTimeout(90_000)
    const mockSite = await startMockNovelSite()
    const { consoleErrors, pageErrors } = await attachNovelErrorMonitors(page)
    try {
      await claimAndSeedNovelUsers(request, server.url)
      const sources = mockSite.buildPrimarySources().filter(s => s.bookSourceName !== '验证码书站')
      await importSourcesViaApi(request, server.url, sources)
      await loginViaUi(page, server.url, novelAdminEmail)

      if (info.project.use.hasTouch) {
        await expect(page.locator('.mobile-nav a', { hasText: '小说' })).toBeVisible()
        await page.locator('.mobile-nav a', { hasText: '小说' }).click()
      } else {
        await expect(page.locator('.main-nav a', { hasText: '小说' })).toBeVisible()
        await page.locator('.main-nav a', { hasText: '小说' }).click()
      }
      await expect(page).toHaveURL(server.url + '/novel')

      await page.goto(server.url + '/novel/search')
      await page.locator('.sbar input').fill('蛊真人')
      await page.getByRole('button', { name: '搜', exact: true }).click()
      await expect(page.locator('.res', { hasText: '蛊真人' }).first()).toBeVisible({ timeout: 10_000 })
      await expect(page.locator('.res')).toHaveCount(2, { timeout: 10_000 })
      await expect(page.locator('.sprog')).toContainText(/超时/, { timeout: 10_000 })
      await captureL2b(page, info.project.name, 'search')

      await page.getByRole('button', { name: '只看书名完全一样' }).click()
      await expect(page.locator('.res')).toHaveCount(1)
      await page.getByRole('button', { name: '只看书名完全一样' }).click()

      await page.locator('.sbar input').fill('停止测试')
      await page.getByRole('button', { name: '搜', exact: true }).click()
      const stopBtn = page.getByRole('button', { name: '停止' })
      await expect(stopBtn).toBeVisible()
      await stopBtn.click()
      await expect(page.locator('.sprog')).toContainText(/已停止/)

      await page.locator('.sbar input').fill('蛊真人')
      await page.getByRole('button', { name: '搜', exact: true }).click()
      const exactResult = page.locator('.res').filter({ hasText: '长街书屋' }).first()
      await expect(exactResult).toBeVisible({ timeout: 10_000 })
      await exactResult.getByRole('button', { name: '加入书架' }).click()
      await expect(exactResult.getByRole('button', { name: '已在书架' })).toBeVisible({ timeout: 10_000 })

      await page.goto(server.url + '/novel')
      await expect(page.locator('.shelf .bk', { hasText: '蛊真人' })).toBeVisible()
      await expect(page.locator('.shelf .bk .nc .t', { hasText: '蛊真人' })).toBeVisible()
      await captureL2b(page, info.project.name, 'shelf')

      expect(pageErrors).toEqual([])
      expect(consoleErrors).toEqual([])
    } finally {
      await mockSite.close()
    }
  })

  test('书页与目录', async ({ page, server, request }, info) => {
    test.setTimeout(90_000)
    const mockSite = await startMockNovelSite()
    const { consoleErrors, pageErrors } = await attachNovelErrorMonitors(page)
    try {
      await claimAndSeedNovelUsers(request, server.url)
      const primary = mockSite.buildPrimarySources().filter(s => ['青灯阁', '长街书屋'].includes(String(s.bookSourceName)))
      await importSourcesViaApi(request, server.url, primary)
      const book = await addNovelBookViaApi(request, server.url, {
        sourceUrl: `${mockSite.baseUrl}#a`,
        bookUrl: `${mockSite.baseUrl}/book/1?site=a`,
        name: '蛊真人',
        author: '蛊真人',
      })
      await loginViaUi(page, server.url, novelAdminEmail)

      await page.goto(server.url + `/novel/books/${encodeURIComponent(book.id)}`)
      await expect(page.locator('.toc .vol', { hasText: '第一卷' })).toBeVisible()
      await expect(page.locator('.toc .vol', { hasText: '第二卷' })).toBeVisible()
      await captureL2b(page, info.project.name, 'book')

      await page.getByRole('button', { name: '倒序' }).click()
      await expect(page.locator('.toc a').first()).toContainText('第 120 章')
      await page.getByRole('button', { name: '正序' }).click()
      await expect(page.locator('.toc a').first()).toContainText('第 1 章')

      await page.getByRole('button', { name: '缓存后面 50 章' }).click()
      await expect(page.locator('.toc a .c', { hasText: '缓' }).first()).toBeVisible({ timeout: 20_000 })

      const swapRow = page.locator('.swap .r', { hasText: '长街书屋' })
      await expect(swapRow).toBeVisible({ timeout: 10_000 })
      await swapRow.getByRole('button', { name: '换到这里' }).click()
      await expect(page.locator('.bh')).toContainText('长街书屋', { timeout: 10_000 })

      expect(pageErrors).toEqual([])
      expect(consoleErrors).toEqual([])
    } finally {
      await mockSite.close()
    }
  })

  test('书页换源目录核对与假源确认', async ({ page, server, request }) => {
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

      await page.goto(server.url + `/novel/books/${encodeURIComponent(book.id)}`)
      const realRow = page.locator('.swap .r', { hasText: '长街书屋' })
      const fakeRow = page.locator('.swap .r', { hasText: '假目录图搜' })
      await expect(realRow).toContainText('目录对得上', { timeout: 15_000 })
      await expect(fakeRow).toContainText('目录对不上', { timeout: 15_000 })

      // 假源应排在真源之后
      const rowNames = await page.locator('.swap .r b').allInnerTexts()
      expect(rowNames.indexOf('假目录图搜')).toBeGreaterThan(rowNames.indexOf('长街书屋'))

      // 点假源出现行内确认，且无横向溢出
      await fakeRow.getByRole('button', { name: '换到这里' }).click()
      await expect(fakeRow).toContainText('目录对不上：')
      await expect(fakeRow.getByRole('button', { name: '仍然换' })).toBeVisible()
      await expect(fakeRow.getByRole('button', { name: '算了' })).toBeVisible()
      const noOverflow = await page.evaluate(
        () => document.documentElement.scrollWidth <= window.innerWidth + 1,
      )
      expect(noOverflow).toBe(true)

      // 点「算了」后书源不变
      await fakeRow.getByRole('button', { name: '算了' }).click()
      await expect(fakeRow.getByRole('button', { name: '仍然换' })).toHaveCount(0)
      await expect(page.locator('.bh')).toContainText('青灯阁')

      // 源太慢（504）时显示服务端的中文原因，书源不变
      const tooSlow = '这个源太慢，45 秒没拉完'
      await page.route('**/swap-source', route => route.fulfill({ status: 504, json: { message: tooSlow } }), { times: 1 })
      await realRow.getByRole('button', { name: '换到这里' }).click()
      await expect(page.getByRole('alert').filter({ hasText: tooSlow })).toBeVisible()
      await expect(page.locator('.bh')).toContainText('青灯阁')

      // 真源直接一键换成功
      await realRow.getByRole('button', { name: '换到这里' }).click()
      await expect(page.locator('.bh')).toContainText('长街书屋', { timeout: 10_000 })

      // 再次点假源并选「仍然换」能换过去
      const fakeRowAfter = page.locator('.swap .r', { hasText: '假目录图搜' })
      await expect(fakeRowAfter).toContainText('目录对不上', { timeout: 15_000 })
      await fakeRowAfter.getByRole('button', { name: '换到这里' }).click()
      await expect(fakeRowAfter.getByRole('button', { name: '仍然换' })).toBeVisible()
      await fakeRowAfter.getByRole('button', { name: '仍然换' }).click()
      await expect(page.locator('.bh')).toContainText('假目录图搜', { timeout: 10_000 })

      expect(pageErrors).toEqual([])
      expect(consoleErrors.filter(text => !(text.includes('504') && text.includes('/swap-source')))).toEqual([])
    } finally {
      await mockSite.close()
    }
  })

  test('本地 TXT 与发现', async ({ page, server, request }, info) => {
    test.setTimeout(90_000)
    const mockSite = await startMockNovelSite()
    const { consoleErrors, pageErrors } = await attachNovelErrorMonitors(page)
    try {
      await claimAndSeedNovelUsers(request, server.url)
      const exploreOnly = mockSite.buildPrimarySources().filter(s => s.bookSourceName === '青灯阁')
      await importSourcesViaApi(request, server.url, exploreOnly)
      await loginViaUi(page, server.url, novelAdminEmail)

      await page.goto(server.url + '/novel')
      await page.getByRole('button', { name: /导入 TXT \/ EPUB/ }).click()
      await page.getByRole('button', { name: '如何导入 EPUB' }).click()
      await expect(page.getByText('EPUB 请放进书库目录')).toBeVisible()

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

      await page.goto(server.url + '/novel/explore')
      await expect(page.locator('.explore .shelf .bk')).toHaveCount(4, { timeout: 10_000 })
      await captureL2b(page, info.project.name, 'explore')
      await page.getByRole('button', { name: '加载更多' }).click()
      await expect(page.locator('.explore .shelf .bk')).toHaveCount(8, { timeout: 10_000 })
      await page.locator('.kinds button', { hasText: '仙侠' }).click()
      await expect(page.locator('.explore .shelf .bk', { hasText: '仙侠作品1' })).toBeVisible({ timeout: 10_000 })

      expect(pageErrors).toEqual([])
      expect(consoleErrors).toEqual([])
    } finally {
      await mockSite.close()
    }
  })

  test('普通用户权限隔离', async ({ page, server, request }) => {
    test.setTimeout(90_000)
    const { consoleErrors, pageErrors } = await attachNovelErrorMonitors(page)
    await claimAndSeedNovelUsers(request, server.url)
    await loginViaUi(page, server.url, novelReaderEmail)

    await page.goto(server.url + '/novel')
    await expect(page.locator('.novel-subnav a', { hasText: '书源' })).toHaveCount(0)
    await page.goto(server.url + '/novel/sources')
    await expect(page).toHaveURL(server.url + '/')

    expect(pageErrors).toEqual([])
    expect(consoleErrors).toEqual([])
  })
})
