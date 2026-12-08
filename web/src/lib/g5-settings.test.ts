import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  formatDurationZh,
  groupSeriesByInitial,
  matchesDeleteConfirm,
  normalizeContextPath,
  pendingRestartSettings,
  validateContextPath,
} from './g5-settings.ts'

test('删除系列确认：至少 4 字前缀（短标题按全长），裁剪空白且忽略大小写', () => {
  assert.equal(matchesDeleteConfirm('', ['夏日短篇合集']), false)
  assert.equal(matchesDeleteConfirm('夏日短', ['夏日短篇合集']), false)
  assert.equal(matchesDeleteConfirm('夏日短篇', ['夏日短篇合集']), true)
  assert.equal(matchesDeleteConfirm('  夏日短篇合集  ', ['夏日短篇合集']), true)
  assert.equal(matchesDeleteConfirm('海风', ['海风']), true)
  assert.equal(matchesDeleteConfirm('海', ['海风']), false)
  assert.equal(matchesDeleteConfirm('one', ['One Piece', '海贼王']), false)
  assert.equal(matchesDeleteConfirm('  one p ', ['One Piece', '海贼王']), true)
})

test('上下文路径校验与规范化：空或 / 视为清空，仅允许合法路径段', () => {
  assert.equal(validateContextPath(''), '')
  assert.equal(validateContextPath('/'), '')
  assert.equal(validateContextPath('/komga'), '')
  assert.equal(validateContextPath('/sub/komga-1_a'), '')
  assert.notEqual(validateContextPath('komga'), '')
  assert.notEqual(validateContextPath('/komga/'), '')
  assert.notEqual(validateContextPath('/kom ga'), '')

  assert.equal(normalizeContextPath(''), null)
  assert.equal(normalizeContextPath(' / '), null)
  assert.equal(normalizeContextPath(' /komga '), '/komga')
})

test('待重启设置检测：仅当非配置文件锁定且数据库值不同于当前生效值时提示', () => {
  const base = {
    serverPort: { configurationSource: 25620, databaseSource: 25600, effectiveValue: 25620 },
    serverContextPath: { configurationSource: null, databaseSource: null, effectiveValue: '' },
  }
  assert.deepEqual(pendingRestartSettings(base), [])

  assert.deepEqual(
    pendingRestartSettings({
      ...base,
      serverContextPath: { configurationSource: null, databaseSource: '/komga', effectiveValue: '' },
    }),
    ['上下文路径'],
  )

  assert.deepEqual(
    pendingRestartSettings({
      serverPort: { configurationSource: null, databaseSource: 25601, effectiveValue: 25620 },
      serverContextPath: { configurationSource: null, databaseSource: '/komga', effectiveValue: '' },
    }),
    ['端口', '上下文路径'],
  )
})

test('系列按首字分组：支持不分组、拼音首字母和日文假名行', () => {
  const items = [
    { id: '1', name: '海风来信' },
    { id: '2', name: '灯塔手札' },
    { id: '3', name: 'Alpha' },
    { id: '4', name: 'あいうえお' },
    { id: '5', name: 'カキクケコ' },
    { id: '6', name: '123' },
  ]
  const titleOf = (item: { name: string }) => item.name

  const none = groupSeriesByInitial(items, 'none', titleOf)
  assert.equal(none.length, 1)
  assert.equal(none[0].label, '')
  assert.equal(none[0].items.length, 6)

  const pinyin = groupSeriesByInitial(items, 'pinyin', titleOf)
  assert.ok(pinyin.some(g => g.label === 'A' && g.items.some(i => i.id === '3')))
  assert.ok(pinyin.some(g => g.label === '#' && g.items.some(i => i.id === '6')))
  assert.equal(pinyin.reduce((n, g) => n + g.items.length, 0), 6)

  const kana = groupSeriesByInitial(items, 'kana', titleOf)
  assert.ok(kana.some(g => g.label === 'あ行' && g.items.some(i => i.id === '4')))
  assert.ok(kana.some(g => g.label === 'か行' && g.items.some(i => i.id === '5')))
  assert.equal(kana.reduce((n, g) => n + g.items.length, 0), 6)
})

test('运行时长中文格式化', () => {
  assert.equal(formatDurationZh(45), '45 秒')
  assert.equal(formatDurationZh(125), '2 分钟')
  assert.equal(formatDurationZh(3660), '1 小时 1 分钟')
  assert.equal(formatDurationZh(90000), '1 天 1 小时')
})
