// 不依赖服务端的假接口：浏览器测试（Playwright 的 page.route）和手机预览（替换 fetch）共用。
// 测试图全部在这里用 SVG 画出：色块、页码和一行行小字，不用任何真实漫画图。

export type FakeDirection = 'ltr' | 'rtl' | 'vertical' | 'strip'

export interface FakeOptions {
  pages?: number
  direction?: FakeDirection
  gestures?: boolean
  /** 页面大小：fit 适合屏幕、width 按宽度、shrink 缩小、height 按高度、original 原始大小。 */
  zoom?: 'fit' | 'width' | 'shrink' | 'height' | 'original'
  /** 长条模式的页面大小。 */
  stripZoom?: 'width' | 'original'
  /** 打开时服务端记录的进度页码；0 表示没有进度。 */
  savedPage?: number
}

export interface FakeResponse {
  status: number
  contentType?: string
  body?: string
}

export interface FakeRecord {
  method: string
  path: string
  body: string
}

export const bookId = 'pinch-demo'
const seriesId = 'pinch-series'
export const pageWidth = 900
export const pageHeight = 1350
const colors = ['#d9534f', '#f0ad4e', '#5cb85c', '#5bc0de', '#428bca', '#9b59b6', '#e67e22', '#16a085', '#c0392b', '#2c3e50']

