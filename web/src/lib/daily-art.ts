import { shallowRef } from 'vue'
import type { Book } from '../api/books'
import type { HomeArtItem } from '../api/home'
import type { PinnedPage } from '../api/personal'
import type { User } from '../api/users'
import type { ArtItem } from './art-stage'
import { readPosters } from './poster-cache'

const DB_NAME = 'komga-daily-art'
const DB_VERSION = 2
const STORE_ART = 'art'
const STORE_WALL = 'wall'
const MAX_CACHE_LONG_EDGE = 2200
const MAX_MEGAPIXELS = 40
const CACHE_LIMIT = 40 * 1024 * 1024
const MAX_CACHE_ENTRIES = 60
const DAILY_COUNT = 6

interface CacheRecord {
  key: string
  blob: Blob
  w: number
  h: number
  color: string
  book?: string
  page?: number
  date: number
  bytes: number
  at: number
  title?: string
  original?: string
  author?: string
  rating?: number
}

export const cachedSplashArt = shallowRef<ArtItem[]>([])
export const cachedWallArt = shallowRef<ArtItem[]>([])

const artObjectUrls = new Map<string, string>()
const wallObjectUrls = new Map<string, string>()
let pagehideBound = false
let dbPromise: Promise<IDBDatabase | undefined> | undefined
let indexQueue: Promise<unknown> = Promise.resolve()

function bindCleanup() {
  if (typeof window === 'undefined' || pagehideBound) return
  pagehideBound = true
  window.addEventListener('pagehide', () => {
    artObjectUrls.forEach(url => URL.revokeObjectURL(url))
    artObjectUrls.clear()
    wallObjectUrls.forEach(url => URL.revokeObjectURL(url))
    wallObjectUrls.clear()
  })
}

function withIndex<T>(fn: () => Promise<T>): Promise<T> {
  const run = indexQueue.then(fn, fn)
  indexQueue = run.catch(() => undefined)
  return run
}

function dayNumber(date = new Date()) {
  return date.getFullYear() * 10000 + (date.getMonth() + 1) * 100 + date.getDate()
}

function openDb(): Promise<IDBDatabase | undefined> {
  if (dbPromise) return dbPromise
  dbPromise = new Promise(resolve => {
    try {
      if (typeof indexedDB === 'undefined') return resolve(undefined)
      const req = indexedDB.open(DB_NAME, DB_VERSION)
      req.onupgradeneeded = () => {
        try {
          if (!req.result.objectStoreNames.contains(STORE_ART)) req.result.createObjectStore(STORE_ART, { keyPath: 'key' })
          if (!req.result.objectStoreNames.contains(STORE_WALL)) req.result.createObjectStore(STORE_WALL, { keyPath: 'key' })
        } catch {
          // ignore
        }
      }
      req.onsuccess = () => {
        const db = req.result
        db.onversionchange = () => {
          db.close()
          dbPromise = undefined
        }
        db.onclose = () => {
          dbPromise = undefined
        }
        resolve(db)
      }
      req.onerror = () => {
        dbPromise = undefined
        resolve(undefined)
      }
    } catch {
      dbPromise = undefined
      resolve(undefined)
    }
  })
  return dbPromise
}

async function idb<T>(mode: IDBTransactionMode, run: (store: IDBObjectStore) => IDBRequest<T>, storeName = STORE_ART): Promise<T | undefined> {
  const db = await openDb()
  if (!db) return undefined
  return new Promise(resolve => {
    try {
      const tx = db.transaction(storeName, mode)
      const request = run(tx.objectStore(storeName))
      let value: T | undefined
      request.onsuccess = () => {
        value = request.result
      }
      tx.oncomplete = () => resolve(value)
      tx.onerror = tx.onabort = () => resolve(undefined)
    } catch {
      resolve(undefined)
    }
  })
}

function isRecord(x: unknown): x is CacheRecord {
  const r = x as CacheRecord | undefined
  return !!r && typeof r.key === 'string' && r.blob instanceof Blob && r.w > 0 && r.h > 0
}

async function readAllArt(): Promise<CacheRecord[]> {
  return ((await idb('readonly', store => store.getAll(), STORE_ART)) ?? []).filter(isRecord)
}

function revokeLater(url: string) {
  setTimeout(() => URL.revokeObjectURL(url), 60_000)
}

async function readPosterDimensions(blob: Blob): Promise<{ w: number; h: number }> {
  if (typeof createImageBitmap === 'function') {
    const bmp = await createImageBitmap(blob)
    const size = { w: bmp.width, h: bmp.height }
    bmp.close()
    return size
  }
  return new Promise(resolve => {
    const url = URL.createObjectURL(blob)
    const img = new Image()
    img.onload = () => {
      const size = { w: img.naturalWidth || 600, h: img.naturalHeight || 900 }
      URL.revokeObjectURL(url)
      resolve(size)
    }
    img.onerror = () => {
      URL.revokeObjectURL(url)
      resolve({ w: 600, h: 900 })
    }
    img.src = url
  })
}

