import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  artItemKey,
  fitContainedSize,
  kenBurnsLayout,
  maxMotionScale,
  motionVariant,
  normalizeArtItem,
} from './art-stage.ts'

test('fitContainedSize 绝不放大低清图，大图按比例缩进舞台', () => {
  const lowRes = fitContainedSize(400, 600, 1440, 900)
  assert.equal(lowRes.scale, 1)
  assert.equal(lowRes.width, 400)
  assert.equal(lowRes.height, 600)

  const hiRes = fitContainedSize(2000, 3000, 1000, 900)
  assert.equal(hiRes.scale, 0.3)
  assert.equal(hiRes.width, 600)
  assert.equal(hiRes.height, 900)

  const invalid = fitContainedSize(0, 600, 1000, 900)
  assert.deepEqual(invalid, { width: 0, height: 0, scale: 1 })
})

test('kenBurnsLayout 绝不越界也不放大超过 1× 自然像素或 1.06×', () => {
  // 低清图在宽屏舞台：fit.scale=1 -> maxMotionScale=1 -> scale 必须严格等于 1
  const low = kenBurnsLayout(400, 600, 1440, 900, 'push', 'start', 0.94)
  assert.ok(low)
  assert.equal(low.width, 400)
  assert.equal(low.height, 600)
  assert.equal(low.scale, 1)
  assert.equal(maxMotionScale(400, 600, 1440, 900), 1)

  // 高清竖图在登录页宽屏（align='start'）：靠左偏移 padX <= 4% boxW，scale <= 1.06
  const hi = kenBurnsLayout(1066, 1600, 1440, 900, 'left', 'start', 0.94)
  assert.ok(hi)
  assert.ok(hi.scale > 1 && hi.scale <= 1.06)
  assert.ok(hi.left <= 1440 * 0.04 + 40)
  assert.ok(hi.dx <= 0)
  const visualRight = hi.left + ((hi.scale + 1) * hi.width) / 2
  const visualBottom = hi.top + ((hi.scale + 1) * hi.height) / 2
  assert.ok(visualRight <= 1440 + 0.1)
  assert.ok(visualBottom <= 900 + 0.1)

  // splash 模式 slot=0.96 居中
  const splash = kenBurnsLayout(1066, 1600, 1440, 900, 'up', 'center', 0.96)
  assert.ok(splash)
  assert.ok(splash.scale <= 1.06)
  assert.ok(splash.dy <= 0)
})

test('normalizeArtItem 与 motionVariant 过滤非法条目并稳定选择轨迹', () => {
  assert.equal(normalizeArtItem(null), null)
  assert.equal(normalizeArtItem({ src: '  ', w: 100, h: 100 }), null)
  assert.equal(normalizeArtItem({ src: 'a.webp', w: 0, h: 100 }), null)

  const item = normalizeArtItem({ src: ' /art-01.webp ', w: 1066, h: 1600, color: '' })
  assert.deepEqual(item, {
    src: '/art-01.webp',
    w: 1066,
    h: 1600,
    color: '#161310',
  })

  const v1 = motionVariant(item!, 1)
  const v2 = motionVariant(item!, 1)
  assert.equal(v1, v2)
  assert.ok(['push', 'pull', 'left', 'right', 'up'].includes(v1))
  assert.equal(artItemKey({ src: 'a', book: 'b1', page: 3 }, 2), 'a|b1|3|2')
})
