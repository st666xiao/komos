import type { ExternalSource, IdleMatchStatus, UnmatchedCandidate, UnmatchedItem } from '../api/ext'

export interface FormattedEvidence {
  label: string
  bad: boolean
}

export interface FormattedIdleStatus {
  processedToday: number
  remaining: number
  windowText: string
  paused: boolean
  isBanned: boolean
  pauseReasonText: string
  resumeAtText: string
}

export interface UnmatchedCounts {
  all: number
  ehentai: number
  dlsite: number
  bangumi: number
  needsReview: number
}

const IGNORED_EVIDENCE_KEYS = new Set([
  'raw',
  'score',
  'conflict_cap',
  'language_cap',
  'ai_cap',
])

const EVIDENCE_LABELS: Record<string, string> = {
  title: '标题',
  pages: '页数',
  language: '语言',
  names: '作者',
  author: '作者',
  authors: '作者',
  numbers: '卷号',
  platform: '类型',
  work_type: '类型',
  type: '类型',
  series: '系列',
  ai: 'AI',
  cover: '封面',
  expunged: '已删',
  year: '年份',
  date: '日期',
  fallback: '兜底',
}

const POSITIVE_EVIDENCE_TEXT: Record<string, string> = {
  pages: '页数相近',
  language: '语言一致',
  names: '作者一致',
  series: '系列',
}

const CONFLICT_EVIDENCE_TEXT: Record<string, string> = {
  pages: '页数冲突',
  language: '语言冲突',
  names: '作者冲突',
  numbers: '编号冲突',
  platform: '类型冲突',
  work_type: '类型冲突',
  ai: 'AI 冲突',
  expunged: '已删画廊',
}

export function candidateBindRef(source: ExternalSource, candidate: UnmatchedCandidate): string {
  if (source === 'ehentai') {
    if (candidate.url?.trim()) return candidate.url.trim()
    if (candidate.gid != null && candidate.token) return `${candidate.gid}/${candidate.token}`
    return candidate.gid != null ? String(candidate.gid) : ''
  }
  if (source === 'dlsite') {
    if (candidate.workno?.trim()) return candidate.workno.trim()
    if (candidate.url?.trim()) return candidate.url.trim()
    return ''
  }
  if (candidate.url?.trim()) return candidate.url.trim()
  if (candidate.id != null) return String(candidate.id)
  return ''
}

export function candidateCover(candidate: Pick<UnmatchedCandidate, 'thumb' | 'cover'>): string | undefined {
  const thumb = typeof candidate.thumb === 'string' ? candidate.thumb.trim() : ''
  if (thumb) return thumb
  const cover = typeof candidate.cover === 'string' ? candidate.cover.trim() : ''
  if (cover) return cover
  return undefined
}

export function formatCandidateEvidence(
  evidence?: Record<string, number | string | boolean | null> | null,
): FormattedEvidence[] {
  if (!evidence) return []
  const out: FormattedEvidence[] = []
  for (const [key, raw] of Object.entries(evidence)) {
    if (IGNORED_EVIDENCE_KEYS.has(key)) continue
    if (raw === null || raw === undefined || raw === false) continue

    if (typeof raw === 'number') {
      if (raw < 0) {
        out.push({
          label: CONFLICT_EVIDENCE_TEXT[key] ?? `${EVIDENCE_LABELS[key] ?? key}冲突`,
          bad: true,
        })
      } else if (key === 'title') {
        out.push({
          label: `标题 ${Number.isInteger(raw) ? raw : raw.toFixed(2)}`,
          bad: false,
        })
      } else if (POSITIVE_EVIDENCE_TEXT[key]) {
        out.push({ label: POSITIVE_EVIDENCE_TEXT[key], bad: false })
      } else {
        const name = EVIDENCE_LABELS[key] ?? key
        out.push({
          label: `${name} ${Number.isInteger(raw) ? raw : raw.toFixed(2)}`,
          bad: false,
        })
      }
      continue
    }

    if (typeof raw === 'boolean') {
      out.push({ label: EVIDENCE_LABELS[key] ?? key, bad: key === 'expunged' })
      continue
    }

    const text = String(raw).trim()
    if (!text) continue
    const lower = text.toLowerCase()
    const bad = lower.includes('冲突') || lower.includes('conflict') || lower.includes('mismatch')
    const name = EVIDENCE_LABELS[key] ?? key
    out.push({ label: `${name} ${text}`, bad })
  }
  return out
}

