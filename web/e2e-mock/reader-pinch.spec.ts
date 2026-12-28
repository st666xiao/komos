import { expect, test, type Page } from '@playwright/test'
import { type FakeDirection } from './fake-api'
import { Fingers, ready, setup } from './helpers'

// 手机双指放大的浏览器测试。真实阅读器页面由 Vite 提供，接口用假数据；
// 触摸全部通过 Chrome 的 Input.dispatchTouchEvent 注入真实的多点触摸，不调用阅读器内部函数。

type Point = { x: number; y: number }
type Box = { x: number; y: number; width: number; height: number }

const width = 390
const height = 844
const phone = { viewport: { width, height }, hasTouch: true, isMobile: true, deviceScaleFactor: 2 }
const directionsUnderTest: FakeDirection[] = ['ltr', 'rtl', 'vertical', 'strip']

async function imageBox(page: Page, number: number): Promise<Box> {
  const box = await ready(page, number).boundingBox()
  if (!box) throw new Error('第 ' + number + ' 页没有显示')
  return box
}

const current = (page: Page) => page.locator('.comic-reader').getAttribute('data-current').then(Number)
const header = (page: Page) => page.locator('.reader-header')
const footer = (page: Page) => page.locator('.reader-scale')
const visualScale = (page: Page) => page.evaluate(() => window.visualViewport?.scale ?? 1)

function nextKey(direction: FakeDirection) {
  return direction === 'ltr' ? 'ArrowRight' : direction === 'rtl' ? 'ArrowLeft' : 'ArrowDown'
}

/** 未放大时的「下一页」滑动：返回起点和终点。 */
function nextSwipe(direction: FakeDirection, distance = 140): [Point, Point] {
  const y = 430
  // 竖向翻页的距离门槛按屏幕高度算（18%），所以拖得更长。
  if (direction === 'vertical') return [{ x: 195, y: 640 }, { x: 195, y: 640 - distance * 1.6 }]
  if (direction === 'rtl') return [{ x: 120, y }, { x: 120 + distance, y }]
  return [{ x: 270, y }, { x: 270 - distance, y }]
}

/** 点击两侧的位置：第一个是「上一页」，第二个是「下一页」。 */
function sideTaps(direction: FakeDirection): [Point, Point] {
  if (direction === 'vertical' || direction === 'strip') return [{ x: 195, y: 120 }, { x: 195, y: 770 }]
  if (direction === 'rtl') return [{ x: 365, y: 430 }, { x: 25, y: 430 }]
  return [{ x: 25, y: 430 }, { x: 365, y: 430 }]
}

/** 第 4 条：1 倍时翻页手势（滑动、点两侧、拖页跟手）照旧。在改动前后的代码上都应通过。 */
async function checkUnzoomedGestures(page: Page, fingers: Fingers, direction: FakeDirection) {
  const start = await current(page)
  if (direction === 'strip') {
    const scrollTop = () => page.locator('.reader-stage').evaluate(element => element.scrollTop)
    const before = await scrollTop()
    await fingers.drag({ x: 195, y: 600 }, { x: 195, y: 300 }, { steps: 12 })
    await expect.poll(scrollTop, { message: '长条模式单指上滑应原生滚动' }).toBeGreaterThan(before + 150)
    const afterSwipe = await scrollTop()
    // 先收起菜单，避免点到顶栏底栏。
    if (await header(page).count()) await fingers.tap({ x: 195, y: 422 })
    await expect(header(page)).toHaveCount(0)
    await fingers.tap(sideTaps(direction)[1])
    await expect.poll(scrollTop, { message: '长条模式点下方应向下滚动' }).toBeGreaterThan(afterSwipe + 300)
    await fingers.tap({ x: 195, y: 422 })
    await expect(header(page)).toHaveCount(1)
    return
  }
  const [from, to] = nextSwipe(direction)
  const before = await imageBox(page, start)
  await fingers.drag(from, to, { keepDown: true, steps: 8, pause: 30 })
  const during = await imageBox(page, start)
  const moved = direction === 'vertical' ? during.y - before.y : during.x - before.x
  expect(Math.abs(moved), '按住拖动时画面应跟手').toBeGreaterThan(60)
  await fingers.lift()
  await expect(page.locator('.comic-reader')).toHaveAttribute('data-current', String(start + 1))
  await expect(ready(page, start + 1)).toBeVisible()
  if (await header(page).count()) await fingers.tap({ x: 195, y: 422 })
  await expect(header(page)).toHaveCount(0)
  await fingers.tap(sideTaps(direction)[0])
  await expect(page.locator('.comic-reader')).toHaveAttribute('data-current', String(start))
  await fingers.tap(sideTaps(direction)[1])
  await expect(page.locator('.comic-reader')).toHaveAttribute('data-current', String(start + 1))
  await fingers.tap(sideTaps(direction)[0])
  await expect(page.locator('.comic-reader')).toHaveAttribute('data-current', String(start))
  await fingers.tap({ x: 195, y: 422 })
  await expect(header(page)).toHaveCount(1)
}

