import { api } from '../api/client'
import { pageThumbnail } from '../api/books'
import { findSpreadPair, type PageMetric, type SpreadResult } from './home-today'

interface PageDto {
  number: number
  width?: number | null
  height?: number | null
  sizeBytes?: number | null
}

interface CachedSpread {
  stamp: string
  spread?: SpreadResult
}

const CACHE_PREFIX = 'komga.spread.v1.'
const MAX_SAMPLE_PAGES = 8

let inflight = 0
const queue: Array<() => void> = []

function withConcurrency<T>(fn: () => Promise<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    const run = () => {
      inflight++
      fn()
        .then(resolve, reject)
        .finally(() => {
          inflight--
          const next = queue.shift()
          if (next) next()
        })
    }
    if (inflight < 2) run()
    else queue.push(run)
  })
}

function readCache(bookId: string, stamp: string): CachedSpread | undefined {
  if (typeof localStorage === 'undefined') return undefined
  try {
    const raw = localStorage.getItem(CACHE_PREFIX + bookId)
    if (!raw) return undefined
    const parsed = JSON.parse(raw) as CachedSpread
    if (parsed.stamp === stamp) return parsed
  } catch {
    // ignore
  }
  return undefined
}

function writeCache(bookId: string, entry: CachedSpread) {
  if (typeof localStorage === 'undefined') return
  try {
    localStorage.setItem(CACHE_PREFIX + bookId, JSON.stringify(entry))
  } catch {
    // ignore quota errors
  }
}

function measureThumb(bookId: string, page: number, signal?: AbortSignal): Promise<{ sat: number; light: number; w: number; h: number } | undefined> {
  return withConcurrency(
    () =>
      new Promise(resolve => {
        if (signal?.aborted || typeof document === 'undefined') return resolve(undefined)
        const img = new Image()
        const onAbort = () => {
          img.src = ''
          resolve(undefined)
        }
        signal?.addEventListener('abort', onAbort, { once: true })
        img.onload = () => {
          signal?.removeEventListener('abort', onAbort)
          try {
            const canvas = document.createElement('canvas')
            canvas.width = 48
            canvas.height = 48
            const ctx = canvas.getContext('2d', { willReadFrequently: true })
            if (!ctx) return resolve(undefined)
            ctx.drawImage(img, 0, 0, 48, 48)
            const data = ctx.getImageData(0, 0, 48, 48).data
            let satSum = 0
            let lightSum = 0
            const pixels = 48 * 48
            for (let i = 0; i < data.length; i += 4) {
              const r = data[i]! / 255
              const g = data[i + 1]! / 255
              const b = data[i + 2]! / 255
              const max = Math.max(r, g, b)
              const min = Math.min(r, g, b)
              const l = (max + min) / 2
              lightSum += l
              if (max !== min) {
                const d = max - min
                satSum += l > 0.5 ? d / (2 - max - min) : d / (max + min)
              }
            }
            resolve({
              sat: satSum / pixels,
              light: lightSum / pixels,
              w: img.naturalWidth,
              h: img.naturalHeight,
            })
          } catch {
            resolve(undefined)
          }
        }
        img.onerror = () => {
          signal?.removeEventListener('abort', onAbort)
          resolve(undefined)
        }
        img.src = pageThumbnail(bookId, page)
      }),
  )
}

/**
 * 检测一本漫画前 8 页中是否存在「相邻等高竖版彩页」可拼成右到左跨页（或单张宽彩页）。
 */
export async function detectBookSpread(
  bookId: string,
  stamp: string,
  knownColorPages: ReadonlySet<number>,
  signal?: AbortSignal,
): Promise<SpreadResult | undefined> {
  const cached = readCache(bookId, stamp)
  if (cached) return cached.spread

  let pages: PageDto[] = []
  try {
    pages = await api<PageDto[]>(`/api/v1/books/${encodeURIComponent(bookId)}/pages`, { signal })
  } catch {
    return undefined
  }
  if (signal?.aborted) return undefined

  const head = pages.slice(0, MAX_SAMPLE_PAGES)
  const metrics: PageMetric[] = []

  for (const page of head) {
    let w = page.width || 0
    let h = page.height || 0
    const bytes = page.sizeBytes ?? 0
    let isColor = knownColorPages.has(page.number)
    let isAd = false

    // 若缺少尺寸或需要判定色彩（相邻竖版或未在 A15 中确认色彩）
    if (!isColor || !(w > 0 && h > 0)) {
      const m = await measureThumb(bookId, page.number, signal)
      if (signal?.aborted) return undefined
      if (m) {
        if (!(w > 0 && h > 0)) {
          w = m.w
          h = m.h
        }
        isAd = bytes > 0 && bytes < 12_000 && m.light > 0.88 && m.sat < 0.05
        isColor = !isAd && (m.sat > 0.1 || bytes > 3_000_000)
      }
    }
    metrics.push({ n: page.number, w, h, isColor, isAd })
  }

  const spread = findSpreadPair(metrics)
  writeCache(bookId, { stamp, spread })
  return spread
}
