import { expect, type Page, type TestInfo } from '@playwright/test'
import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import { repo } from './server'

/** 检查无横向滚动；G7A_CAPTURE=1 时把当前视口存成 docs/progress/shots/g7a/<项目>-<画面>.jpg。 */
export async function captureG7a(page: Page, info: TestInfo, screen: string) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  if (process.env.G7A_CAPTURE !== '1') return
  const directory = join(repo, 'docs/progress/shots/g7a')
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

export function observeG7a(page: Page) {
  const errors: string[] = []
  page.on('console', message => {
    if (message.type() === 'error') {
      const url = message.location().url
      if (/^Failed to load resource:.*\b503\b/.test(message.text()) && /\/api\/ext\//.test(url)) return
      errors.push(message.text() + ' ' + url)
    }
  })
  page.on('pageerror', error => errors.push(error.message))
  return errors
}
