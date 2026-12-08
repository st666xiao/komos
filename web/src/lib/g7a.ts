export type FollowingUnit = 'volume' | 'chapter'
export type FinishedNextStatus = 'unread_next' | 'reading_next' | 'ended' | 'awaiting_next'

export function formatFollowingBadge(count: number, unit: FollowingUnit): string {
  return `+${count} ${unit === 'chapter' ? '话' : '卷'}`
}

export function formatFollowingRange(
  first: string,
  last: string,
  count: number,
  unit: FollowingUnit,
): string {
  const unitLabel = unit === 'chapter' ? '话' : '卷'
  const a = first.trim()
  const b = last.trim()
  if (!a) return `新到 ${count} ${unitLabel}`
  if (count <= 1 || !b || a === b) return `新到 第 ${a} ${unitLabel}`
  return `新到 第 ${a}–${b} ${unitLabel}`
}

function daysBetweenCalendar(iso: string, now: number): number | null {
  const ms = Date.parse(iso)
  if (!Number.isFinite(ms)) return null
  const today = new Date(now)
  const target = new Date(ms)
  const todayStart = Date.UTC(today.getUTCFullYear(), today.getUTCMonth(), today.getUTCDate())
  const targetStart = Date.UTC(target.getUTCFullYear(), target.getUTCMonth(), target.getUTCDate())
  return Math.max(0, Math.round((todayStart - targetStart) / 86_400_000))
}

export function formatRelativeDay(iso: string, now = Date.now()): string {
  const days = daysBetweenCalendar(iso, now)
  if (days === null) return iso.slice(0, 10)
  if (days === 0) return '今天'
  if (days === 1) return '昨天'
  if (days <= 6) return `${days} 天前`
  if (days <= 13) return `${days} 天前`
  return `${days} 天前`
}

export function formatFinishedDate(iso: string, now = Date.now()): string {
  const days = daysBetweenCalendar(iso, now)
  if (days === 0) return '今天'
  if (days === 1) return '昨天'
  const ms = Date.parse(iso)
  if (!Number.isFinite(ms)) return iso.slice(5, 10)
  const d = new Date(ms)
  const m = String(d.getUTCMonth() + 1).padStart(2, '0')
  const day = String(d.getUTCDate()).padStart(2, '0')
  return `${m}-${day}`
}

export function isAtEpubEnd(position: number, totalPositions: number, percent: number): boolean {
  if (totalPositions <= 1) return true
  return position >= totalPositions || percent >= 100
}

export function formatBgmCacheStatus(
  fetchedAt: number | string | null | undefined,
  stale?: boolean,
  now = Date.now(),
): { stale: boolean; text: string } | null {
  if (fetchedAt == null || fetchedAt === '') return null
  let ms: number
  if (typeof fetchedAt === 'number') {
    ms = fetchedAt < 10_000_000_000 ? fetchedAt * 1000 : fetchedAt
  } else {
    ms = Date.parse(fetchedAt)
  }
  if (!Number.isFinite(ms)) return null
  const days = Math.max(0, Math.floor((now - ms) / 86_400_000))
  if (stale) {
    return {
      stale: true,
      text: days === 0 ? '更新失败，显示的是今天的资料' : `更新失败，显示的是 ${days} 天前的资料`,
    }
  }
  return {
    stale: false,
    text: days === 0 ? '今天更新' : `${days} 天前更新`,
  }
}

export function groupBgmAuthors(authors?: { name: string; role?: string }[]) {
  if (!authors?.length) return []
  const byName = new Map<string, string[]>()
  for (const item of authors) {
    const name = item.name?.trim()
    if (!name) continue
    const roles = byName.get(name) ?? []
    const role = item.role?.trim()
    if (role && !roles.includes(role)) roles.push(role)
    byName.set(name, roles)
  }
  return [...byName.entries()].map(([name, roles]) => ({ name, roles }))
}

export function formatBgmEvidence(evidence?: Record<string, number | string | boolean | null> | null): string[] {
  if (!evidence) return []
  const labels: Record<string, string> = {
    title: '标题',
    platform: '类型',
    type: '类型',
    year: '年份',
    date: '日期',
    author: '作者',
    authors: '作者',
    volumes: '卷数',
  }
  const out: string[] = []
  for (const [key, val] of Object.entries(evidence)) {
    if (val === null || val === undefined || val === false) continue
    if (key === 'exact' && val === true) {
      out.push('精确匹配')
      continue
    }
    const label = labels[key] ?? key
    if (typeof val === 'number') {
      out.push(`${label} ${Number.isInteger(val) ? val : val.toFixed(2)}`)
    } else if (typeof val === 'boolean') {
      out.push(label)
    } else if (String(val).trim()) {
      out.push(`${label} ${String(val).trim()}`)
    }
  }
  return out
}

export function compactCount(n: number): string {
  if (!Number.isFinite(n)) return ''
  if (n >= 1000) return `${(n / 1000).toFixed(1)}k`
  return String(Math.round(n))
}
