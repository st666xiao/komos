import { expect, test, type Page } from '@playwright/test'
import { type FakeDirection, type FakeOptions } from './fake-api'
import { Fingers, setup } from './helpers'

// 放大后往四个方向一直拖到底：画面边缘要停在屏幕边上，屏幕上始终留有漫画，并且能拖回来。
// 量的是屏幕里真实可见的图片（图片矩形 ∩ 阅读区的可见范围 ∩ 屏幕），不看 transform 数值。

const width = 390
const height = 844
const phone = { viewport: { width, height }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 }
type Rect = { left: number; top: number; right: number; bottom: number }
type Measure = { image: Rect; visible: Rect | null; coverage: number; current: number }

/** 屏幕上的漫画：所有显示中的页图的范围、其中真正可见的部分、可见部分占屏幕的比例。 */
function measure(page: Page): Promise<Measure> {
  return page.evaluate(() => {
    const stage = document.querySelector('.reader-stage')!.getBoundingClientRect()
    const clip = {
      left: Math.max(0, stage.left), top: Math.max(0, stage.top),
      right: Math.min(innerWidth, stage.right), bottom: Math.min(innerHeight, stage.bottom),
    }
    const media = Array.from(document.querySelectorAll('.reader-stage .reader-image:not(.reader-preload)'))
      .map(item => (item.querySelector('img, iframe') ?? item).getBoundingClientRect())
    const image = {
      left: Math.min(...media.map(rect => rect.left)), top: Math.min(...media.map(rect => rect.top)),
      right: Math.max(...media.map(rect => rect.right)), bottom: Math.max(...media.map(rect => rect.bottom)),
    }
    let covered = 0
    let visible: { left: number; top: number; right: number; bottom: number } | null = null
    for (const rect of media) {
      const part = {
        left: Math.max(rect.left, clip.left), top: Math.max(rect.top, clip.top),
        right: Math.min(rect.right, clip.right), bottom: Math.min(rect.bottom, clip.bottom),
      }
      if (part.right <= part.left || part.bottom <= part.top) continue
      covered += (part.right - part.left) * (part.bottom - part.top)
      visible = visible ? {
        left: Math.min(visible.left, part.left), top: Math.min(visible.top, part.top),
        right: Math.max(visible.right, part.right), bottom: Math.max(visible.bottom, part.bottom),
      } : part
    }
    return {
      image, visible, coverage: covered / (innerWidth * innerHeight),
      current: Number(document.querySelector('.comic-reader')?.getAttribute('data-current')),
    }
  })
}

const round = (rect: Rect | null) => rect ? `(${rect.left.toFixed(1)}, ${rect.top.toFixed(1)}) – (${rect.right.toFixed(1)}, ${rect.bottom.toFixed(1)})` : '无'

type Edge = 'left' | 'right' | 'top' | 'bottom'
// 手指往反方向拖，才能看到这一边。
const strokes: Record<Edge, [{ x: number; y: number }, { x: number; y: number }]> = {
  left: [{ x: 30, y: 430 }, { x: 370, y: 430 }],
  right: [{ x: 370, y: 430 }, { x: 30, y: 430 }],
  top: [{ x: 195, y: 140 }, { x: 195, y: 740 }],
  bottom: [{ x: 195, y: 740 }, { x: 195, y: 140 }],
}

/** 一直往一个方向拖，直到画面不再移动。 */
async function dragToEdge(page: Page, fingers: Fingers, edge: Edge) {
  let last = await measure(page)
  for (let i = 0; i < 80; i++) {
    await fingers.drag(...strokes[edge], { steps: 6, pause: 0 })
    const now = await measure(page)
    const still = (['left', 'top', 'right', 'bottom'] as const).every(key => Math.abs(now.image[key] - last.image[key]) < 0.5)
    last = now
    if (still) return now
  }
  throw new Error('拖了 80 次画面还在动：' + edge)
}

function checkEdge(edge: Edge, at: Measure, label: string) {
  const { image, visible, coverage } = at
  console.log(`${label} 拖到${{ left: '左', right: '右', top: '上（开头）', bottom: '下（末尾）' }[edge]}边：图片 ${round(image)}，可见 ${round(visible)}，可见漫画占屏幕 ${(coverage * 100).toFixed(1)}%`)
  expect(visible, `${label}：拖到${edge}边后屏幕上看不到漫画`).not.toBeNull()
  expect(coverage, `${label}：拖到${edge}边后屏幕上的漫画太少`).toBeGreaterThan(0.5)
  const horizontal = edge === 'left' || edge === 'right'
  const size = horizontal ? image.right - image.left : image.bottom - image.top
  const screen = horizontal ? width : height
  if (size >= screen) {
    // 图片比屏幕大：这一边的图片边缘正好停在屏幕边上（真实可见的边缘也在那里）。
    const target = edge === 'left' || edge === 'top' ? 0 : screen
    expect(Math.abs(image[edge] - target), `${label}：${edge} 边没有停在屏幕边上`).toBeLessThan(1)
    expect(Math.abs(visible![edge] - target), `${label}：${edge} 边看不到`).toBeLessThan(1)
  } else {
    // 图片比屏幕小：整张图都在屏幕里。
    const [start, end] = horizontal ? [image.left, image.right] : [image.top, image.bottom]
    expect(start).toBeGreaterThanOrEqual(-1)
    expect(end).toBeLessThanOrEqual(screen + 1)
  }
}

type Case = { direction: FakeDirection; zoom: string; scales: number[]; options: FakeOptions & { start?: number } }
const cases: Case[] = [
  ...(['width', 'original'] as const).map(zoom => ({
    direction: 'strip' as const, zoom, scales: [1.5, 2.1, 2.3, 3, 4],
    options: { direction: 'strip' as const, stripZoom: zoom, pages: 3, start: 1 },
  })),
  ...(['ltr', 'rtl', 'vertical'] as const).flatMap(direction => (['fit', 'width', 'shrink', 'height', 'original'] as const).map(zoom => ({
    direction, zoom, scales: [2.1, 2.3, 4], options: { direction, zoom, pages: 3, start: 2 },
  }))),
]

test.describe('放大后拖到四边、开头和末尾', () => {
  test.use(phone)
  test.describe.configure({ timeout: 120_000 })

  for (const { direction, zoom, scales, options } of cases) {
    for (const scale of scales) {
      test(`${direction} · 页面大小 ${zoom} · ${scale} 倍`, async ({ page }) => {
        const label = `[${direction} ${zoom} ${scale}x]`
        const { fingers, errors } = await setup(page, options)
        const base = await measure(page)
        const startPage = base.current
        const span = 80
        await fingers.pinch({ x: 195, y: 430 }, span, span * scale)
        const zoomed = await measure(page)
        const actual = (zoomed.image.right - zoomed.image.left) / (base.image.right - base.image.left)
        console.log(`${label} 1 倍图片 ${round(base.image)}；双指张开后 ${actual.toFixed(2)} 倍`)
        expect(actual).toBeCloseTo(scale, 1)

        for (const edge of ['left', 'right', 'top', 'bottom', 'left', 'top'] as const) {
          checkEdge(edge, await dragToEdge(page, fingers, edge), label)
          if (direction !== 'strip') expect((await measure(page)).current, '拖动不应翻页').toBe(startPage)
        }
        if (direction === 'strip') {
          // 末尾就是最后一页：再拖到末尾时页码跟到最后一页。
          await dragToEdge(page, fingers, 'bottom')
          await page.waitForTimeout(200)
          expect((await measure(page)).current).toBe(options.pages)
        }
        expect(errors).toEqual([])
      })
    }
  }
})
