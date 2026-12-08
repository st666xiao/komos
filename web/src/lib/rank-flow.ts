import type { RatingsRefreshStatus } from '../api/ext'

const DAY_MS = 86_400_000

function toMs(ts: number): number {
  return ts > 1e12 ? ts : ts * 1000
}

function localDayStart(ms: number): number {
  const d = new Date(ms)
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime()
}

function localDayDiff(tsMs: number, nowMs: number): number {
  return Math.round((localDayStart(nowMs) - localDayStart(tsMs)) / DAY_MS)
}

function pad2(n: number): string {
  return String(n).padStart(2, '0')
}

export function freshness(
  newestFetchAt: number | null | undefined,
  now: number = Date.now(),
): { text: string; old: boolean } {
  if (newestFetchAt == null || !Number.isFinite(newestFetchAt) || newestFetchAt <= 0) {
    return { text: '尚未刷新', old: true }
  }
  const fetchMs = toMs(newestFetchAt)
  const nowMs = toMs(now)
  const old = nowMs - fetchMs > DAY_MS
  const d = new Date(fetchMs)
  const hhmm = `${pad2(d.getHours())}:${pad2(d.getMinutes())}`
  const diff = localDayDiff(fetchMs, nowMs)
  if (diff <= 0) return { text: `今天 ${hhmm}`, old }
  if (diff === 1) return { text: `昨天 ${hhmm}`, old }
  return { text: `${diff} 天前`, old }
}

export function refreshProgress(
  status: Pick<RatingsRefreshStatus, 'galleries' | 'due'> | null | undefined,
): number {
  const galleries = status?.galleries
  if (galleries == null || !Number.isFinite(galleries) || galleries <= 0) return 0
  const due = status?.due ?? galleries
  const ratio = (galleries - (Number.isFinite(due) ? due : galleries)) / galleries
  return Math.max(0, Math.min(1, ratio))
}

export function isNewEntry(
  ba: number | null | undefined,
  now: number = Date.now(),
  days = 7,
): boolean {
  if (ba == null || !Number.isFinite(ba) || ba <= 0 || days <= 0) return false
  const age = toMs(now) - toMs(ba)
  return age >= 0 && age <= days * DAY_MS
}

export function deltaText(delta: number | null | undefined, minAbs = 0.05): string {
  if (delta == null || !Number.isFinite(delta) || delta === 0 || Math.abs(delta) < minAbs) {
    return ''
  }
  const sign = delta > 0 ? '▲' : '▼'
  const num = Math.abs(delta).toFixed(2).replace(/^0(?=\.)/, '')
  return `${sign}${num}`
}

export function deltaMap(
  items: ReadonlyArray<{ book_id: string; delta?: number | null }> | null | undefined,
): Map<string, number> {
  const map = new Map<string, number>()
  if (!items) return map
  for (const item of items) {
    if (item && item.book_id && item.delta != null && Number.isFinite(item.delta)) {
      map.set(item.book_id, item.delta)
    }
  }
  return map
}

export function isSameLocalDay(
  ts: number | null | undefined,
  now: number = Date.now(),
): boolean {
  if (ts == null || !Number.isFinite(ts) || ts <= 0) return false
  return localDayDiff(toMs(ts), toMs(now)) === 0
}

export function hasTodayFlow(
  status: Pick<RatingsRefreshStatus, 'last'> | null | undefined,
  now: number = Date.now(),
): boolean {
  return (
    !!status?.last &&
    isSameLocalDay(status.last.at, now) &&
    status.last.changed + status.last.new_high > 0
  )
}

export function isTodayDate(
  since: string | number | null | undefined,
  now: number = Date.now(),
): boolean {
  if (since == null || since === '') return false
  const nowMs = toMs(now)
  if (typeof since === 'number') return isSameLocalDay(since, nowMs)
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(since.trim())
  if (m) {
    const nowDate = new Date(nowMs)
    return (
      Number(m[1]) === nowDate.getFullYear() &&
      Number(m[2]) === nowDate.getMonth() + 1 &&
      Number(m[3]) === nowDate.getDate()
    )
  }
  const parsed = Date.parse(since)
  return Number.isFinite(parsed) && isSameLocalDay(parsed, nowMs)
}

export function relativeDayLabel(ts: number, now: number = Date.now()): string {
  const diff = localDayDiff(toMs(ts), toMs(now))
  if (diff <= 0) return '今天'
  if (diff === 1) return '昨天'
  return `${diff} 天前`
}

export function snapshotHintDates(
  firstDay: string | null | undefined,
  now: number = Date.now(),
): { start: string; tomorrow: string; week: string } {
  const nowDate = new Date(toMs(now))
  let base = new Date(nowDate.getFullYear(), nowDate.getMonth(), nowDate.getDate())
  if (firstDay) {
    const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(firstDay.trim())
    if (m) {
      base = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]))
    } else {
      const parsed = Date.parse(firstDay)
      if (Number.isFinite(parsed)) {
        const d = new Date(parsed)
        base = new Date(d.getFullYear(), d.getMonth(), d.getDate())
      }
    }
  }
  const fmt = (d: Date) => `${d.getMonth() + 1} 月 ${d.getDate()} 日`
  const addDays = (n: number) => new Date(base.getFullYear(), base.getMonth(), base.getDate() + n)
  return {
    start: fmt(base),
    tomorrow: fmt(addDays(1)),
    week: fmt(addDays(7)),
  }
}
