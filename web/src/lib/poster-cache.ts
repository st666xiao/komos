import { listBooks } from '../api/books'
import { seriesThumbnail } from '../api/series'
import { getMe, type User } from '../api/users'

const maxImages = 40
const maxBytes = 3_000_000
const storeName = 'covers'

function openPosters() {
  return new Promise<IDBDatabase>((resolve, reject) => {
    const request = indexedDB.open('komga-login-posters', 1)
    request.onupgradeneeded = () => request.result.createObjectStore(storeName)
    request.onsuccess = () => resolve(request.result)
    request.onerror = () => reject(request.error)
  })
}

export async function readPosters(): Promise<Blob[]> {
  try {
    const db = await openPosters()
    try {
      return await new Promise<Blob[]>((resolve, reject) => {
        const request = db.transaction(storeName).objectStore(storeName).getAll(undefined, maxImages)
        request.onsuccess = () => resolve(request.result)
        request.onerror = () => reject(request.error)
      })
    } finally {
      db.close()
    }
  } catch {
    return []
  }
}

async function replacePosters(db: IDBDatabase, images: Blob[]) {
  await new Promise<void>((resolve, reject) => {
    const transaction = db.transaction(storeName, 'readwrite')
    const store = transaction.objectStore(storeName)
    transaction.oncomplete = () => resolve()
    transaction.onabort = () => reject(transaction.error)
    store.clear()
    images.forEach((image, index) => store.put(image, index))
  })
}

async function coverWithinBudget(id: string, budget: number, signal: AbortSignal) {
  const response = await fetch(seriesThumbnail(id), { signal, credentials: 'same-origin', cache: 'no-store' })
  const type = response.headers.get('content-type') ?? ''
  if (!response.ok || !type.startsWith('image/') || Number(response.headers.get('content-length')) > budget) {
    await response.body?.cancel()
    return
  }
  const body = response.body?.getReader()
  if (!body) return
  const chunks: BlobPart[] = []
  let bytes = 0
  try {
    while (true) {
      const { value, done } = await body.read()
      if (done) break
      bytes += value.byteLength
      if (bytes > budget) {
        await body.cancel()
        return
      }
      chunks.push(value.slice().buffer)
    }
    if (bytes) return new Blob(chunks, { type })
  } finally {
    body.releaseLock()
  }
}

export function schedulePosterRefresh(user: User) {
  const controller = new AbortController()
  const { signal } = controller
  let idle: number | undefined
  let timer: number | undefined

  async function refresh(db: IDBDatabase) {
    try {
      signal.throwIfAborted()
      // Base candidates on readable books so a newly scanned, empty or
      // unsupported series does not produce a wave of thumbnail misses.
      const query = new URLSearchParams({ size: '100', media_status: 'READY', sort: 'createdDate,desc' })
      const { content } = await listBooks(query, signal)
      const series = new Set(content.filter(book => !book.deleted && book.media.pagesCount > 0)
        .map(book => book.seriesId))
      const images: Blob[] = []
      let remaining = maxBytes
      for (const id of [...series].slice(0, maxImages)) {
        if (!remaining || signal.aborted) break
        const image = await coverWithinBudget(id, remaining, signal).catch(() => undefined)
        if (!image) continue
        images.push(image)
        remaining -= image.size
      }
      signal.throwIfAborted()
      // The session cookie can change in another tab while the covers are fetched.
      const active = await getMe()
      if (!signal.aborted && active.id === user.id) await replacePosters(db, images)
    } catch {
      // Image warmup is optional. Login and navigation stay usable without it.
    } finally {
      db.close()
    }
  }

  void openPosters().then(async db => {
    const restricted = !user.sharedAllLibraries || user.ageRestriction ||
      user.labelsAllow.length || user.labelsExclude.length
    try {
      if (restricted && !signal.aborted) await replacePosters(db, [])
    } catch {
      db.close()
      return
    }
    if (signal.aborted) {
      db.close()
      return
    }
    if (typeof window.requestIdleCallback === 'function') {
      idle = window.requestIdleCallback(() => { idle = undefined; void refresh(db) }, { timeout: 2000 })
    } else {
      timer = window.setTimeout(() => { timer = undefined; void refresh(db) }, 500)
    }
    signal.addEventListener('abort', () => {
      if (idle !== undefined) window.cancelIdleCallback(idle)
      if (timer !== undefined) window.clearTimeout(timer)
      if (idle !== undefined || timer !== undefined) db.close()
    }, { once: true })
  }).catch(() => {})

  return () => controller.abort()
}
