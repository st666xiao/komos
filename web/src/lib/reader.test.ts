import assert from 'node:assert/strict'
import { test } from 'node:test'
import { spreads, keyStep, nextStripGap, nextStripMargin, pageDownloadName, startPage, swipeTurnsPage } from './reader.ts'

test('双页保留封面，横跨页独占，余页重新配对', () => {
  assert.deepEqual(spreads([false, false, false, true, false, false], 'spread'), [[1], [2, 3], [4], [5, 6]])
  assert.deepEqual(spreads([false, false, true, false], 'noCover'), [[1, 2], [3], [4]])
  assert.deepEqual(spreads([false, false], 'single'), [[1], [2]])
})

test('方向键遵守阅读方向', () => {
  assert.equal(keyStep('ArrowLeft', 'rtl'), 1)
  assert.equal(keyStep('ArrowRight', 'rtl'), -1)
  assert.equal(keyStep('ArrowDown', 'vertical'), 1)
  assert.equal(keyStep('ArrowLeft', 'vertical'), 0)
})

test('长条留白和页间距各自前进并回到零', () => {
  assert.equal(nextStripMargin(0), 5)
  assert.equal(nextStripMargin(7), 10)
  assert.equal(nextStripMargin(40), 0)
  assert.equal(nextStripGap(5), 10)
  assert.equal(nextStripGap(15), 0)
})

test('下载页名清理书名，保留原扩展名及至少三位页码', () => {
  assert.equal(pageDownloadName('潮汐:手札/试读?', 12, 'nested/12.png'), '潮汐_手札_试读_ - p012.png')
  assert.equal(pageDownloadName('图册', 1234, '02.pdf'), '图册 - p1234.pdf')
  assert.equal(pageDownloadName(' ... ', 1, 'page'), '_ - p001')
})

test('显式页码优先，恢复未完成进度，并夹紧范围', () => {
  const saved = { page: 5, completed: false }
  assert.equal(startPage('3', saved, 6), 3)
  assert.equal(startPage('99', saved, 6), 6)
  assert.equal(startPage('x', saved, 6), 5)
  assert.equal(startPage(null, { ...saved, completed: true }, 6), 1)
})

test('翻页手势可由距离或速度触发，短而慢的拖动回弹', () => {
  assert.equal(swipeTurnsPage(-80, 350, 390), true)
  assert.equal(swipeTurnsPage(40, 35, 390), true)
  assert.equal(swipeTurnsPage(40, 260, 390), false)
  assert.equal(swipeTurnsPage(20, 5, 390), false)
})