/**
 * 恢复本机缓存的开屏插画与海报墙封面（IndexedDB komga-daily-art + komga-login-posters）。
 * 只返回已缓存的 blob URL，绝不在开屏瞬间发网络请求抓书库大图。
 */
export async function warmCachedDailyArt(coversOnly = false): Promise<void> {
  if (typeof window === 'undefined') return
  bindCleanup()
  try {
    await withIndex(async () => {
      const records = await readAllArt()
      const newestDay = records.reduce((max, entry) => Math.max(max, entry.date || 0), 0)
      const filtered = records
        .filter(entry => (entry.date || 0) === newestDay && (!coversOnly || entry.page === 1 || !entry.page))
        .sort((a, b) => a.at - b.at)
        .slice(-DAILY_COUNT)

      const kept: ArtItem[] = []
      const keepKeys = new Set<string>()
      for (const entry of filtered) {
        let url = artObjectUrls.get(entry.key)
        if (!url) {
          url = URL.createObjectURL(entry.blob)
          artObjectUrls.set(entry.key, url)
        }
        keepKeys.add(entry.key)
        kept.push({
          key: entry.key,
          src: url,
          w: entry.w,
          h: entry.h,
          color: entry.color || '#161310',
          book: entry.book,
          page: entry.page,
          title: entry.title,
          original: entry.original,
          author: entry.author,
          rating: entry.rating,
          motion: { type: 'kenburns' },
        })
      }
      for (const [key, url] of [...artObjectUrls]) {
        if (!keepKeys.has(key)) {
          artObjectUrls.delete(key)
          revokeLater(url)
        }
      }

      // 同时读取 komga-login-posters 的本机封面缓存作为墙瓦片和开屏兜底
      const posters = await readPosters()
      const wallItems: ArtItem[] = []
      const wallKeep = new Set<string>()
      for (let i = 0; i < posters.length; i++) {
        const blob = posters[i]!
        const key = `poster:${i}:${blob.size}`
        let url = wallObjectUrls.get(key)
        if (!url) {
          url = URL.createObjectURL(blob)
          wallObjectUrls.set(key, url)
        }
        wallKeep.add(key)
        const dim = await readPosterDimensions(blob).catch(() => ({ w: 600, h: 900 }))
        wallItems.push({
          key,
          src: url,
          w: dim.w,
          h: dim.h,
          color: '#201b15',
          motion: { type: 'kenburns' },
        })
      }
      for (const [key, url] of [...wallObjectUrls]) {
        if (!wallKeep.has(key)) {
          wallObjectUrls.delete(key)
          revokeLater(url)
        }
      }

      cachedWallArt.value = wallItems
      cachedSplashArt.value = kept.length ? kept : wallItems.slice(0, DAILY_COUNT)
    })
  } catch {
    // 缓存不可用时静默退回内置 7 张图
  }
}

export async function clearDailyArtCache(): Promise<void> {
  try {
    await withIndex(async () => {
      await idb('readwrite', store => store.clear(), STORE_ART)
      await idb('readwrite', store => store.clear(), STORE_WALL)
      artObjectUrls.forEach(url => revokeLater(url))
      artObjectUrls.clear()
      wallObjectUrls.forEach(url => revokeLater(url))
      wallObjectUrls.clear()
      cachedSplashArt.value = []
      cachedWallArt.value = []
    })
  } catch {
    // ignore
  }
}

async function decodeAndShrinkToWebp(blob: Blob): Promise<{ blob: Blob; w: number; h: number; color: string } | undefined> {
  if (typeof document === 'undefined') return undefined
  let bmp: ImageBitmap | undefined
  let imgUrl: string | undefined
  let source: CanvasImageSource
  let natW = 0
  let natH = 0
  try {
    if (typeof createImageBitmap === 'function') {
      bmp = await createImageBitmap(blob)
      source = bmp
      natW = bmp.width
      natH = bmp.height
    } else {
      imgUrl = URL.createObjectURL(blob)
      const img = await new Promise<HTMLImageElement | undefined>(resolve => {
        const el = new Image()
        el.onload = () => resolve(el)
        el.onerror = () => resolve(undefined)
        el.src = imgUrl!
      })
      if (!img) return undefined
      source = img
      natW = img.naturalWidth
      natH = img.naturalHeight
    }
    if (!(natW > 0 && natH > 0) || (natW * natH) / 1_000_000 > MAX_MEGAPIXELS) return undefined
    // 绝不放大低清图，只允许缩小到 MAX_CACHE_LONG_EDGE
    const scale = Math.min(1, MAX_CACHE_LONG_EDGE / Math.max(natW, natH))
    const width = Math.max(1, Math.round(natW * scale))
    const height = Math.max(1, Math.round(natH * scale))
    const canvas = document.createElement('canvas')
    canvas.width = width
    canvas.height = height
    const ctx = canvas.getContext('2d')
    if (!ctx) return undefined
    ctx.drawImage(source, 0, 0, width, height)
    const sample = ctx.getImageData(Math.floor(width / 2), Math.floor(height / 2), 1, 1).data
    const color = '#' + [sample[0] ?? 32, sample[1] ?? 27, sample[2] ?? 21].map(v => v.toString(16).padStart(2, '0')).join('')
    const output = await new Promise<Blob | null>(resolve => canvas.toBlob(resolve, 'image/webp', 0.85))
    canvas.width = canvas.height = 0
    if (!output) return undefined
    return { blob: output, w: width, h: height, color }
  } catch {
    return undefined
  } finally {
    bmp?.close()
    if (imgUrl) URL.revokeObjectURL(imgUrl)
  }
}

