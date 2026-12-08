import { expect, type Page, type TestInfo } from '@playwright/test'
import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import { repo } from './server'

/** 检查无横向滚动；G6B_CAPTURE=1 时把当前视口存成 docs/progress/shots/g6b/<项目>-<画面>.jpg。 */
export async function captureG6b(page: Page, info: TestInfo, screen: string) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  if (process.env.G6B_CAPTURE !== '1') return
  const directory = join(repo, 'docs/progress/shots/g6b')
  await mkdir(directory, { recursive: true })
  await page.evaluate(async () => {
    await document.fonts.ready
    await Promise.all([...document.images].filter(img => {
      const { top, bottom } = img.getBoundingClientRect()
      return bottom > 0 && top < innerHeight
    }).map(img => img.decode().catch(() => {})))
  })
  await page.screenshot({
    path: join(directory, `${info.project.name}-${screen}.jpg`),
    type: 'jpeg',
    quality: 80,
    animations: 'disabled',
  })
}

/** 收集控制台 error；屏蔽合成环境没配的外站刮削接口。 */
export async function observeG6b(page: Page) {
  const errors: string[] = []
  page.on('console', message => {
    if (message.type() === 'error') errors.push(message.text() + ' ' + message.location().url)
  })
  page.on('pageerror', error => errors.push(error.message))
  await page.route('**/api/ext/display-titles', route => route.fulfill({ json: { books: {}, series: {} } }))
  await page.route('**/api/ext/ratings', route => route.fulfill({ json: {} }))
  await page.route('**/api/ext/series/*/bangumi', route => route.fulfill({ json: {} }))
  await page.route('**/api/ext/books/**', route => route.fulfill({ json: {} }))
  return errors
}
