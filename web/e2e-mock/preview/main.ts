// 手机预览：不改阅读器代码，只把接口换成假数据，再启动真实的前端（src/main.ts）。
// 构建：npx vite build -c e2e-mock/preview/vite.config.ts（在 web/ 下运行）。
import { bookId, createFakeApi, pageSvg } from '../fake-api'

// 预览页可能跑在禁用存储的沙盒里，存储不可用时换成内存里的。
try {
  localStorage.getItem('komos-preview')
} catch {
  const memory = new Map<string, string>()
  const storage = {
    get length() { return memory.size },
    key: (index: number) => [...memory.keys()][index] ?? null,
    getItem: (key: string) => memory.get(key) ?? null,
    setItem: (key: string, value: string) => { memory.set(key, String(value)) },
    removeItem: (key: string) => { memory.delete(key) },
    clear: () => memory.clear(),
  }
  for (const name of ['localStorage', 'sessionStorage']) {
    Object.defineProperty(window, name, { value: storage, configurable: true })
  }
}

const fake = createFakeApi({ pages: 10 })
const realFetch = window.fetch.bind(window)
window.fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
  const request = new Request(input, init)
  const url = new URL(request.url, location.href)
  if (url.origin === location.origin) {
    const body = request.method === 'GET' || request.method === 'HEAD' ? '' : await request.text()
    const answer = fake.handle(url, request.method, body)
    if (answer) {
      const empty = answer.status === 204 || answer.status === 304
      return new Response(empty ? null : answer.body ?? '', {
        status: answer.status, headers: answer.contentType ? { 'Content-Type': answer.contentType } : {},
      })
    }
  }
  return realFetch(input, init)
}

// 服务端推送在预览里用不上。
class SilentEventSource extends EventTarget {
  static readonly CONNECTING = 0
  static readonly OPEN = 1
  static readonly CLOSED = 2
  readyState = 1
  url: string
  withCredentials = false
  onopen = null
  onmessage = null
  onerror = null
  constructor(url: string | URL) { super(); this.url = String(url) }
  close() { this.readyState = 2 }
}
window.EventSource = SilentEventSource as unknown as typeof EventSource

// 缩略图是 <img src> 直接请求的，预览里换成同一张测试图。
const thumbnail = /\/api\/v1\/books\/[^/]+\/pages\/(\d+)\/thumbnail$/
function swapThumbnail(image: HTMLImageElement) {
  const match = thumbnail.exec(image.getAttribute('src') ?? '')
  if (match) image.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(pageSvg(Number(match[1])))
}
new MutationObserver(records => {
  for (const record of records) {
    if (record.type === 'attributes' && record.target instanceof HTMLImageElement) swapThumbnail(record.target)
    for (const node of record.addedNodes) {
      if (node instanceof HTMLImageElement) swapThumbnail(node)
      else if (node instanceof Element) node.querySelectorAll('img').forEach(swapThumbnail)
    }
  }
}).observe(document, { subtree: true, childList: true, attributes: true, attributeFilter: ['src'] })

history.replaceState(null, '', '/books/' + bookId + '/read?page=1')
void import('../../src/main.ts')
