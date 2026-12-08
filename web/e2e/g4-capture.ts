import { expect, type Page, type TestInfo } from '@playwright/test'
import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import { repo } from './server'

export async function captureG4(page: Page, info: TestInfo, screen: string) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  if (process.env.G4_CAPTURE !== '1') return
  const directory = join(repo, 'docs/progress/shots/g4')
  await mkdir(directory, { recursive: true })
  await page.evaluate(async fullPage => {
    await document.fonts.ready
    await Promise.all([...document.images].filter(img => {
      if (fullPage) { img.loading = 'eager'; return true }
      const { top, bottom } = img.getBoundingClientRect()
      return bottom > 0 && top < innerHeight
    }).map(img => img.decode().catch(() => {})))
  }, screen === 'search')
  await page.screenshot({ path: join(directory, `${info.project.name}-${screen}.jpg`), type: 'jpeg', quality: 80, animations: 'disabled', fullPage: screen === 'search' })
}

export async function observeG4(page: Page) {
  const errors: string[] = []
  page.on('console', message => {
    if (message.type() === 'error') errors.push(message.text() + ' ' + message.location().url)
  })
  page.on('pageerror', error => errors.push(error.message))
  // 合成环境没有配置可选的外站刮削器。
  await page.route('**/api/ext/display-titles', route => route.fulfill({ json: { books: {}, series: {} } }))
  await page.route('**/api/ext/ratings', route => route.fulfill({ json: {} }))
  await page.route('**/api/ext/series/*/bangumi', route => route.fulfill({ json: {} }))
  return errors
}