export interface WarmDailyCandidate {
  key: string
  url: string
  book?: string
  page?: number
  title?: string
  author?: string
}

/**
 * 首页空闲时将收藏页、A15 彩页或封面缓存到本机 IndexedDB（按 dailyArtCoversOnly 过滤，受限账号不缓存）。
 */
export function scheduleDailyArtWarmup(params: {
  user: User
  coversOnly: boolean
  pins: readonly PinnedPage[]
  artPool: readonly HomeArtItem[]
  coverBooks: readonly Book[]
  bookTitles: Record<string, string>
  pageUrl: (bookId: string, page: number) => string
  coverUrl: (bookId: string) => string
}) {
  const restricted =
    !params.user.sharedAllLibraries ||
    Boolean(params.user.ageRestriction) ||
    params.user.labelsAllow.length > 0 ||
    params.user.labelsExclude.length > 0
  if (restricted) {
    void clearDailyArtCache()
    return () => {}
  }

  const controller = new AbortController()
  const { signal } = controller
  const candidates: WarmDailyCandidate[] = []
  const seen = new Set<string>()
  const push = (c: WarmDailyCandidate) => {
    if (seen.has(c.key) || candidates.length >= DAILY_COUNT) return
    seen.add(c.key)
    candidates.push(c)
  }

  if (!params.coversOnly) {
    for (const pin of params.pins) {
      push({
        key: `${pin.bookId}:${pin.page}`,
        url: params.pageUrl(pin.bookId, pin.page),
        book: pin.bookId,
        page: pin.page,
        title: params.bookTitles[pin.bookId],
      })
    }
    for (const item of params.artPool) {
      push({
        key: `${item.bookId}:${item.page}`,
        url: params.pageUrl(item.bookId, item.page),
        book: item.bookId,
        page: item.page,
        title: params.bookTitles[item.bookId],
      })
    }
  }
  for (const book of params.coverBooks) {
    push({
      key: `${book.id}:1`,
      url: params.coverUrl(book.id),
      book: book.id,
      page: 1,
      title: params.bookTitles[book.id] || book.metadata.title || book.name,
      author: book.metadata.authors?.[0]?.name,
    })
  }

  const run = async () => {
    if (!candidates.length || signal.aborted || !(await openDb())) return
    const today = dayNumber()
    const existing = await withIndex(readAllArt)
    const existingKeys = new Set(existing.filter(e => e.date === today).map(e => e.key))

    for (const candidate of candidates) {
      if (signal.aborted || existingKeys.has(candidate.key)) continue
      try {
        const res = await fetch(candidate.url, { signal, credentials: 'same-origin' })
        const contentType = res.headers.get('content-type') ?? ''
        if (!res.ok || !contentType.startsWith('image/')) continue
        const blob = await res.blob()
        if (signal.aborted) break
        const encoded = await decodeAndShrinkToWebp(blob)
        if (!encoded || signal.aborted) continue
        await withIndex(async () => {
          const record: CacheRecord = {
            key: candidate.key,
            blob: encoded.blob,
            w: encoded.w,
            h: encoded.h,
            color: encoded.color,
            book: candidate.book,
            page: candidate.page,
            date: today,
            bytes: encoded.blob.size,
            at: Date.now(),
            title: candidate.title,
            author: candidate.author,
          }
          if ((await idb('readwrite', store => store.put(record), STORE_ART)) === undefined) return
          const all = (await readAllArt()).sort((a, b) => a.at - b.at)
          let total = all.reduce((sum, entry) => sum + entry.bytes, 0)
          while (all.length > 1 && (total > CACHE_LIMIT || all.length > MAX_CACHE_ENTRIES)) {
            const oldest = all.shift()!
            total -= oldest.bytes
            await idb('readwrite', store => store.delete(oldest.key), STORE_ART)
          }
        })
      } catch {
        // 后台预热失败不影响页面
      }
    }
    if (!signal.aborted) await warmCachedDailyArt(params.coversOnly)
  }

  let timer: number | undefined
  if (typeof window !== 'undefined') {
    timer = window.setTimeout(() => void run(), 3000)
  }

  return () => {
    controller.abort()
    if (timer !== undefined) window.clearTimeout(timer)
  }
}
