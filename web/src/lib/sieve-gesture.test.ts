import assert from 'node:assert/strict'
import test from 'node:test'
import { sieveSwipe } from './sieve-gesture.ts'

test('短划只有速度与方向达到门槛才提交', () => {
  assert.equal(sieveSwipe(36, 0, 0.08, 150), undefined)
  assert.equal(sieveSwipe(36, 0, 1.2, 10), 'want')
  assert.equal(sieveSwipe(-36, 0, -1.2, 10), 'hidden')
  assert.equal(sieveSwipe(36, 0, -1.2, 10), undefined)
  assert.equal(sieveSwipe(36, 0, 1.2, 150), undefined)
  assert.equal(sieveSwipe(12, 0, 1.2, 10), undefined)
  assert.equal(sieveSwipe(36, 40, 1.2, 10), undefined)
})

test('长划保持按原位移判定', () => {
  assert.equal(sieveSwipe(80, 30, 0, 250), 'want')
  assert.equal(sieveSwipe(20, -80, 0, 250), 'later')
})
