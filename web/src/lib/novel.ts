import type {
  NovelExploreKind,
  NovelImportPreviewItem,
  NovelTocItem,
} from '../api/novel.ts'

export function titleHue(title: string): number {
  const trimmed = title.trim()
  if (!trimmed) return 0
  let hash = 2166136261
  for (let i = 0; i < trimmed.length; i++) {
    hash ^= trimmed.charCodeAt(i)
    hash = Math.imul(hash, 16777619)
  }
  return (hash >>> 0) % 360
}

export function isCoverImageValid(width: number, height: number): boolean {
  return Number.isFinite(width) && Number.isFinite(height) && width >= 120 && height >= 160
}

export function sourceStatusInfo(source: {
  enabled: boolean
  needsLogin: boolean
  loggedIn: boolean
  needsBrowser: boolean
  missingJavaApis: string[]
  lastTestStatus: string | null
  checkIssues?: unknown[]
}): { tone: 'ok' | 'warn' | 'bad' | 'off'; label: string; needsAttention: boolean } {
  if (!source.enabled) {
    return { tone: 'off', label: '停用', needsAttention: false }
  }
  if (source.needsLogin && !source.loggedIn) {
    return { tone: 'warn', label: '要登录', needsAttention: true }
  }
  if (source.lastTestStatus === 'failed') {
    return { tone: 'bad', label: '不能用', needsAttention: true }
  }
  if (
    source.needsBrowser
    || source.missingJavaApis.length > 0
    || (source.checkIssues?.length ?? 0) > 0
    || source.lastTestStatus === 'partial'
  ) {
    return { tone: 'warn', label: '有问题', needsAttention: true }
  }
  if (source.lastTestStatus === 'ok') {
    return { tone: 'ok', label: '能用', needsAttention: false }
  }
  return { tone: 'ok', label: '未测试', needsAttention: false }
}

export function classifyPreviewIssues(items: NovelImportPreviewItem[]) {
  const needLogin: NovelImportPreviewItem[] = []
  const needBrowser: NovelImportPreviewItem[] = []
  const missingApis: NovelImportPreviewItem[] = []
  const invalid: NovelImportPreviewItem[] = []
  const duplicates: NovelImportPreviewItem[] = []

  for (const item of items) {
    if (item.category === 'invalid') {
      invalid.push(item)
    } else {
      if (item.needsLogin) needLogin.push(item)
      if (item.needsBrowser) needBrowser.push(item)
      if (item.missingJavaApis.length > 0) missingApis.push(item)
    }
    if (item.duplicate) duplicates.push(item)
  }

  return { needLogin, needBrowser, missingApis, invalid, duplicates }
}

export interface TocSegment {
  label: string
  items: NovelTocItem[]
}

export function buildTocSegments(
  chapters: NovelTocItem[],
  order: 'asc' | 'desc',
  segmentSize = 150,
): TocSegment[] {
  const ordered = order === 'desc' ? [...chapters].reverse() : [...chapters]
  if (ordered.length === 0) return []
  const size = Math.max(1, segmentSize)
  const segments: TocSegment[] = []
  for (let i = 0; i < ordered.length; i += size) {
    const slice = ordered.slice(i, i + size)
    const first = slice[0]
    const last = slice[slice.length - 1]
    segments.push({
      label: `${first.index + 1}–${last.index + 1}`,
      items: slice,
    })
  }
  return segments
}

export function findSegmentForChapter(segments: TocSegment[], chapterIndex: number): number {
  const idx = segments.findIndex(seg => seg.items.some(item => item.index === chapterIndex))
  return idx >= 0 ? idx : 0
}

export function highlightKeyword(text: string, keyword: string): Array<{ text: string; match: boolean }> {
  const kw = keyword.trim()
  if (!kw || !text) return [{ text, match: false }]
  const lowerText = text.toLowerCase()
  const lowerKw = kw.toLowerCase()
  const parts: Array<{ text: string; match: boolean }> = []
  let cursor = 0
  while (cursor < text.length) {
    const found = lowerText.indexOf(lowerKw, cursor)
    if (found < 0) {
      parts.push({ text: text.slice(cursor), match: false })
      break
    }
    if (found > cursor) {
      parts.push({ text: text.slice(cursor, found), match: false })
    }
    parts.push({ text: text.slice(found, found + kw.length), match: true })
    cursor = found + kw.length
  }
  return parts
}

export function parseExploreKindDisplay(kind: NovelExploreKind): {
  kindType: 'url' | 'text' | 'button' | 'toggle' | 'select'
  label: string
  options: string[]
  defaultValue: string
} {
  const rawType = (kind.type ?? 'url').trim().toLowerCase()
  const kindType = rawType === 'text' || rawType === 'button' || rawType === 'toggle' || rawType === 'select'
    ? rawType
    : 'url'
  let label = (kind.viewName ?? '').trim()
  if ((label.startsWith("'") && label.endsWith("'")) || (label.startsWith('"') && label.endsWith('"'))) {
    label = label.slice(1, -1).trim()
  }
  if (!label || kindType === 'url') {
    label = kind.title.trim()
  }
  const options = (kind.chars ?? [])
    .filter((v): v is string => typeof v === 'string')
    .map(v => v.trim())
    .filter(Boolean)
  const defaultValue = (kind.default ?? options[0] ?? '').trim()
  return { kindType, label, options, defaultValue }
}

export function computeShelfProgress(chapterIndex: number, totalChapters: number): number {
  if (!totalChapters || totalChapters <= 0) return 0
  if (chapterIndex < 0) return 0
  const pct = Math.round(((chapterIndex + 1) / totalChapters) * 100)
  return Math.max(0, Math.min(100, pct))
}

export function parseChapterCountHint(title: string | null | undefined): number | null {
  if (!title) return null
  const m = title.match(/第\s*(\d+)\s*章/) ?? title.match(/(\d+)/)
  if (!m) return null
  const num = Number.parseInt(m[1], 10)
  return Number.isFinite(num) && num > 0 ? num : null
}
