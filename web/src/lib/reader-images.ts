// Leave capacity in the server's four raw-page streams for other reading requests.
const limit = 2
let running = 0
const waiting = new Set<{ current: () => boolean; start: () => void }>()

function startWaiting() {
  while (running < limit && waiting.size) {
    const next = [...waiting].find(item => item.current()) ?? waiting.values().next().value
    if (!next) return
    waiting.delete(next)
    running++
    next.start()
  }
}

export function scheduleReaderImage(current: () => boolean, load: () => void) {
  let started = false
  let released = false
  const request = {
    current,
    start() {
      started = true
      load()
    },
  }
  waiting.add(request)
  // All new pages from this render should join the queue before choosing.
  queueMicrotask(startWaiting)
  return () => {
    if (released) return
    released = true
    waiting.delete(request)
    if (started) running--
    queueMicrotask(startWaiting)
  }
}

const maxRetries = 3
const defaultRetryDelay = 1000
const maxRetryDelay = 10_000

function retryDelay(header: string | null) {
  if (!header) return defaultRetryDelay
  if (/^\d+$/.test(header)) return Number(header) * 1000
  const date = Date.parse(header)
  return Number.isNaN(date) ? defaultRetryDelay : Math.max(0, date - Date.now())
}

function waitForRetry(ms: number, signal: AbortSignal) {
  return new Promise<void>((resolve, reject) => {
    signal.throwIfAborted()
    const timer = setTimeout(() => {
      signal.removeEventListener('abort', abort)
      resolve()
    }, ms)
    function abort() {
      clearTimeout(timer)
      reject(signal.reason)
    }
    signal.addEventListener('abort', abort, { once: true })
  })
}

export async function fetchReaderImage(src: string, signal: AbortSignal, reload: boolean) {
  for (let retries = 0; ; retries++) {
    const response = await fetch(src, { signal, cache: reload ? 'reload' : 'default' })
    if (response.ok) return response.blob()
    await response.body?.cancel()
    const delay = retryDelay(response.headers.get('Retry-After'))
    if (response.status !== 503 || retries === maxRetries || delay > maxRetryDelay) {
      throw new Error('Page image request failed')
    }
    await waitForRetry(delay, signal)
  }
}
