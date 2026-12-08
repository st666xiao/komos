import assert from 'node:assert/strict'
import { test } from 'node:test'
import { parseShelfFilters, shelfCondition } from './shelf-filters.ts'

test('S4 单册条件经过系列筛选解析后仍限制服务端结果', () => {
  const filters = parseShelfFilters(JSON.stringify({
    picks: [{ dimension: 'oneShot', value: 'true' }],
  }), false)
  const condition = shelfCondition(filters, '', false)

  assert.deepEqual(condition.allOf, [
    { deleted: { operator: 'isFalse' } },
    { oneShot: { operator: 'isTrue' } },
  ])
})

test('S4 查看不可用系列时使用已失效条件，且保留按作者角色匹配', () => {
  const author = { name: '同名贡献者', role: 'penciller' }
  const filters = parseShelfFilters(JSON.stringify({
    picks: [
      { dimension: 'deleted', value: 'true' },
      { dimension: 'author', value: author },
    ],
  }), false)
  const condition = shelfCondition(filters, '', false)

  assert.deepEqual(condition.allOf, [
    { deleted: { operator: 'isTrue' } },
    { anyOf: [{ author: { operator: 'is', value: author } }] },
  ])
})
