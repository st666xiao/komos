/**
 * Pure layout helpers for the poster wall.
 *
 * This module intentionally has no imports (and, in particular, no `@/` aliases) so it can be
 * exercised by Node's built-in test runner before the Vue bundle is built.  The wall uses a
 * rectangular matrix of ids; callers decide how a tile is rendered.
 */

export const MAX_WALL_TILES = 120
/** Shared breakpoint used by the login shell and PosterWall for the narrow three-section layout. */
export const POSTER_WALL_NARROW_BREAKPOINT = 900
export const SMALL_WALL_TILE_LIMIT = 3
/** Landscape phones (wide but short) get a two-column layout instead of the stacked narrow one. */
export const POSTER_WALL_LANDSCAPE_MIN_WIDTH = 560
export const POSTER_WALL_LANDSCAPE_MAX_HEIGHT = 500
export type PosterWallLayoutMode = 'landscape' | 'narrow' | 'wide'

export function posterWallLayoutMode(width: NumberLike, height: NumberLike): PosterWallLayoutMode {
  const w = Number(width)
  const h = Number(height)
  if (w >= POSTER_WALL_LANDSCAPE_MIN_WIDTH && h < POSTER_WALL_LANDSCAPE_MAX_HEIGHT) return 'landscape'
  return w < POSTER_WALL_NARROW_BREAKPOINT ? 'narrow' : 'wide'
}
export const SMALL_WALL_THRESHOLD = 12

type NumberLike = number | string

export type WallCell = { row: number; col: number }
export type WallGrid = string[][]

export type WallGridDimensions = {
  rows: number
  cols: number
  count: number
  maxTiles: number
}

export type WallGridOptions = {
  /** Optional target viewport ratio. Defaults to a wide wall (16:9). */
  aspectRatio?: NumberLike
  /** Maximum number of columns/rows the caller can render. */
  maxCols?: NumberLike
  maxRows?: NumberLike
  /** Explicit column/row preference. */
  cols?: NumberLike
  rows?: NumberLike
  /** Override the normal 120 / n*3 tile cap. Never exceeds 120. */
  maxTiles?: NumberLike
}

export type WallLayoutOptions = {
  /** Coordinates occupied by the large hero image. Defaults to the centre of the matrix. */
  heroCell?: WallCell
  /** Orthogonal radius around heroCell in which heroId is not assigned. Defaults to 1. */
  heroRadius?: NumberLike
}

function positiveInt(value: NumberLike | undefined, fallback: number) {
  const number = typeof value === 'string' ? Number(value) : value
  return typeof number === 'number' && Number.isFinite(number) && number > 0 ? Math.max(1, Math.floor(number)) : fallback
}

function nonNegativeInt(value: NumberLike | undefined, fallback: number) {
  const number = typeof value === 'string' ? Number(value) : value
  return typeof number === 'number' && Number.isFinite(number) && number >= 0 ? Math.floor(number) : fallback
}

function finiteNumber(value: NumberLike | undefined, fallback: number) {
  const number = typeof value === 'string' ? Number(value) : value
  return Number.isFinite(number) ? Number(number) : fallback
}

/**
 * Return the usable tile count and an aspect-friendly row/column shape.
 *
 * For fewer than twelve distinct images the wall is deliberately sparse: it never uses more than
 * three copies of each image. For a normal cache the hard cap is 120 DOM tiles. The function is
 * deterministic and has no dependency on viewport APIs, making it safe to use during SSR.
 */