export function formatUnmatchedReason(
  reason?: string | null,
  score?: number | null,
  candidateCount = 0,
): { text: string; low: boolean } {
  const scoreText = typeof score === 'number' && Number.isFinite(score) && score > 0
    ? score.toFixed(2)
    : ''
  if (reason === 'needs_review') {
    return {
      text: scoreText ? `待确认 · 最高 ${scoreText}` : '待确认',
      low: false,
    }
  }
  if (reason === 'low_confidence') {
    return {
      text: scoreText ? `分数过低 · 最高 ${scoreText}` : '分数过低',
      low: true,
    }
  }
  if (reason === 'no_results' || candidateCount === 0) {
    return { text: '没找到 · 无候选', low: true }
  }
  if (reason === 'no_titles') {
    return { text: '缺少可用标题', low: true }
  }
  return { text: reason?.trim() || '未配对', low: true }
}

function toMs(ts?: number | string | null): number | null {
  if (ts === null || ts === undefined || ts === '') return null
  if (typeof ts === 'number') {
    if (!Number.isFinite(ts) || ts <= 0) return null
    return ts < 10_000_000_000 ? ts * 1000 : ts
  }
  const parsed = Date.parse(ts)
  return Number.isFinite(parsed) ? parsed : null
}

function formatMonthDayTime(ms: number): string {
  const d = new Date(ms)
  const mm = String(d.getMonth() + 1).padStart(2, '0')
  const dd = String(d.getDate()).padStart(2, '0')
  const hh = String(d.getHours()).padStart(2, '0')
  const min = String(d.getMinutes()).padStart(2, '0')
  return `${mm}-${dd} ${hh}:${min}`
}

export function formatUnmatchedTime(ts?: number | string | null, trigger?: string | null): string {
  const ms = toMs(ts)
  const datePart = ms !== null ? formatMonthDayTime(ms) : ''
  const triggerMap: Record<string, string> = {
    idle: '后台',
    background: '后台',
    manual: '手动',
    view: '打开详情时',
  }
  const triggerPart = trigger ? (triggerMap[trigger] ?? trigger) : ''
  return [datePart, triggerPart].filter(Boolean).join(' ')
}

function formatPauseReason(reason?: string | null): string {
  if (!reason) return '手动暂停'
  if (reason === 'manual') return '手动暂停'
  if (reason === 'banned') return '疑似被封 / IP 限制'
  if (reason === 'consecutive_failures') return '连续请求失败'
  if (reason.startsWith('http_')) return `上游限流 (${reason.slice(5)})`
  return reason
}

export function formatIdleStatus(status: IdleMatchStatus, now = Date.now()): FormattedIdleStatus {
  const processedToday = status.today_done ?? status.processed_today ?? 0
  const remaining = status.pending ?? status.remaining ?? 0
  const rawWindow = status.window?.trim()
  const windowText = rawWindow ? rawWindow.replace('-', '–') : '全天'
  const pausedUntilMs = toMs(status.paused_until)
  const paused = Boolean(status.paused || (pausedUntilMs !== null && pausedUntilMs > now))
  const reasonRaw = status.pause_reason?.trim() || ''
  const isBanned = paused && (reasonRaw === 'banned' || reasonRaw.startsWith('http_429') || reasonRaw.startsWith('http_509'))
  const pauseReasonText = paused ? formatPauseReason(reasonRaw || (status.paused ? 'manual' : '')) : ''
  const resumeAtText = paused && pausedUntilMs !== null ? formatMonthDayTime(pausedUntilMs) : ''
  return {
    processedToday,
    remaining,
    windowText,
    paused,
    isBanned,
    pauseReasonText,
    resumeAtText,
  }
}

export function filterUnmatched(
  items: readonly UnmatchedItem[],
  source: 'all' | ExternalSource,
  onlyNeedsReview: boolean,
): UnmatchedItem[] {
  return [...items]
    .filter(item => (source === 'all' || item.source === source))
    .filter(item => (!onlyNeedsReview || item.reason === 'needs_review'))
    .sort((a, b) => (Number(b.at ?? 0) - Number(a.at ?? 0)))
}

export function countUnmatched(items: readonly UnmatchedItem[]): UnmatchedCounts {
  const counts: UnmatchedCounts = {
    all: items.length,
    ehentai: 0,
    dlsite: 0,
    bangumi: 0,
    needsReview: 0,
  }
  for (const item of items) {
    if (item.source === 'ehentai') counts.ehentai++
    else if (item.source === 'dlsite') counts.dlsite++
    else if (item.source === 'bangumi') counts.bangumi++
    if (item.reason === 'needs_review') counts.needsReview++
  }
  return counts
}

export function isScraperOfflineError(error: unknown): boolean {
  if (typeof error !== 'object' || error === null || !('status' in error)) return false
  const status = (error as { status: unknown }).status
  return typeof status === 'number' && [0, 502, 503, 504].includes(status)
}