function escapeXml(text: string) {
  return text.replace(/[&<>"]/g, char => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[char]!)
}

/** 一页测试图：四角色块、居中大页码、下半部分一段 9px 小字（1 倍下很难看清，放大后能读）。 */
export function pageSvg(number: number, width = pageWidth, height = pageHeight) {
  const color = colors[(number - 1) % colors.length]
  const cells: string[] = []
  const cell = width / 6
  for (let row = 0; row < 3; row++) {
    for (let column = 0; column < 6; column++) {
      if ((row + column) % 2) continue
      cells.push(`<rect x="${column * cell}" y="${row * cell}" width="${cell}" height="${cell}" fill="${color}" opacity="${0.25 + 0.1 * row}"/>`)
    }
  }
  const lines: string[] = []
  for (let line = 0; line < 12; line++) {
    lines.push(`<text x="70" y="${height * 0.62 + line * 14}" font-size="9" fill="#222">第 ${number} 页 · 小字第 ${line + 1} 行：放大后应能看清这一行的每一个字 0123456789</text>`)
  }
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`
    + `<rect width="${width}" height="${height}" fill="#fdfbf5"/>`
    + cells.join('')
    + `<rect x="0" y="0" width="${width}" height="${height}" fill="none" stroke="${color}" stroke-width="24"/>`
    + `<circle cx="${width / 2}" cy="${height * 0.36}" r="${width * 0.24}" fill="${color}"/>`
    + `<text x="${width / 2}" y="${height * 0.36 + 70}" font-size="200" font-weight="700" text-anchor="middle" fill="#fff">${number}</text>`
    + `<text x="${width / 2}" y="${height * 0.56}" font-size="40" text-anchor="middle" fill="#222">${escapeXml('测试页 ' + number)}</text>`
    + lines.join('')
    + `<rect x="40" y="${height - 120}" width="${width - 80}" height="80" fill="${color}" opacity=".5"/>`
    + `<text x="${width / 2}" y="${height - 68}" font-size="30" text-anchor="middle" fill="#222">p.${number} bottom</text>`
    + '</svg>'
}

function json(value: unknown, status = 200): FakeResponse {
  return { status, contentType: 'application/json', body: JSON.stringify(value) }
}

export function createFakeApi(options: FakeOptions = {}) {
  const total = options.pages ?? 8
  const records: FakeRecord[] = []
  const preferences: Record<string, unknown> = {
    comicReader: {
      direction: options.direction ?? 'ltr',
      gestures: options.gestures ?? true,
      ...(options.zoom ? { zoom: options.zoom } : {}),
      ...(options.stripZoom ? { stripZoom: options.stripZoom } : {}),
    },
  }
  const savedPage = options.savedPage ?? 0
  const now = '2026-12-01T00:00:00Z'
  const book = {
    id: bookId, libraryId: 'pinch-library', seriesId, name: '双指放大测试', seriesTitle: '测试系列', url: '/fake/pinch.cbz',
    created: now, number: 1, sizeBytes: 1, size: '1 B', fileLastModified: now, oneshot: false, deleted: false,
    metadata: {
      title: '双指放大测试', summary: '', number: '1', numberSort: 1, releaseDate: null, isbn: '', authors: [], tags: [], links: [],
      titleLock: false, summaryLock: false, numberLock: false, numberSortLock: false, releaseDateLock: false,
      authorsLock: false, tagsLock: false, isbnLock: false, linksLock: false,
    },
    readProgress: savedPage ? { page: savedPage, completed: false, readDate: now, deviceName: null } : null,
    media: { status: 'READY', mediaType: 'application/zip', pagesCount: total, mediaProfile: 'DIVINA', epubDivinaCompatible: false },
  }
  const series = { id: seriesId, name: '测试系列', metadata: { title: '测试系列', readingDirection: '' } }
  const pages = Array.from({ length: total }, (_, index) => ({
    number: index + 1, fileName: `p${index + 1}.svg`, mediaType: 'image/svg+xml', width: pageWidth, height: pageHeight,
  }))

  function handle(url: URL, method: string, body: string): FakeResponse | null {
    const path = url.pathname
    if (!path.startsWith('/api/') && !path.startsWith('/sse/')) return null
    if (method !== 'GET') records.push({ method, path, body })
    const bookPath = '/api/v1/books/' + bookId
    if (path === '/api/v1/claim') return json({ isClaimed: true })
    if (path === '/api/v2/users/me') {
      return json({ id: 'pinch-user', email: 'reader@example.test', roles: ['USER', 'PAGE_STREAMING', 'FILE_DOWNLOAD'],
        sharedAllLibraries: true, sharedLibrariesIds: [], labelsAllow: [], labelsExclude: [] })
    }
    if (path === '/api/rr/v1/features') return json({ novelEnabled: false, pluginsEnabled: false })
    if (path === '/api/rr/v1/preferences') {
      if (method === 'PATCH') {
        try { Object.assign(preferences, JSON.parse(body)) } catch { /* 忽略坏数据 */ }
      }
      return json(preferences)
    }
    if (path === bookPath) return json(book)
    if (path === bookPath + '/pages') return json(pages)
    if (path === bookPath + '/progression') {
      if (method === 'PUT') return { status: 204 }
      if (!savedPage) return { status: 204 }
      return json({
        modified: now,
        locator: { href: `p${savedPage}.svg`, type: 'image/svg+xml', locations: { position: savedPage, totalProgression: savedPage / total } },
      })
    }
    const image = new RegExp('^' + bookPath + '/pages/(\\d+)(/thumbnail)?$').exec(path)
    if (image) {
      const number = Number(image[1])
      if (number < 1 || number > total) return { status: 404 }
      return { status: 200, contentType: 'image/svg+xml', body: pageSvg(number) }
    }
    if (path.startsWith(bookPath + '/pinned-pages')) return json([])
    if (path === '/api/rr/v1/books/' + bookId + '/read-sessions') return json({ id: 'pinch-session' })
    if (path.startsWith('/api/rr/v1/books/' + bookId + '/read-sessions/')) return { status: 204 }
    if (path === '/api/v1/series/' + seriesId) return json(series)
    if (path === '/api/v1/series/' + seriesId + '/books') return json({ content: [book], totalElements: 1, totalPages: 1, number: 0, size: 1 })
    if (path.startsWith('/api/rr/v1/books/' + bookId + '/pinned-pages')) return json([])
    if (path.startsWith('/sse/')) return { status: 204 }
    return json({ message: 'fake api: no route for ' + method + ' ' + path }, 404)
  }

  /** 改变阅读进度的请求：进度写入和阅读记录。 */
  function progressWrites() {
    return records.filter(record => record.path.endsWith('/progression') || record.path.includes('/read-sessions/'))
  }

  return { handle, records, progressWrites, preferences, total }
}