export function getWallGridDimensions(imageCount: NumberLike, options: WallGridOptions = {}): WallGridDimensions {
  const count = nonNegativeInt(imageCount, 0)
  if (count === 0) return { rows: 0, cols: 0, count: 0, maxTiles: 0 }

  const naturalLimit = count < SMALL_WALL_THRESHOLD ? count * SMALL_WALL_TILE_LIMIT : MAX_WALL_TILES
  const requestedLimit = nonNegativeInt(options.maxTiles, naturalLimit)
  const maxTiles = Math.max(1, Math.min(MAX_WALL_TILES, naturalLimit, requestedLimit))
  const maxCols = positiveInt(options.maxCols, 18)
  const maxRows = positiveInt(options.maxRows, 12)
  const ratio = Math.max(0.35, finiteNumber(options.aspectRatio, 16 / 9))

  let cols: number
  if (options.cols !== undefined) {
    cols = positiveInt(options.cols, 1)
  } else {
    // Pick the integer closest to the requested aspect while keeping each tile count bounded.
    cols = Math.max(1, Math.round(Math.sqrt(maxTiles * ratio)))
  }
  cols = Math.min(cols, maxCols, maxTiles)

  let rows: number
  if (options.rows !== undefined) {
    rows = positiveInt(options.rows, 1)
  } else {
    rows = Math.max(1, Math.round(Math.sqrt(maxTiles / ratio)))
  }
  rows = Math.min(rows, maxRows, Math.max(1, Math.floor(maxTiles / cols)))

  // A caller may request a very narrow row count. Fill available columns while preserving the cap.
  if (options.rows === undefined && rows * cols < Math.min(maxTiles, maxRows * maxCols)) {
    const expanded = Math.min(maxCols, Math.floor(maxTiles / rows))
    if (expanded > cols) cols = expanded
  }
  const total = Math.min(maxTiles, rows * cols)
  // Keep a rectangular matrix and make `count` describe the number of actual cells.
  if (rows * cols > total) cols = Math.max(1, Math.floor(total / rows))
  return { rows, cols, count: rows * cols, maxTiles }
}

/** Alias kept short for use in Vue templates. */
export const wallGridDimensions = getWallGridDimensions
export const getWallGridSize = getWallGridDimensions
export const wallGridSize = getWallGridDimensions

/**
 * Grid geometry for a stage. The poster wall calls this exactly once at mount: the geometry (and
 * therefore every slot / column node) stays fixed for the component's lifetime, whatever the
 * tile pool does later. Always sized for the full 120-slot cap; small pools fill it sparsely.
 */
export function getFixedWallGrid(stageWidth?: NumberLike, stageHeight?: NumberLike, narrow = false): WallGridDimensions {
  // Portrait phones: the CSS wall is three columns wide, so the grid is 3 x 7 (21 slots, never more than 120).
  if (narrow) return { rows: 7, cols: 3, count: 21, maxTiles: 21 }
  const w = finiteNumber(stageWidth, 1600)
  const h = finiteNumber(stageHeight, 900)
  const ratio = h <= 0 ? 16 / 9 : Math.min(2, Math.max(1.2, w / h))
  return getWallGridDimensions(MAX_WALL_TILES, { aspectRatio: ratio, maxTiles: MAX_WALL_TILES })
}

/** Number of slots of a fixed grid that receive an image for a pool of `poolSize` distinct images. */
export function wallSlotCap(poolSize: NumberLike, totalSlots: NumberLike) {
  const n = nonNegativeInt(poolSize, 0)
  if (n === 0) return 0
  const natural = n < SMALL_WALL_THRESHOLD ? n * SMALL_WALL_TILE_LIMIT : MAX_WALL_TILES
  return Math.max(0, Math.min(nonNegativeInt(totalSlots, 0), MAX_WALL_TILES, natural))
}

/** Evenly spread `count` active slot indexes over `total` row-major slots. */
function activeSlotIndexes(total: number, count: number) {
  const active = new Set<number>()
  if (count >= total) { for (let i = 0; i < total; i++) active.add(i); return active }
  for (let k = 0; k < count; k++) active.add(Math.min(total - 1, Math.floor(((k + 0.5) * total) / count)))
  return active
}

function uniqueIds(imageIds: readonly string[]) {
  const result: string[] = []
  const seen = new Set<string>()
  for (const value of imageIds) {
    if (typeof value !== 'string') continue
    const id = value.trim()
    if (!id || seen.has(id)) continue
    seen.add(id)
    result.push(id)
  }
  return result
}

function distanceOrthogonal(a: WallCell, b: WallCell) {
  return a.row === b.row ? Math.abs(a.col - b.col) : a.col === b.col ? Math.abs(a.row - b.row) : Infinity
}

function hasNearby(grid: WallGrid, row: number, col: number, value: string, radius: number) {
  for (let distance = 1; distance <= radius; distance++) {
    if (grid[row]?.[col - distance] === value || grid[row]?.[col + distance] === value) return true
    if (grid[row - distance]?.[col] === value || grid[row + distance]?.[col] === value) return true
  }
  return false
}