test.describe('手机触屏 390×844', () => {
  test.use(phone)

  for (const direction of directionsUnderTest) {
    test(`${direction}：1 倍时滑动、点两侧、拖页跟手和现在一样（第 4 条基线）`, async ({ page }) => {
      const { fingers, errors } = await setup(page, { direction })
      await checkUnzoomedGestures(page, fingers, direction)
      expect(errors).toEqual([])
    })
  }

  for (const direction of directionsUnderTest) {
    test(`${direction}：双指放大、拖动、点击、缩回和换页（第 1、2、3、4、5、7 条）`, async ({ page }) => {
      const { fake, fingers, errors } = await setup(page, { direction })
      const base = await imageBox(page, 3)
      const headerBox = await header(page).boundingBox()
      const footerBox = await footer(page).boundingBox()
      const writes = fake.progressWrites().length
      console.log(`[${direction}] 1 倍：第 3 页 ${base.width.toFixed(1)}×${base.height.toFixed(1)} @ (${base.x.toFixed(1)}, ${base.y.toFixed(1)})，进度写入 ${writes} 次`)

      // 第 2 条：在顶栏上双指张开，整页（连同顶栏）不会被浏览器放大，漫画页也不动。
      const onHeader = headerBox!.y + headerBox!.height / 2
      await fingers.pinch({ x: 195, y: onHeader }, 40, 200)
      await page.waitForTimeout(200)
      expect(await visualScale(page), '在顶栏上双指张开，整页不应被浏览器放大').toBe(1)
      expect(await header(page).boundingBox()).toEqual(headerBox)
      expect(await imageBox(page, 3)).toEqual(base)

      // 第 1 条：双指张开放大到 3 倍以上，以两指中点为中心。
      const center = { x: 150, y: 400 }
      const anchor = { x: (center.x - base.x) / base.width, y: (center.y - base.y) / base.height }
      await fingers.pinch(center, 60, 300)
      const zoomed = await imageBox(page, 3)
      const scale = zoomed.width / base.width
      console.log(`[${direction}] 双指张开后：放大 ${scale.toFixed(2)} 倍`)
      expect(scale, '双指张开应至少放大到 3 倍').toBeGreaterThanOrEqual(3)
      const anchorAfter = { x: (center.x - zoomed.x) / zoomed.width, y: (center.y - zoomed.y) / zoomed.height }
      console.log(`[${direction}] 两指中点下的画面位置：放大前 (${anchor.x.toFixed(3)}, ${anchor.y.toFixed(3)})，放大后 (${anchorAfter.x.toFixed(3)}, ${anchorAfter.y.toFixed(3)})`)
      expect(Math.abs(anchorAfter.x - anchor.x), '放大应以两指中点为中心（横向）').toBeLessThan(0.01)
      expect(Math.abs(anchorAfter.y - anchor.y), '放大应以两指中点为中心（纵向）').toBeLessThan(0.01)

      // 第 2 条：顶栏、底栏不变大、不跑出屏幕，浏览器本身没有缩放。
      expect(await visualScale(page), '整页不应被浏览器缩放').toBe(1)
      expect(await header(page).boundingBox()).toEqual(headerBox)
      expect(await footer(page).boundingBox()).toEqual(footerBox)
      for (const box of [headerBox!, footerBox!]) {
        expect(box.x).toBeGreaterThanOrEqual(0)
        expect(box.y).toBeGreaterThanOrEqual(0)
        expect(box.x + box.width).toBeLessThanOrEqual(width + 0.5)
        expect(box.y + box.height).toBeLessThanOrEqual(height + 0.5)
      }
      // 菜单和提示：打开设置，切换一次「滑动翻页」触发提示，再切回来。
      await page.getByRole('button', { name: '阅读设置' }).click()
      const dialog = page.getByRole('dialog')
      await expect(dialog).toBeVisible()
      const dialogBox = (await dialog.boundingBox())!
      expect(dialogBox.width).toBeLessThanOrEqual(Math.min(width * 0.9, 460) + 1)
      expect(dialogBox.x).toBeGreaterThanOrEqual(0)
      expect(dialogBox.x + dialogBox.width).toBeLessThanOrEqual(width)
      const gestures = dialog.getByRole('checkbox', { name: '滑动翻页' })
      await gestures.click()
      const toast = page.locator('.reader-toast')
      await expect(toast).toBeVisible()
      const toastBox = (await toast.boundingBox())!
      expect(toastBox.x).toBeGreaterThanOrEqual(0)
      expect(toastBox.x + toastBox.width).toBeLessThanOrEqual(width)
      expect(toastBox.height).toBeLessThan(80)
      await gestures.click()
      await dialog.getByRole('button', { name: '关闭' }).click()
      await expect(dialog).toHaveCount(0)
      expect((await imageBox(page, 3)).width / base.width, '打开菜单不应改变放大倍数').toBeCloseTo(scale, 2)

      // 第 3 条：放大后单指拖动是移动画面，不翻页。
      const beforePan = await imageBox(page, 3)
      await fingers.drag({ x: 220, y: 450 }, { x: 140, y: 400 })
      const afterPan = await imageBox(page, 3)
      console.log(`[${direction}] 单指拖动 (-80, -50) 后画面移动 (${(afterPan.x - beforePan.x).toFixed(1)}, ${(afterPan.y - beforePan.y).toFixed(1)})，当前第 ${await current(page)} 页`)
      expect(afterPan.x - beforePan.x).toBeCloseTo(-80, 0)
      if (direction !== 'strip') expect(afterPan.y - beforePan.y).toBeCloseTo(-50, 0)
      expect(await current(page)).toBe(3)
      // 往各个方向拖到底，画面边缘停在屏幕边上，不会只剩空白。
      for (let i = 0; i < 4; i++) await fingers.drag({ x: 40, y: 450 }, { x: 370, y: 450 }, { steps: 8 })
      let edge = await imageBox(page, 3)
      expect(Math.abs(edge.x), '拖到最右，画面左边缘应停在屏幕左边').toBeLessThan(1)
      for (let i = 0; i < 4; i++) await fingers.drag({ x: 370, y: 450 }, { x: 40, y: 450 }, { steps: 8 })
      edge = await imageBox(page, 3)
      expect(Math.abs(edge.x + edge.width - width), '拖到最左，画面右边缘应停在屏幕右边').toBeLessThan(1)
      if (direction !== 'strip') {
        for (let i = 0; i < 6; i++) await fingers.drag({ x: 200, y: 250 }, { x: 200, y: 650 }, { steps: 8 })
        edge = await imageBox(page, 3)
        expect(Math.abs(edge.y), '拖到最下，画面上边缘应停在屏幕上边').toBeLessThan(1)
        for (let i = 0; i < 6; i++) await fingers.drag({ x: 200, y: 650 }, { x: 200, y: 250 }, { steps: 8 })
        edge = await imageBox(page, 3)
        expect(Math.abs(edge.y + edge.height - height), '拖到最上，画面下边缘应停在屏幕下边').toBeLessThan(1)
      }
      expect(await current(page)).toBe(3)

      // 点中间收起菜单；点两侧不翻页、不改变放大；再点中间显示菜单。
      await fingers.tap({ x: 195, y: 422 })
      await expect(header(page)).toHaveCount(0)
      const held = await imageBox(page, 3)
      for (const point of sideTaps(direction)) {
        await fingers.tap(point)
        await page.waitForTimeout(150)
        expect(await current(page), '放大后点两侧不应翻页').toBe(3)
        expect(await imageBox(page, 3)).toEqual(held)
      }
      await expect(header(page)).toHaveCount(0)
      await fingers.tap({ x: 195, y: 422 })
      await expect(header(page)).toHaveCount(1)

      // 第 7 条：放大和拖动没有写入阅读进度。
      expect(fake.progressWrites().length, '放大和拖动不应改变阅读进度').toBe(writes)
      expect(new URL(page.url()).searchParams.get('page')).toBe('3')

      // 第 1 条：捏合缩回 1 倍，再继续捏合也不会更小。
      await fingers.pinch({ x: 195, y: 420 }, 300, 60)
      await fingers.pinch({ x: 195, y: 420 }, 300, 40)
      const back = await imageBox(page, 3)
      console.log(`[${direction}] 捏合后：${back.width.toFixed(1)}×${back.height.toFixed(1)} @ (${back.x.toFixed(1)}, ${back.y.toFixed(1)})`)
      for (const key of ['x', 'y', 'width', 'height'] as const) expect(back[key]).toBeCloseTo(base[key], 0)
      expect(fake.progressWrites().length).toBe(writes)

      // 第 4 条：缩回 1 倍后，翻页手势和现在一样。
      await checkUnzoomedGestures(page, fingers, direction)

      // 第 5 条：放大后用键盘换页，新的一页从 1 倍开始。
      const from = await current(page)
      await fingers.pinch({ x: 195, y: 420 }, 60, 260)
      expect((await imageBox(page, from)).width / base.width).toBeGreaterThan(2.5)
      await page.keyboard.press(nextKey(direction))
      await expect.poll(() => current(page)).not.toBe(from)
      const after = await current(page)
      await expect(ready(page, after)).toBeVisible()
      expect((await imageBox(page, after)).width, '键盘换页后应回到 1 倍').toBeCloseTo(base.width, 0)
      expect(await visualScale(page)).toBe(1)
      expect(errors).toEqual([])
    })
  }

  for (const direction of directionsUnderTest) {
    test(`${direction}：放大后用按钮、进度条、缩略图换页，新的一页从 1 倍开始（第 5 条）`, async ({ page }) => {
      const { fingers, errors } = await setup(page, { direction })
      const base = await imageBox(page, 3)
      const zoomIn = async (number: number) => {
        await fingers.pinch({ x: 195, y: 420 }, 60, 260)
        expect((await imageBox(page, number)).width / base.width).toBeGreaterThan(2.5)
      }
      const expectFresh = async (number: number) => {
        await expect(page.locator('.comic-reader')).toHaveAttribute('data-current', String(number))
        await expect(ready(page, number)).toBeVisible()
        expect((await imageBox(page, number)).width).toBeCloseTo(base.width, 0)
      }
      await zoomIn(3)
      await page.getByRole('button', { name: '下一页', exact: true }).click()
      await expectFresh(4)
      await zoomIn(4)
      await page.getByRole('button', { name: '上一页', exact: true }).click()
      await expectFresh(3)
      await zoomIn(3)
      await page.getByRole('slider', { name: '阅读位置' }).fill('6')
      await expectFresh(6)
      await zoomIn(6)
      await page.getByRole('button', { name: '缩略图' }).click()
      await page.getByRole('dialog').getByRole('button', { name: '第 2 页', exact: true }).click()
      await expectFresh(2)
      expect(errors).toEqual([])
    })
  }

  test('strip：放大后单指上下拖动会继续滚动长条，页码跟着变（第 6 条）', async ({ page }) => {
    const { fake, fingers, errors } = await setup(page, { direction: 'strip' })
    const base = await imageBox(page, 3)
    await fingers.pinch({ x: 195, y: 420 }, 60, 240)
    const scale = (await imageBox(page, 3)).width / base.width
    expect(scale).toBeGreaterThanOrEqual(3)
    const scrollTop = () => page.locator('.reader-stage').evaluate(element => element.scrollTop)
    const startTop = await scrollTop()
    const writes = fake.progressWrites().length
    // 往上拖读后面的内容。
    for (let i = 0; i < 12; i++) await fingers.drag({ x: 195, y: 700 }, { x: 195, y: 200 }, { steps: 10 })
    await page.waitForTimeout(200)
    const later = await current(page)
    console.log(`[strip] 放大 ${scale.toFixed(2)} 倍后往上拖 12 次：scrollTop ${startTop} → ${await scrollTop()}，页码 3 → ${later}`)
    expect(await scrollTop()).toBeGreaterThan(startTop + 500)
    expect(later).toBeGreaterThan(3)
    expect((await imageBox(page, later)).width / base.width, '滚动后仍保持放大').toBeCloseTo(scale, 1)
    // 页码和屏幕 40% 高度处正在看的那一页一致，底栏显示的也是这一页。
    const seen = await page.evaluate(() => {
      for (const hit of document.elementsFromPoint(innerWidth / 2, innerHeight * 0.4)) {
        const item = hit.closest<HTMLElement>('.reader-stage [data-page]')
        if (item) return Number(item.dataset.page)
      }
      return 0
    })
    expect(seen).toBe(later)
    await expect(footer(page)).toContainText(String(later))
    // 往下拖回到前面。
    for (let i = 0; i < 12; i++) await fingers.drag({ x: 195, y: 200 }, { x: 195, y: 700 }, { steps: 10 })
    await page.waitForTimeout(200)
    const earlier = await current(page)
    console.log(`[strip] 再往下拖 12 次：页码 ${later} → ${earlier}，阅读进度写入 ${fake.progressWrites().length - writes} 次（滚到别的页才写）`)
    expect(earlier).toBeLessThan(later)
    expect(errors).toEqual([])
  })

  for (const direction of directionsUnderTest) {
    test(`${direction}：关掉「滑动翻页」后双指放大仍然能用（第 8 条）`, async ({ page }) => {
      const { fake, fingers, errors } = await setup(page, { direction, gestures: false })
      const base = await imageBox(page, 3)
      const writes = fake.progressWrites().length
      // 关掉滑动翻页时，1 倍滑动本来就不翻页。
      if (direction !== 'strip') {
        const [from, to] = nextSwipe(direction, 200)
        await fingers.drag(from, to)
        await page.waitForTimeout(150)
        expect(await current(page)).toBe(3)
      }
      await fingers.pinch({ x: 195, y: 420 }, 60, 300)
      const scale = (await imageBox(page, 3)).width / base.width
      console.log(`[${direction}] 关掉滑动翻页后双指张开：${scale.toFixed(2)} 倍`)
      expect(scale).toBeGreaterThanOrEqual(3)
      const before = await imageBox(page, 3)
      await fingers.drag({ x: 250, y: 450 }, { x: 150, y: 450 })
      expect((await imageBox(page, 3)).x - before.x).toBeCloseTo(-100, 0)
      expect(await current(page)).toBe(3)
      await fingers.pinch({ x: 195, y: 420 }, 300, 40)
      expect((await imageBox(page, 3)).width).toBeCloseTo(base.width, 0)
      expect(fake.progressWrites().length).toBe(writes)
      expect(errors).toEqual([])
    })
  }
})

