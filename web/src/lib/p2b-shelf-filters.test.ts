import assert from 'node:assert/strict'
import { test } from 'node:test'
import { parseShelfFilters, shelfCondition } from './shelf-filters.ts'

test('23 系列筛选链接中的多种读态按任一匹配，并和标签同时生效', () => {
  const filters = parseShelfFilters(JSON.stringify({
    picks: [{ dimension: 'tag', value: '海边' }],
    read: ['UNREAD', 'IN_PROGRESS'],
  }), false)
  const condition = shelfCondition(filters, '', false)

  assert.deepEqual(condition.allOf, [
    { deleted: { operator: 'isFalse' } },
    { anyOf: [{ tag: { operator: 'is', value: '海边' } }] },
    { anyOf: [
      { readStatus: { operator: 'is', value: 'UNREAD' } },
      { readStatus: { operator: 'is', value: 'IN_PROGRESS' } },
    ] },
  ])
})
