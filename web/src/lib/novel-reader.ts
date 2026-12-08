import type { NovelPurifyRule, NovelTocItem } from '../api/novel.ts'
import type { EpubTheme } from './epub.ts'

export interface NovelParagraph {
  text: string
  startOffset: number
  endOffset: number
}

export interface RulerCacheMetrics {
  readable: NovelTocItem[]
  total: number
  currentPos: number
  bookPercent: number
  cursorPercent: number
  cachedCount: number
  cachedBarPercent: number
  cachedAheadCount: number
}

export function splitParagraphs(content: string): NovelParagraph[] {
  const lines = content.split(/\r?\n/)
  const paragraphs: NovelParagraph[] = []
  let cursor = 0
  for (const raw of lines) {
    const cleaned = raw.replace(/^[\s\u3000]+|[\s\u3000]+$/g, '')
    if (!cleaned) continue
    const startOffset = cursor
    const endOffset = cursor + cleaned.length
    paragraphs.push({ text: cleaned, startOffset, endOffset })
    cursor = endOffset
  }
  return paragraphs
}

export function estimateReadingMinutes(content: string, charsPerMinute = 450): number {
  const nonWsChars = content.replace(/\s+/g, '').length
  if (nonWsChars <= 0) return 1
  return Math.max(1, Math.round(nonWsChars / Math.max(1, charsPerMinute)))
}

export function computeRulerCacheMetrics(
  tocItems: NovelTocItem[],
  currentChapterIndex: number,
): RulerCacheMetrics {
  const readable = tocItems.filter(item => !item.isVolume)
  const total = readable.length
  if (total === 0) {
    return {
      readable,
      total: 0,
      currentPos: 0,
      bookPercent: 0,
      cursorPercent: 0,
      cachedCount: 0,
      cachedBarPercent: 0,
      cachedAheadCount: 0,
    }
  }

  let currentPos = readable.findIndex(item => item.index === currentChapterIndex)
  if (currentPos < 0) {
    currentPos = readable.findIndex(item => item.index > currentChapterIndex)
    if (currentPos < 0) currentPos = total - 1
  }

  const cachedCount = readable.reduce((acc, item) => acc + (item.isCached ? 1 : 0), 0)
  let cachedAheadCount = 0
  for (let i = currentPos + 1; i < readable.length; i++) {
    if (!readable[i].isCached) break
    cachedAheadCount++
  }

  const bookPercent = Math.max(0, Math.min(100, Math.round(((currentPos + 1) / total) * 100)))
  const cursorPercent = total <= 1 ? 0 : (currentPos / (total - 1)) * 100
  const cachedBarPercent = (cachedCount / total) * 100

  return {
    readable,
    total,
    currentPos,
    bookPercent,
    cursorPercent,
    cachedCount,
    cachedBarPercent,
    cachedAheadCount,
  }
}

const tierRank: Record<NovelPurifyRule['scopeType'], number> = {
  global: 0,
  source: 1,
  book: 2,
}

export function filterApplicablePurifyRules(
  rules: NovelPurifyRule[],
  bookId: string,
  sourceId: string | null,
  sourceUrl: string | null,
): NovelPurifyRule[] {
  return rules
    .filter(rule => {
      if (rule.scopeType === 'global') return true
      if (rule.scopeType === 'book') return rule.scopeTarget === bookId
      if (rule.scopeType === 'source') {
        return (
          (Boolean(sourceId) && rule.scopeTarget === sourceId)
          || (Boolean(sourceUrl) && (rule.originSourceUrl === sourceUrl || rule.scopeTarget === sourceUrl))
        )
      }
      return false
    })
    .slice()
    .sort((a, b) => {
      const rankDiff = tierRank[a.scopeType] - tierRank[b.scopeType]
      if (rankDiff !== 0) return rankDiff
      if (a.sortOrder !== b.sortOrder) return a.sortOrder - b.sortOrder
      return a.createdAt.localeCompare(b.createdAt)
    })
}

export function resolveNovelThemeColors(
  themePref: EpubTheme,
  siteTheme: 'paper' | 'ink',
): { activeTheme: 'ink' | 'paper' | 'sepia'; backgroundColor: string; textColor: string } {
  const activeTheme: 'ink' | 'paper' | 'sepia' =
    themePref === 'auto' ? (siteTheme === 'paper' ? 'paper' : 'ink') : themePref
  if (activeTheme === 'paper') {
    return { activeTheme, backgroundColor: '#f2ecdd', textColor: '#1c1c1c' }
  }
  if (activeTheme === 'sepia') {
    return { activeTheme, backgroundColor: '#e8dbbc', textColor: '#3b2f1e' }
  }
  return { activeTheme, backgroundColor: '#1b1713', textColor: '#e6ddc8' }
}

export function resolveNovelFontStack(family: string): string {
  if (family === 'serif' || family === 'publisher') {
    return '"Songti SC", "Noto Serif SC", "Source Han Serif SC", Georgia, serif'
  }
  if (family === 'sans') {
    return '-apple-system, "PingFang SC", "Hiragino Sans GB", sans-serif'
  }
  return family
}