function conflictCount(grid: WallGrid, row: number, col: number, value: string, radius: number) {
  let conflicts = 0
  for (let distance = 1; distance <= radius; distance++) {
    if (grid[row]?.[col - distance] === value) conflicts++
    if (grid[row]?.[col + distance] === value) conflicts++
    if (grid[row - distance]?.[col] === value) conflicts++
    if (grid[row + distance]?.[col] === value) conflicts++
  }
  return conflicts
}

/**
 * Assign image ids to the slots of a FIXED rows x cols wall matrix. The assignment is stable for a
 * stable input list and the matrix is never resized: when the pool is smaller than the n x 3 cap
 * (n < 12) only `n * 3` evenly spread slots are filled and every other slot is the empty string
 * (rendered as an empty, transparent slot). With 12 or more ids every slot is filled.
 *
 * Each filled slot avoids the same id in the previous/next two filled cells of its row and column
 * whenever the number of distinct ids makes that possible. With one or two ids such spacing is
 * mathematically impossible for a long row; in that case the least-conflicting id is used. The
 * hero id is kept away from the hero slot (`heroCell`) by `heroRadius` cells.
 */
export function allocateWallTiles(
  rows: NumberLike,
  cols: NumberLike,
  imageIds: readonly string[],
  heroId?: string,
  options: WallLayoutOptions = {},
): WallGrid {
  const ids = uniqueIds(imageIds)
  if (ids.length === 0) return []

  let rowCount = positiveInt(rows, 1)
  let colCount = positiveInt(cols, 1)
  if (rowCount * colCount > MAX_WALL_TILES) colCount = Math.max(1, Math.floor(MAX_WALL_TILES / rowCount))
  if (rowCount * colCount > MAX_WALL_TILES) rowCount = Math.max(1, Math.floor(MAX_WALL_TILES / colCount))

  const grid: WallGrid = Array.from({ length: rowCount }, () => Array<string>(colCount).fill(''))
  const active = activeSlotIndexes(rowCount * colCount, wallSlotCap(ids.length, rowCount * colCount))
  const heroCell: WallCell = {
    row: Math.max(0, Math.min(rowCount - 1, nonNegativeInt(options.heroCell?.row, Math.floor(rowCount / 2)))),
    col: Math.max(0, Math.min(colCount - 1, nonNegativeInt(options.heroCell?.col, Math.floor(colCount / 2)))),
  }
  const heroRadius = Math.max(0, nonNegativeInt(options.heroRadius, 1))
  const normalizedHero = typeof heroId === 'string' ? heroId.trim() : ''

  // Row-major traversal; the base index counts filled slots so a full wall uses every pool id.
  let filled = 0
  for (let row = 0; row < rowCount; row++) {
    for (let col = 0; col < colCount; col++) {
      if (!active.has(row * colCount + col)) continue
      const base = filled++ % ids.length
      const candidates: string[] = []
      for (let offset = 0; offset < ids.length; offset++) candidates.push(ids[(base + offset) % ids.length]!)

      let chosen = candidates.find((value) => {
        if (hasNearby(grid, row, col, value, 2)) return false
        if (normalizedHero && value === normalizedHero && distanceOrthogonal({ row, col }, heroCell) <= heroRadius) return false
        return true
      })

      if (!chosen) {
        chosen = candidates
          .filter((value) => !(normalizedHero && value === normalizedHero && distanceOrthogonal({ row, col }, heroCell) <= heroRadius))
          .sort((a, b) => conflictCount(grid, row, col, a, 2) - conflictCount(grid, row, col, b, 2))[0]
          ?? candidates[0]!
      }
      grid[row]![col] = chosen
    }
  }
  return grid
}

/** More descriptive alias for callers that prefer the verb used in the task brief. */
export const layoutWallTiles = allocateWallTiles
export const assignWallTiles = allocateWallTiles

export type WallRect = {
  rowStart?: NumberLike
  rowEnd?: NumberLike
  colStart?: NumberLike
  colEnd?: NumberLike
  top?: NumberLike
  bottom?: NumberLike
  left?: NumberLike
  right?: NumberLike
}

export type SpotlightOptions = {
  count?: NumberLike
  seed?: NumberLike
  /** Explicit cells to skip. */
  blocked?: readonly WallCell[] | ReadonlySet<string>
  /** Optional text/panel regions to skip (inclusive matrix coordinates). */
  text?: WallRect
  panel?: WallRect
  /** Aliases accepted by callers that already name these regions as cell lists/rectangles. */
  textCells?: readonly WallCell[]
  panelCells?: readonly WallCell[]
  textRect?: WallRect
  panelRect?: WallRect
  heroCell?: WallCell
  heroRadius?: NumberLike
}

