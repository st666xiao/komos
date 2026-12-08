export const directions = ['ltr', 'rtl', 'vertical', 'strip'] as const
export const layouts = ['single', 'spread', 'noCover'] as const
export const skins = ['mast', 'spine', 'dial'] as const
export const zooms = ['fit', 'width', 'shrink', 'height', 'original'] as const
export const backgrounds = ['black', 'gray', 'white'] as const
export const stripGaps: readonly number[] = [0, 5, 10, 15]

export type Direction = typeof directions[number]
export type Layout = typeof layouts[number]

export function spreads(wide: boolean[], layout: Layout) {
  const groups: number[][] = []
  for (let i = 0; i < wide.length;) {
    const count = layout !== 'single' && !(i === 0 && layout === 'spread')
      && !wide[i] && !wide[i + 1] && i + 1 < wide.length ? 2 : 1
    groups.push(count === 1 ? [i + 1] : [i + 1, i + 2])
    i += count
  }
  return groups
}

export function keyStep(key: string, direction: Direction) {
  if (direction === 'vertical' || direction === 'strip') {
    return key === 'ArrowDown' ? 1 : key === 'ArrowUp' ? -1 : 0
  }
  const step = key === 'ArrowRight' ? 1 : key === 'ArrowLeft' ? -1 : 0
  return direction === 'rtl' ? -step || 0 : step
}

export function nextStripMargin(margin: number) {
  return (Math.floor(margin / 5) * 5 + 5) % 45
}

export function nextStripGap(gap: number) {
  return stripGaps[(stripGaps.indexOf(gap) + 1) % stripGaps.length]
}

export function pageDownloadName(title: string, page: number, originalName: string) {
  const safeTitle = title.replace(/[\x00-\x1f\x7f<>:"/\\|?*]/g, '_').trim().replace(/[. ]+$/, '') || '_'
  const extension = originalName.match(/\.[a-z\d]+$/i)?.[0] ?? ''
  return `${safeTitle} - p${String(page).padStart(3, '0')}${extension}`
}

export function startPage(query: unknown, saved: { page: number; completed: boolean } | null, total: number) {
  const explicit = typeof query === 'string' && /^\d+$/.test(query) ? Number(query) : 0
  return Math.min(total, Math.max(1, explicit || (saved?.completed === false ? saved.page : 1)))
}

export const defaults = {
  skin: 'mast' as typeof skins[number],
  direction: 'ltr' as Direction,
  layout: 'single' as Layout,
  zoom: 'fit' as typeof zooms[number],
  stripZoom: 'width' as 'width' | 'original',
  background: 'black' as typeof backgrounds[number],
  margin: 0,
  gap: 5,
  thumbnails: 12,
  animation: true,
  gestures: true,
  alwaysFullscreen: false,
}

export type ReaderSettings = typeof defaults

function choice<T>(values: readonly T[], value: unknown, fallback: T) {
  return values.find(item => item === value) ?? fallback
}

export function readerSettings(value: unknown): ReaderSettings {
  const data = value && typeof value === 'object' ? value as Partial<ReaderSettings> : {}
  return {
    skin: choice(skins, data.skin, defaults.skin),
    direction: choice(directions, data.direction, defaults.direction),
    layout: choice(layouts, data.layout, defaults.layout),
    zoom: choice(zooms, data.zoom, defaults.zoom),
    stripZoom: choice(['width', 'original'], data.stripZoom, defaults.stripZoom),
    background: choice(backgrounds, data.background, defaults.background),
    margin: typeof data.margin === 'number' && Number.isInteger(data.margin) && data.margin >= 0 && data.margin <= 40 ? data.margin : defaults.margin,
    gap: choice(stripGaps, data.gap, defaults.gap),
    thumbnails: choice([6, 12, 24, 48], data.thumbnails, defaults.thumbnails),
    animation: choice([true, false], data.animation, defaults.animation),
    gestures: choice([true, false], data.gestures, defaults.gestures),
    alwaysFullscreen: choice([true, false], data.alwaysFullscreen, defaults.alwaysFullscreen),
  }
}

export function swipeTurnsPage(distance: number, elapsed: number, viewport: number) {
  const travel = Math.abs(distance)
  return travel >= viewport * .18 || (travel > 30 && travel / Math.max(1, elapsed) > .45)
}
