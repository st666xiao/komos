import { expect, type CDPSession, type Page } from '@playwright/test'
import { bookId, createFakeApi, type FakeOptions } from './fake-api'

// 浏览器测试共用：真实多点触摸（Chrome 的 Input.dispatchTouchEvent）和打开带假接口的阅读器。

type Point = { x: number; y: number }

export class Fingers {
  constructor(private cdp: CDPSession, private page: Page) {}

  private send(type: 'touchStart' | 'touchMove' | 'touchEnd', points: Point[]) {
    return this.cdp.send('Input.dispatchTouchEvent', {
      type, touchPoints: points.map((point, id) => ({ x: point.x, y: point.y, id, radiusX: 2, radiusY: 2 })),
    })
  }

  async settle() {
    await this.page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  }

  /** 两指以 center 为中点水平张开或捏合，两指距离从 from 变到 to。 */
  async pinch(center: Point, from: number, to: number, steps = 12) {
    const at = (distance: number) => [{ x: center.x - distance / 2, y: center.y }, { x: center.x + distance / 2, y: center.y }]
    await this.send('touchStart', at(from))
    for (let step = 1; step <= steps; step++) {
      await this.send('touchMove', at(from + (to - from) * step / steps))
      await this.page.waitForTimeout(8)
    }
    await this.send('touchEnd', [])
    await this.settle()
  }

  /** 单指拖动；keepDown 时不抬手，用于检查拖页跟手。 */
  async drag(from: Point, to: Point, { steps = 10, keepDown = false, pause = 16 } = {}) {
    await this.send('touchStart', [from])
    for (let step = 1; step <= steps; step++) {
      await this.send('touchMove', [{ x: from.x + (to.x - from.x) * step / steps, y: from.y + (to.y - from.y) * step / steps }])
      await this.page.waitForTimeout(pause)
    }
    if (!keepDown) await this.send('touchEnd', [])
    await this.settle()
  }

  async lift() {
    await this.send('touchEnd', [])
    await this.settle()
  }

  async tap(point: Point) {
    await this.send('touchStart', [point])
    await this.send('touchEnd', [])
    await this.settle()
  }
}

export async function openReader(page: Page, options: FakeOptions & { start?: number } = {}) {
  const fake = createFakeApi(options)
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  await page.route(url => url.pathname.startsWith('/api/') || url.pathname.startsWith('/sse/'), async route => {
    const request = route.request()
    const answer = fake.handle(new URL(request.url()), request.method(), request.postData() ?? '')
    if (!answer) return route.continue()
    await route.fulfill({ status: answer.status, contentType: answer.contentType, body: answer.body ?? '' })
  })
  const start = options.start ?? 3
  await page.goto(`/books/${bookId}/read?page=${start}`)
  await expect(page.locator('.comic-reader')).toHaveAttribute('data-current', String(start))
  await expect(ready(page, start)).toBeVisible()
  if (options.direction === 'strip') await expect(page.locator('.reader-stage.reader-strip')).toBeVisible()
  // 等打开时的那一次进度写入完成，之后的写入都算手势造成的。
  await expect.poll(() => fake.progressWrites().length, { timeout: 5_000 }).toBeGreaterThan(0)
  await page.waitForTimeout(300)
  return { fake, errors }
}

export function ready(page: Page, number: number) {
  return page.locator(`.reader-image[data-page="${number}"][data-state="ready"]:not(.reader-preload) img`)
}

export async function setup(page: Page, options: FakeOptions & { start?: number }) {
  const opened = await openReader(page, options)
  const cdp = await page.context().newCDPSession(page)
  return { ...opened, fingers: new Fingers(cdp, page) }
}