function rectCells(rect: WallRect | undefined, rows: number, cols: number) {
  if (!rect) return []
  const rowStart = Math.max(0, Math.min(rows - 1, nonNegativeInt(rect.rowStart ?? rect.top, 0)))
  const rowEnd = Math.max(rowStart, Math.min(rows - 1, nonNegativeInt(rect.rowEnd ?? rect.bottom, rowStart)))
  const colStart = Math.max(0, Math.min(cols - 1, nonNegativeInt(rect.colStart ?? rect.left, 0)))
  const colEnd = Math.max(colStart, Math.min(cols - 1, nonNegativeInt(rect.colEnd ?? rect.right, colStart)))
  const result: WallCell[] = []
  for (let row = rowStart; row <= rowEnd; row++) for (let col = colStart; col <= colEnd; col++) result.push({ row, col })
  return result
}

function seededOrder(length: number, seed: number) {
  const indexes = Array.from({ length }, (_, index) => index)
  let state = (Math.floor(seed) >>> 0) || 0x9e3779b9
  for (let i = length - 1; i > 0; i--) {
    state ^= state << 13
    state ^= state >>> 17
    state ^= state << 5
    const j = Math.abs(state >>> 0) % (i + 1)
    const swap = indexes[i]!
    indexes[i] = indexes[j]!
    indexes[j] = swap
  }
  return indexes
}

/**
 * Choose deterministic spotlight cells while avoiding the login panel and title region.
 * `text` and `panel` rectangles use inclusive row/column coordinates. At most two cells are
 * returned by default, matching the wall's simultaneous-highlight budget.
 */
export function pickSpotlightCells(rows: NumberLike, cols: NumberLike, options: SpotlightOptions = {}): WallCell[] {
  const rowCount = nonNegativeInt(rows, 0)
  const colCount = nonNegativeInt(cols, 0)
  if (rowCount === 0 || colCount === 0) return []
  const count = Math.min(2, Math.max(0, nonNegativeInt(options.count, 1)))
  if (count === 0) return []

  const blocked = new Set<string>()
  if (options.blocked instanceof Set) {
    for (const key of options.blocked) blocked.add(key)
  } else {
    const blockedCells = options.blocked as readonly WallCell[] | undefined
    for (const cell of blockedCells ?? []) {
      if (cell && cell.row >= 0 && cell.row < rowCount && cell.col >= 0 && cell.col < colCount) blocked.add(`${cell.row}:${cell.col}`)
    }
  }
  for (const cell of options.textCells ?? []) blocked.add(`${cell.row}:${cell.col}`)
  for (const cell of options.panelCells ?? []) blocked.add(`${cell.row}:${cell.col}`)
  for (const cell of rectCells(options.text ?? options.textRect, rowCount, colCount)) blocked.add(`${cell.row}:${cell.col}`)
  for (const cell of rectCells(options.panel ?? options.panelRect, rowCount, colCount)) blocked.add(`${cell.row}:${cell.col}`)

  if (options.heroCell) {
    const radius = Math.max(0, nonNegativeInt(options.heroRadius, 1))
    for (let row = 0; row < rowCount; row++) for (let col = 0; col < colCount; col++) {
      if (distanceOrthogonal({ row, col }, options.heroCell) <= radius) blocked.add(`${row}:${col}`)
    }
  }

  const cells: WallCell[] = []
  for (let row = 0; row < rowCount; row++) for (let col = 0; col < colCount; col++) {
    if (!blocked.has(`${row}:${col}`)) cells.push({ row, col })
  }
  if (!cells.length) return []

  const order = seededOrder(cells.length, finiteNumber(options.seed, 0x51f15e))
  const picked: WallCell[] = []
  for (const index of order) {
    const cell = cells[index]!
    // Keep simultaneous highlights separate so a single bright patch cannot read as one large
    // flash. This is an additional guard; if the matrix is tiny, return the available cells.
    if (picked.some((other) => distanceOrthogonal(other, cell) <= 2)) continue
    picked.push(cell)
    if (picked.length >= count) break
  }
  return picked.length ? picked : [cells[order[0]!]!]
}

export const chooseSpotlightCells = pickSpotlightCells
