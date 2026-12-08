import test from 'node:test'
import assert from 'node:assert/strict'
import {
  MAX_WALL_TILES,
  allocateWallTiles,
  getFixedWallGrid,
  getWallGridDimensions,
  pickSpotlightCells,
  posterWallLayoutMode,
  wallSlotCap,
} from './wall-layout.ts'

function ids(count: number) {
  return Array.from({ length: count }, (_, index) => `cover-${index}`)
}

function filledCount(grid: string[][]) {
  return grid.flat().filter(Boolean).length
}

function assertNoNearbyRepeat(grid: string[][], radius = 2) {
  for (let row = 0; row < grid.length; row++) {
    for (let col = 0; col < (grid[row]?.length ?? 0); col++) {
      if (!grid[row]![col]) continue
      for (let distance = 1; distance <= radius; distance++) {
        assert.notEqual(grid[row]?.[col], grid[row]?.[col - distance], `horizontal repeat at ${row},${col}`)
        assert.notEqual(grid[row]?.[col], grid[row - distance]?.[col], `vertical repeat at ${row},${col}`)
      }
    }
  }
}

test('fixed grid is decided from the stage only and never exceeds 120 slots', () => {
  for (const [w, h, narrow] of [[1600, 900, false], [1200, 900, false], [390, 844, true], [844, 390, false]] as const) {
    const fixed = getFixedWallGrid(w, h, narrow)
    assert.ok(fixed.rows * fixed.cols <= MAX_WALL_TILES)
    assert.ok(fixed.rows * fixed.cols >= (narrow ? 21 : 100))
  }
})

test('small pools fill only n*3 slots of the same fixed grid, full pools fill every slot', () => {
  const fixed = getFixedWallGrid(1600, 900)
  for (const count of [1, 6, 7, 11, 12, 20, 60]) {
    const grid = allocateWallTiles(fixed.rows, fixed.cols, ids(count), 'cover-0')
    assert.equal(grid.length, fixed.rows)
    assert.ok(grid.every((row) => row.length === fixed.cols), 'geometry must not depend on the pool')
    assert.equal(filledCount(grid), wallSlotCap(count, fixed.rows * fixed.cols))
    if (count < 12) assert.equal(filledCount(grid), count * 3)
    else assert.equal(filledCount(grid), fixed.rows * fixed.cols)
    assert.ok(filledCount(grid) <= MAX_WALL_TILES)
  }
})

test('n=6, 7, 12, 20 and 60 avoid repeats in a two-cell orthogonal neighbourhood', () => {
  const fixed = getFixedWallGrid(1600, 900)
  for (const count of [6, 7, 12, 20, 60]) {
    const grid = allocateWallTiles(fixed.rows, fixed.cols, ids(count), 'cover-0')
    assertNoNearbyRepeat(grid)
  }
})

test('every medium and full wall-pool image is used at least once', () => {
  for (const count of [30, 31, 32, 40, 48]) {
    const fixed = getFixedWallGrid(1600, 900)
    const pool = ids(count)
    const grid = allocateWallTiles(fixed.rows, fixed.cols, pool, 'cover-0')
    assert.deepEqual(new Set(grid.flat()), new Set(pool), `pool image omitted for n=${count}`)
  }
})

test('hero is not assigned to the hero slot or its adjacent wall cells', () => {
  const dimensions = getFixedWallGrid(1600, 900)
  const heroCell = { row: 2, col: 5 }
  const grid = allocateWallTiles(dimensions.rows, dimensions.cols, ids(6), 'cover-0', { heroCell, heroRadius: 1 })
  for (let row = 0; row < grid.length; row++) {
    for (let col = 0; col < grid[row]!.length; col++) {
      const orthogonal = row === heroCell.row ? Math.abs(col - heroCell.col) : col === heroCell.col ? Math.abs(row - heroCell.row) : Infinity
      if (orthogonal <= 1) assert.notEqual(grid[row]![col], 'cover-0')
    }
  }
})

test('empty and single-image pools return a usable result without throwing', () => {
  assert.deepEqual(allocateWallTiles(4, 4, []), [])
  const single = allocateWallTiles(2, 3, ['only'])
  assert.equal(single.length, 2)
  assert.equal(single[0]!.length, 3)
  assert.equal(filledCount(single), 3)
  assert.ok(single.flat().every((value) => value === 'only' || value === ''))
  assert.deepEqual(getWallGridDimensions(0), { rows: 0, cols: 0, count: 0, maxTiles: 0 })
})

test('spotlights are deterministic and avoid panel/text regions', () => {
  const options = {
    count: 2,
    seed: 42,
    panel: { colStart: 8, colEnd: 11, rowStart: 0, rowEnd: 7 },
    text: { colStart: 3, colEnd: 6, rowStart: 1, rowEnd: 5 },
  }
  const first = pickSpotlightCells(8, 12, options)
  const second = pickSpotlightCells(8, 12, options)
  assert.deepEqual(first, second)
  assert.equal(first.length, 2)
  for (const cell of first) {
    assert.ok(cell.col < 3 || cell.col > 6)
    assert.ok(cell.col < 8)
  }
})


test('pool changes keep the grid identical and only change which slots are filled', () => {
  const fixed = getFixedWallGrid(1600, 900)
  const sparse = allocateWallTiles(fixed.rows, fixed.cols, ids(7), 'cover-0')
  const dense = allocateWallTiles(fixed.rows, fixed.cols, ids(48), 'cover-0')
  assert.equal(sparse.length, dense.length)
  assert.equal(sparse[0]!.length, dense[0]!.length)
  assert.ok(filledCount(sparse) < filledCount(dense))
})

test('layout mode: landscape phones are detected independently of the 900px breakpoint', () => {
  assert.equal(posterWallLayoutMode(844, 390), 'landscape')
  assert.equal(posterWallLayoutMode(740, 360), 'landscape')
  assert.equal(posterWallLayoutMode(932, 430), 'landscape')
  assert.equal(posterWallLayoutMode(559, 390), 'narrow')
  assert.equal(posterWallLayoutMode(390, 844), 'narrow')
  assert.equal(posterWallLayoutMode(650, 900), 'narrow')
  assert.equal(posterWallLayoutMode(1024, 768), 'wide')
  assert.equal(posterWallLayoutMode(900, 700), 'wide')
})
