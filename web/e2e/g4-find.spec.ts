import { expect } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { dirname, join } from 'node:path'
import { captureG4, observeG4 } from './g4-capture'
import { repo, test } from './server'

test('G4 书墙条件和跨库搜索使用真后端', async ({ page, request, server }, info) => {
  const email = 'g4@example.test'
  const password = 'Fixture-only-password-42'
  expect((await request.post(server.url + '/api/v1/claim', {
    headers: { 'X-Komga-Email': email, 'X-Komga-Password': password },
  })).ok()).toBe(true)
  const headers = { Authorization: 'Basic ' + Buffer.from(email + ':' + password).toString('base64') }
  async function call(path: string, method = 'GET', data?: unknown) {
    const response = await request.fetch(server.url + path, { method, headers, data })
    expect(response.ok(), path).toBe(true)
    return response.status() === 204 ? undefined : response.json()
  }
  const fixtureRoot = join(dirname(server.shelf), 'g4')
  execFileSync('python3', [join(repo, 'web/e2e/generate-g4.py'), fixtureRoot])
  const names = ['海边书库', '山间书库', '城中书库']
  const libraries = []
  for (const [index, name] of names.entries()) {
    libraries.push(await call('/api/v1/libraries', 'POST', { name, root: join(fixtureRoot, String(index)) }))
  }
  const ready = () => call('/api/v1/books?size=20&media_status=READY')
  await expect.poll(async () => (await ready()).totalElements, { timeout: 25_000 }).toBe(8)
  const rows: { id: string; name: string; booksCount: number }[] = (await call('/api/v1/series?unpaged=true')).content
  const series = (name: string) => rows.find(row => row.name === name)!
  for (const [name, publisher, tags] of [
    ['远航灯塔', '白帆社', ['喜剧', '校园']],
    ['远航怪谈', '白帆社', ['喜剧', '校园', '恐怖']],
    ['远航短篇', '白帆社', ['喜剧']],
    ['远航山林', '青叶社', ['恐怖']],
  ] as const) {
    await call('/api/v1/series/' + series(name).id + '/metadata', 'PATCH', { publisher, publisherLock: true, tags, tagsLock: true })
  }
  const book = (await ready()).content.find((row: { seriesId: string }) => row.seriesId === series('远航灯塔').id)
  await call('/api/v1/readlists', 'POST', { name: '周末书单', summary: '一起远航', ordered: true, bookIds: [book.id] })
  await call('/api/v1/collections', 'POST', { name: '远航合集', ordered: false, seriesIds: [series('远航灯塔').id] })
  const summaryCollection = await call('/api/v1/collections', 'POST', { name: '海岸札记', ordered: false, seriesIds: [series('远航灯塔').id] })
  const errors = await observeG4(page)
  await page.goto(server.url + '/login')
  await page.getByLabel('邮箱').fill(email)
  await page.getByLabel('密码', { exact: true }).fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(server.url + '/')

  const shelfUrl = server.url + '/libraries/' + libraries[0].id
  await page.goto(shelfUrl)
  const wall = page.locator('.wall')
  await expect(wall.locator('.wall-cell')).toHaveCount(4)
  await page.getByRole('button', { name: /^筛选/ }).click()
  const panel = page.getByRole('complementary', { name: '筛选' })
  await panel.getByRole('button', { name: /^白帆社/ }).click()
  await panel.getByRole('button', { name: '全部', exact: true }).first().click()
  await panel.getByRole('button', { name: /^喜剧/ }).click()
  await panel.getByRole('button', { name: /^校园/ }).click()
  await panel.getByRole('button', { name: /^恐怖/ }).click()
  await panel.getByRole('button', { name: /^恐怖/ }).click()
  await expect(wall.getByText('远航灯塔', { exact: true })).toHaveCount(1)
  await expect(wall.locator('.wall-cell')).toHaveCount(1)
  await expect(panel.getByRole('button', { name: /^青叶社/ })).toHaveText(/青叶社\s*0/)
  await expect(panel.getByRole('button', { name: /^校园/ })).toHaveText(/校园\s*1/)
  await expect(panel.getByRole('button', { name: /^恐怖/ })).toHaveText(/恐怖\s*0/)
  await captureG4(page, info, 'shelf')
  await page.reload()
  await expect(wall.locator('.wall-cell')).toHaveCount(1)
  await page.getByRole('button', { name: /^移除.*恐怖/ }).click()
  await expect(wall.locator('.wall-cell')).toHaveCount(2)
  await page.getByRole('button', { name: /^筛选/ }).click()
  await panel.getByRole('button', { name: /存为.*默认筛选/ }).click()
  await expect(panel.getByRole('status')).toHaveText('已保存')
  await page.goto(shelfUrl)
  await expect(wall.locator('.wall-cell')).toHaveCount(2)
  await page.getByRole('button', { name: '全部清空' }).click()
  await expect(wall.locator('.wall-cell')).toHaveCount(4)
  await page.getByLabel('排序', { exact: true }).selectOption('books-desc')
  await expect(wall.locator('.wall-cell').first()).toContainText('远航灯塔')
  await page.getByLabel('排序', { exact: true }).selectOption('random-asc')
  await expect(wall.locator('.wall-cell')).toHaveCount(4)

  await call('/api/rr/v1/collections/' + summaryCollection.id + '/summary', 'PATCH', { summary: '又一次远航' })
  await page.goto(server.url + '/search?q=远航')
  const librariesPicker = page.getByRole('group', { name: '书库' })
  await expect(librariesPicker.getByRole('checkbox')).toHaveCount(3)
  await expect(librariesPicker.getByRole('checkbox', { name: /^城中书库/ })).toBeChecked()
  await expect(librariesPicker.getByRole('checkbox', { name: /^城中书库/ })).toHaveAccessibleName(/城中书库\s*1/)
  await librariesPicker.getByRole('checkbox', { name: /^城中书库/ }).uncheck()
  const sections = page.getByRole('region', { name: '系列', exact: true })
  await expect(sections.getByText('远航城市')).toHaveCount(0)
  await expect(sections.getByText('远航山站')).toBeVisible()
  const booksSection = page.getByRole('region', { name: '单本', exact: true })
  await expect(booksSection.getByText(/远航城市/)).toHaveCount(0)
  await expect(booksSection.getByText(/远航山站/)).toHaveCount(1)
  await expect(page.getByRole('region', { name: '阅读列表', exact: true }).locator('mark')).toHaveText('远航')
  await expect(page.getByRole('region', { name: '合集', exact: true }).locator('mark')).toHaveText(['远航', '远航'])
  await captureG4(page, info, 'search')
  const jump = page.getByRole('button', { name: /^合集\s*2$/ })
  await jump.click()
  await expect(jump).toHaveAttribute('aria-pressed', 'true')
  await librariesPicker.getByRole('checkbox', { name: /^海边书库/ }).uncheck()
  await librariesPicker.getByRole('checkbox', { name: /^山间书库/ }).uncheck()
  await expect(sections.getByText('远航城市')).toBeVisible()
  await expect(librariesPicker.getByRole('checkbox', { checked: true })).toHaveCount(0)

  await call('/api/v1/series/' + series('远航怪谈').id + '/metadata', 'PATCH', { status: 'ENDED', statusLock: true })
  const formatLabel = (name: string) => page.locator('.facet-panel label', { hasText: name })
  await page.goto(server.url + '/search?q=远航&format=EPUB')
  await expect(formatLabel('CBZ')).toHaveText(/CBZ\s*8/)
  await expect(page.locator('.results .empty')).toBeVisible()
  await page.goto(server.url + '/search?q=远航&format=CBZ&finished=1&p=9')
  await expect(page.getByRole('button', { name: /^单本\s*1$/ })).toBeVisible()
  await expect(page.getByRole('button', { name: /^系列\s*1$/ })).toBeVisible()
  await expect(formatLabel('CBZ')).toHaveText(/CBZ\s*1/)
  await expect(page).not.toHaveURL(/[?&]p=/)
  expect(errors).toEqual([])
})
