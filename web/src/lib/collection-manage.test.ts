import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  isDuplicateCollectionName,
  mergeUniqueIds,
  reorderList,
} from './collection-manage.ts'

test('reorderList moves items safely within bounds', () => {
  assert.deepEqual(reorderList(['a', 'b', 'c', 'd'], 0, 2), ['b', 'c', 'a', 'd'])
  assert.deepEqual(reorderList(['a', 'b', 'c', 'd'], 3, 1), ['a', 'd', 'b', 'c'])
  assert.deepEqual(reorderList(['a', 'b'], 1, 1), ['a', 'b'])
  assert.deepEqual(reorderList(['a', 'b'], -1, 1), ['a', 'b'])
  assert.deepEqual(reorderList(['a', 'b'], 0, 5), ['a', 'b'])
})

test('mergeUniqueIds appends without duplicates and preserves existing order', () => {
  assert.deepEqual(
    mergeUniqueIds(['s1', 's2', 's3'], ['s2', 's4', 's1', 's5']),
    ['s1', 's2', 's3', 's4', 's5'],
  )
  assert.deepEqual(mergeUniqueIds([], ['s1', 's1', 's2']), ['s1', 's2'])
})

test('isDuplicateCollectionName matches case-insensitively with trimming', () => {
  const existing = [
    { id: 'c1', name: '夏日特辑' },
    { id: 'c2', name: 'Summer Pick' },
  ]
  assert.equal(isDuplicateCollectionName('  summer pick ', existing), true)
  assert.equal(isDuplicateCollectionName('Summer Pick', existing, 'c2'), false)
  assert.equal(isDuplicateCollectionName('夏日特辑', existing, 'c2'), true)
  assert.equal(isDuplicateCollectionName('   ', existing), false)
})
