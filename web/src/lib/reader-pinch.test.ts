import assert from 'node:assert/strict'
import { test } from 'node:test'
import { clampAxis, clampView, maxZoom, pinchView, scrollShift, unzoomed, visiblePart } from './reader-pinch.ts'

test('双指张开以两指中点为中心放大，开始时中点下的那一点跟着中点走', () => {
  const view = pinchView(unzoomed, { x: 150, y: 400 }, 60, { x: 150, y: 400 }, 180)
  assert.equal(view.scale, 3)
  // 中点 (150, 400) 下的内容点仍是 (150, 400)。
  assert.equal((150 - view.x) / view.scale, 150)
  assert.equal((400 - view.y) / view.scale, 400)
  const moved = pinchView(view, { x: 100, y: 100 }, 100, { x: 120, y: 90 }, 100)
  assert.equal(moved.scale, 3)
  assert.equal((120 - moved.x) / 3, (100 - view.x) / 3)
  assert.equal((90 - moved.y) / 3, (100 - view.y) / 3)
})

test('倍数夹在 1 和上限之间，捏合到 1 倍时位移归零', () => {
  assert.equal(pinchView(unzoomed, { x: 0, y: 0 }, 10, { x: 0, y: 0 }, 1000).scale, maxZoom)
  assert.ok(maxZoom >= 3)
  assert.deepEqual(pinchView({ scale: 2, x: -100, y: -50 }, { x: 50, y: 50 }, 100, { x: 80, y: 20 }, 20), unzoomed)
})

test('放大后拖到边上，画面边缘停在屏幕边，多余的位移返回给滚动', () => {
  // 内容 0..390 放大 3 倍，屏幕宽 390：位移只能在 -780..0 之间。
  assert.deepEqual(clampAxis(50, 3, { start: 0, end: 390 }, 390), { offset: 0, overflow: 50 })
  assert.deepEqual(clampAxis(-900, 3, { start: 0, end: 390 }, 390), { offset: -780, overflow: -120 })
  assert.deepEqual(clampAxis(-300, 3, { start: 0, end: 390 }, 390), { offset: -300, overflow: 0 })
  // 内容比屏幕小时，内容不能跑出屏幕。
  assert.deepEqual(clampAxis(600, 1.5, { start: 100, end: 200 }, 844), { offset: 544, overflow: 56 })
  assert.deepEqual(clampAxis(-200, 1.5, { start: 100, end: 200 }, 844), { offset: -150, overflow: -50 })
})

test('未放大时总是回到原位', () => {
  const result = clampView({ scale: 1, x: 30, y: 40 }, { x: { start: 0, end: 390 }, y: { start: 0, end: 844 } }, { width: 390, height: 844 })
  assert.deepEqual(result, { view: unzoomed, overflow: { x: 0, y: 0 } })
})

test('图片比阅读区宽时，只在阅读区里看得到的那部分里移动，其余靠滚动', () => {
  // 按高度显示：图片 0..563，阅读区宽 390。
  assert.deepEqual(visiblePart({ start: 0, end: 563 }, 390), { start: 0, end: 390 })
  // 已经滚到最右：图片 -173..390。
  assert.deepEqual(visiblePart({ start: -173, end: 390 }, 390), { start: 0, end: 390 })
  // 往左拖过头 120 像素（4 倍）：往后滚 30，但最多滚到图片右边缘。
  assert.equal(scrollShift(-120, 4, { start: 0, end: 563 }, 390), 30)
  assert.equal(scrollShift(-4000, 4, { start: 0, end: 563 }, 390), 173)
  // 往右拖过头：往回滚，最多回到图片左边缘。
  assert.equal(scrollShift(80, 4, { start: -100, end: 463 }, 390), -20)
  assert.equal(scrollShift(4000, 4, { start: -100, end: 463 }, 390), -100)
  assert.equal(scrollShift(80, 4, { start: 0, end: 563 }, 390), 0)
})

test('长条末尾不往留白里滚：最后一页已经整页进入阅读区时不再滚动', () => {
  // 最后一页底边在阅读区 464 处，下面是留白。
  assert.equal(scrollShift(-500, 3, { start: -3000, end: 464 }, 844), 0)
  assert.deepEqual(visiblePart({ start: -3000, end: 464 }, 844), { start: 0, end: 464 })
  // 2.3 倍时一屏只看得到 844 / 2.3 ≈ 367 高，画面最多停在图片底边贴屏幕底边。
  const { view } = clampView({ scale: 2.3, x: 0, y: -5000 }, { x: { start: 0, end: 390 }, y: { start: 0, end: 464 } }, { width: 390, height: 844 })
  assert.equal(Math.round(view.y + 2.3 * 464), 844)
})