test.describe('电脑 1280×800，鼠标和键盘（第 9 条）', () => {
  test.use({ viewport: { width: 1280, height: 800 }, hasTouch: false, isMobile: false })

  for (const direction of directionsUnderTest) {
    test(`${direction}：鼠标点击、拖动和键盘操作照旧`, async ({ page }) => {
      const { errors } = await setup(page, { direction })
      const base = await imageBox(page, 3)
      const at = (n: number) => expect(page.locator('.comic-reader')).toHaveAttribute('data-current', String(n))
      if (direction === 'strip') {
        const scrollTop = () => page.locator('.reader-stage').evaluate(element => element.scrollTop)
        const top = await scrollTop()
        await page.keyboard.press('ArrowDown')
        await expect.poll(scrollTop).toBeGreaterThan(top + 300)
        // 等方向键的平滑滚动停下来再滚滚轮。
        let last = -1
        await expect.poll(async () => { const now = await scrollTop(); const still = now === last; last = now; return still }, { intervals: [200] }).toBe(true)
        await page.mouse.move(640, 400)
        await page.mouse.wheel(0, 4000)
        await expect.poll(() => current(page)).toBeGreaterThan(3)
        await page.keyboard.press('Home')
        await at(1)
        await page.mouse.click(640, 400)
        await expect(header(page)).toHaveCount(0)
        await page.mouse.click(640, 400)
        await expect(header(page)).toHaveCount(1)
      } else {
        await page.keyboard.press(nextKey(direction))
        await at(4)
        await page.keyboard.press(direction === 'ltr' ? 'ArrowLeft' : direction === 'rtl' ? 'ArrowRight' : 'ArrowUp')
        await at(3)
        // 鼠标点两侧翻页。
        const edges = direction === 'vertical'
          ? [{ x: 640, y: 150 }, { x: 640, y: 650 }]
          : [{ x: 40, y: 400 }, { x: 1240, y: 400 }]
        const forward = direction === 'rtl' ? edges[0] : edges[1]
        const backward = direction === 'rtl' ? edges[1] : edges[0]
        await page.mouse.click(640, 400)
        await expect(header(page)).toHaveCount(0)
        await page.mouse.click(forward.x, forward.y)
        await at(4)
        await page.mouse.click(backward.x, backward.y)
        await at(3)
        // 鼠标拖动 60 像素翻页。
        const drag = direction === 'vertical' ? { x: 0, y: -60 } : { x: direction === 'rtl' ? 60 : -60, y: 0 }
        await page.mouse.move(640, 400)
        await page.mouse.down()
        await page.mouse.move(640 + drag.x / 2, 400 + drag.y / 2)
        await page.mouse.move(640 + drag.x, 400 + drag.y)
        await page.mouse.up()
        await at(4)
        await page.mouse.click(640, 400)
        await expect(header(page)).toHaveCount(1)
      }
      const now = await current(page)
      await expect(ready(page, now)).toBeVisible()
      expect((await imageBox(page, now)).width, '鼠标操作不应出现放大').toBeCloseTo(base.width, 0)
      expect(errors).toEqual([])
    })
  }
})
