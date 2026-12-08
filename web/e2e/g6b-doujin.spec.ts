import { expect, type APIRequestContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { dirname, join } from 'node:path'
import { captureG6b, observeG6b } from './g6b-capture'
import { repo, test } from './server'

const adminEmail = 'g6b-admin@example.test'
const password = 'Fixture-only-password-42'

function authHeader() {
  return { Authorization: 'Basic ' + Buffer.from(`${adminEmail}:${password}`).toString('base64') }
}

async function apiCall<T>(
  request: APIRequestContext,
  baseUrl: string,
  path: string,
  method = 'GET',
  data?: unknown,
): Promise<T> {
  const response = await request.fetch(baseUrl + path, {
    headers: authHeader(),
    method,
    data,
  })
  expect(response.ok(), `${method} ${path} -> ${response.status()}`).toBe(true)
  return (response.status() === 204 ? undefined : await response.json()) as T
}

async function signIn(page: Page, baseUrl: string) {
  await page.goto(baseUrl + '/login')
  await page.getByLabel('邮箱', { exact: true }).fill(adminEmail)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(baseUrl + '/')
}

async function seedDoujinFixture(request: APIRequestContext, server: { url: string; shelf: string; dbPath: string }) {
  const claimed = await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': adminEmail, 'X-Komga-Password': password },
  })
  expect(claimed.ok()).toBe(true)

  const base = dirname(server.shelf)
  const doujinRoot = join(base, 'g6b-doujin')
  const normalRoot = join(base, 'g6b-normal')
  execFileSync('python3', [join(repo, 'web/e2e/generate-g6b.py'), 'generate', doujinRoot, normalRoot])

  const doujinLib = await apiCall<{ id: string }>(request, server.url, '/api/v1/libraries', 'POST', {
    name: '同人志',
    root: doujinRoot,
  })
  const normalLib = await apiCall<{ id: string }>(request, server.url, '/api/v1/libraries', 'POST', {
    name: '普通漫画',
    root: normalRoot,
  })

  await expect.poll(async () => {
    const res = await apiCall<{ content: { id: string }[] }>(
      request, server.url, `/api/v1/books?library_id=${doujinLib.id}&size=20&media_status=READY`,
    )
    return res.content.length
  }, { timeout: 20_000 }).toBe(7)

  await expect.poll(async () => {
    const res = await apiCall<{ content: { id: string }[] }>(
      request, server.url, `/api/v1/books?library_id=${normalLib.id}&size=20&media_status=READY`,
    )
    return res.content.length
  }, { timeout: 20_000 }).toBe(2)

  execFileSync('python3', [join(repo, 'web/e2e/generate-g6b.py'), 'seed-db', server.dbPath])

  return { doujinLibId: doujinLib.id, normalLibId: normalLib.id }
}

