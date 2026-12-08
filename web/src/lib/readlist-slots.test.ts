import assert from 'node:assert/strict'
import { test } from 'node:test'
import { slotRows } from './readlist-slots.ts'

test('受限的书占住序号，相邻的合成一行', () => {
  assert.deepEqual(slotRows(['a', null, null, 'b', null]), [
    { kind: 'book', id: 'a', number: 1 },
    { kind: 'withheld', number: 2, count: 2 },
    { kind: 'book', id: 'b', number: 4 },
    { kind: 'withheld', number: 5, count: 1 },
  ])
})