test('G6b 本子书墙、筛选同步、屏蔽标签、详情页（同人本/单行本）、原作与汉化组偏好', async ({ page, request, server }, info) => {
  const { doujinLibId, normalLibId } = await seedDoujinFixture(request, server)
  const errors = await observeG6b(page)
  await signIn(page, server.url)

  // 1. 自动判断为本子书库，书墙换版；卡片字段正确
  await page.goto(`${server.url}/libraries/${doujinLibId}`)
  const wall = page.locator('[data-testid="doujin-wall"]')
  await expect(wall).toBeVisible()
  await expect(page.getByRole('link', { name: /^原作/ })).toBeVisible()
  await expect(page.getByRole('link', { name: /^展会/ })).toBeVisible()
  await expect(page.getByRole('link', { name: /^社团/ })).toBeVisible()
  await expect(wall.locator('[data-testid="doujin-card"]')).toHaveCount(7)

  const firstCard = wall.locator('[data-testid="doujin-card"]', { hasText: '夏の終わりの約束' }).first()
  await expect(firstCard).toContainText('C104')
  await expect(firstCard).toContainText('某某工房')
  await expect(firstCard).toContainText('青空ミナト')
  await expect(firstCard).toContainText('原神')

  // 2. 筛选原作 + 语言 + 不含一个标签；条件串和面板双向同步；刷新保持
  const qInput = wall.locator('[data-testid="doujin-query-input"]')
  await qInput.fill('parody:原神 language:中文 -other:ai生成')
  await wall.getByRole('button', { name: '搜', exact: true }).click()

  await expect(wall.locator('[data-testid="doujin-card"]')).toHaveCount(3)
  await expect(wall).not.toContainText('胡桃の夜')
  await expect(wall).not.toContainText('星穹の休日')

  await captureG6b(page, info, 'shelf')

  await page.reload()
  await expect(wall.locator('[data-testid="doujin-card"]')).toHaveCount(3)
  await expect(qInput).toHaveValue(/parody:"?genshin impact"?/)
  await expect(qInput).toHaveValue(/language:chinese/)
  await expect(qInput).toHaveValue(/-other:"?ai generated"?/)

  // 清空条件后验证按社团归组
  await wall.getByRole('button', { name: '全部清空' }).click()
  await expect(wall.locator('[data-testid="doujin-card"]')).toHaveCount(7)
  await wall.getByRole('button', { name: '按社团归组' }).click()
  await expect(wall.locator('[data-testid="doujin-circle-group"]')).toHaveCount(4)
  await wall.getByRole('button', { name: '按本', exact: true }).click()

  // 3. 我的 → 显示与书库：屏蔽标签增删、总开关，以及书库页临时关闭
  await page.goto(`${server.url}/me/display`)
  const blockedRow = page.locator('[data-testid="blocked-tags-row"]')
  await expect(blockedRow).toBeVisible()
  await blockedRow.locator('input').fill('other:ai generated')
  await blockedRow.getByRole('button', { name: /添加/ }).click()
  await page.getByRole('button', { name: '保存', exact: true }).click()
  await expect(page.getByRole('status')).toContainText('已保存')
  await captureG6b(page, info, 'blocked-tags')

  await page.goto(`${server.url}/libraries/${doujinLibId}`)
  await expect(wall.locator('[data-testid="doujin-card"]')).toHaveCount(6)
  await expect(wall).not.toContainText('胡桃の夜')
  await expect(wall).toContainText('我的屏蔽标签')

  // 临时关闭屏蔽标签 → 被屏蔽的本出现
  await wall.getByRole('button', { name: /临时关闭/ }).click()
  await expect(wall.locator('[data-testid="doujin-card"]')).toHaveCount(7)
  await expect(wall).toContainText('胡桃の夜')

  // 4. 本子详情页（同人本：字段、标签分组、推荐两条、其他语言版本跳转）
  await wall.locator('[data-testid="doujin-card"]', { hasText: '夏の終わりの約束' }).first().locator('a').first().click()
  const detail = page.locator('[data-testid="doujin-detail"]')
  await expect(detail).toBeVisible()
  await expect(detail).toContainText('某某工房')
  await expect(detail).toContainText('青空ミナト')
  await expect(detail).toContainText('原神')
  await expect(detail).toContainText('C104')
  await expect(detail.locator('[data-testid="doujin-tags"]')).toContainText('泳装')
  await expect(detail.locator('[data-testid="doujin-tags"]')).toContainText('雷电将军')
  await expect(detail.locator('[data-testid="doujin-related-circle"]')).toBeVisible()
  await expect(detail.locator('[data-testid="doujin-related-parody"]')).toBeVisible()
  await captureG6b(page, info, 'book-doujin')

  // 其他语言版本跳转
  const otherLangLink = detail.locator('[data-testid="doujin-other-lang"] a').first()
  await expect(otherLangLink).toBeVisible()
  const prevUrl = page.url()
  await otherLangLink.click()
  await expect(page).not.toHaveURL(prevUrl)
  await expect(detail).toBeVisible()

  // 单行本详情页：出版社、发行日、ISBN、收录篇目
  await page.goto(`${server.url}/libraries/${doujinLibId}`)
  await wall.locator('[data-testid="doujin-card"]', { hasText: '放課後の約束' }).first().locator('a').first().click()
  await expect(detail).toBeVisible()
  await expect(detail).toContainText('ワニマガジン')
  await expect(detail).toContainText('2024-03-29')
  await expect(detail).toContainText('978-4-86269-999-1')
  await expect(detail.locator('[data-testid="doujin-toc"]')).toContainText('雨宿りの午後')

  // 5. 原作页按展会分段、点角色筛选；汉化组偏好生效
  await page.goto(`${server.url}/libraries/${doujinLibId}/doujin/parodies/genshin%20impact`)
  const browseDetail = page.locator('[data-testid="doujin-browse-detail"]')
  await expect(browseDetail).toBeVisible()
  await expect(browseDetail).toContainText('原神')
  await expect(browseDetail.locator('[data-testid="doujin-section"]')).toHaveCount(2)
  await captureG6b(page, info, 'parody')

  // 点常见角色条形图筛选
  await browseDetail.locator('[data-testid="doujin-char-bar"]', { hasText: '雷电将军' }).click()
  await expect(browseDetail.locator('[data-testid="doujin-card"]')).toHaveCount(4)

  // 汉化组偏好生效
  await page.goto(`${server.url}/libraries/${doujinLibId}/doujin/translators`)
  const starGroup = page.locator('[data-testid="doujin-browse-item"]', { hasText: '星月汉化组' })
  await expect(starGroup).toBeVisible()
  await starGroup.getByRole('button', { name: /偏好/ }).click()
  await expect(starGroup).toContainText('已偏好')

  await page.goto(`${server.url}/libraries/${doujinLibId}`)
  const preferredCard = wall.locator('[data-testid="doujin-card"]', { hasText: '夏の終わりの約束' }).first()
  await expect(preferredCard).toContainText('星月汉化组')

  // 6. 普通书库的书墙不受影响
  await page.goto(`${server.url}/libraries/${normalLibId}`)
  await expect(page.locator('[data-testid="doujin-wall"]')).toHaveCount(0)
  await expect(page.getByRole('heading', { name: '普通漫画', exact: true })).toBeVisible()
  await expect(page.locator('.wall')).toBeVisible()

  expect(errors).toEqual([])
})
