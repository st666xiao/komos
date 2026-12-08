const FIXED_GENRE_PREFIXES = new Set<string>([
  '玄幻',
  '奇幻',
  '武侠',
  '仙侠',
  '都市',
  '言情',
  '历史',
  '军事',
  '科幻',
  '网游',
  '游戏',
  '竞技',
  '灵异',
  '悬疑',
  '修真',
  '修仙',
  '穿越',
  '重生',
  '架空',
  '推理',
  '恐怖',
  '惊悚',
  '校园',
  '青春',
  '职场',
  '官场',
  '末世',
  '体育',
  '现实',
  '女频',
  '男频',
  '古言',
  '现言',
  '幻言',
  '玄幻奇幻',
  '武侠仙侠',
  '都市言情',
  '历史军事',
  '科幻灵异',
  '科幻末世',
  '游戏竞技',
  '网游竞技',
  '悬疑灵异',
  '玄幻魔法',
  '武侠修真',
  '东方玄幻',
  '西方奇幻',
  '古典仙侠',
  '传统武侠',
  '都市异能',
  '现代言情',
  '古代言情',
  '幻想言情',
  '轻小说',
])

const TRAILING_BRACKET_BLOCK_SUBSTRINGS = [
  '同人',
  '番外',
  '续',
  '續',
  '外传',
  '外傳',
  '前传',
  '前傳',
  '后传',
  '後傳',
  '修改',
  '加料',
  '漫画',
  '漫畫',
  '动漫',
  '動漫',
  '有声',
  '有聲',
  '广播剧',
  '廣播劇',
  '短篇',
  '仙界篇',
]

const PART_ORDER_TOKENS = new Set<string>([
  '上', '中', '下', '上下', '上中', '中下', '上中下', '全上', '全中', '全下',
  '上册', '中册', '下册', '上冊', '中冊', '下冊',
  '上部', '中部', '下部', '上卷', '中卷', '下卷',
  '上篇', '中篇', '下篇', '上集', '中集', '下集',
  '上本', '中本', '下本',
  '卷上', '卷中', '卷下', '篇上', '篇中', '篇下',
  '册上', '册中', '册下', '冊上', '冊中', '冊下',
  '部上', '部中', '部下',
])

const NAMED_HTML_ENTITIES: Record<string, string> = {
  amp: '&',
  lt: '<',
  gt: '>',
  quot: '"',
  apos: "'",
  nbsp: ' ',
  ensp: ' ',
  emsp: ' ',
  thinsp: ' ',
  mdash: '—',
  ndash: '–',
  hellip: '…',
  middot: '·',
  lsquo: '‘',
  rsquo: '’',
  ldquo: '“',
  rdquo: '”',
  laquo: '«',
  raquo: '»',
  bull: '•',
  times: '×',
  divide: '÷',
  copy: '©',
  reg: '®',
  deg: '°',
  yen: '¥',
}

export interface NormalizedNovelTitle {
  normalized: string
  baseNormalized: string
  strippedTrailingBracket: boolean
}

export type NovelTitleMatchKind = 'exact' | 'loose'

function matchHtmlTagEnd(input: string, start: number): number | null {
  const len = input.length
  if (start + 1 >= len) return null
  if (input.startsWith('<!--', start)) {
    const closeIdx = input.indexOf('-->', start + 4)
    return closeIdx >= 0 ? closeIdx + 3 : null
  }
  let j = start + 1
  const isClosing = input[j] === '/'
  if (isClosing) j += 1
  if (j >= len || !/[A-Za-z]/.test(input[j])) return null
  j += 1
  while (j < len && /[A-Za-z0-9:-]/.test(input[j])) j += 1
  if (j >= len) return null
  if (isClosing) {
    while (j < len && /\s/.test(input[j])) j += 1
    return j < len && input[j] === '>' ? j + 1 : null
  }
  if (input[j] === '>') return j + 1
  if (input[j] === '/') {
    j += 1
    while (j < len && /\s/.test(input[j])) j += 1
    return j < len && input[j] === '>' ? j + 1 : null
  }
  if (!/\s/.test(input[j])) return null

  let quote: string | null = null
  while (j < len) {
    const ch = input[j]
    if (quote !== null) {
      if (ch === quote) quote = null
    } else if (ch === '"' || ch === "'") {
      quote = ch
    } else if (ch === '<') {
      return null
    } else if (ch === '>') {
      return j + 1
    }
    j += 1
  }
  return null
}

function stripRealHtmlTags(input: string): string {
  let out = ''
  let i = 0
  while (i < input.length) {
    if (input[i] === '<') {
      const end = matchHtmlTagEnd(input, i)
      if (end !== null) {
        i = end
        continue
      }
    }
    out += input[i]
    i += 1
  }
  return out
}

function decodeEntityToken(token: string): string | null {
  if (token.startsWith('#x') || token.startsWith('#X')) {
    const hex = token.slice(2)
    if (!/^[0-9a-fA-F]+$/.test(hex)) return null
    const code = Number.parseInt(hex, 16)
    if (!Number.isFinite(code) || code < 0 || code > 0x10ffff) return null
    return String.fromCodePoint(code)
  }
  if (token.startsWith('#')) {
    const dec = token.slice(1)
    if (!/^[0-9]+$/.test(dec)) return null
    const code = Number.parseInt(dec, 10)
    if (!Number.isFinite(code) || code < 0 || code > 0x10ffff) return null
    return String.fromCodePoint(code)
  }
  return NAMED_HTML_ENTITIES[token.toLowerCase()] ?? null
}

function decodeHtmlEntities(input: string): string {
  let out = ''
  let cursor = 0
  while (cursor < input.length) {
    const amp = input.indexOf('&', cursor)
    if (amp < 0) {
      out += input.slice(cursor)
      break
    }
    out += input.slice(cursor, amp)
    const semi = input.indexOf(';', amp + 1)
    if (semi > amp + 1 && semi - amp - 1 <= 12) {
      const decoded = decodeEntityToken(input.slice(amp + 1, semi))
      if (decoded !== null) {
        out += decoded
        cursor = semi + 1
        continue
      }
    }
    out += '&'
    cursor = amp + 1
  }
  return out
}

export function cleanBookField(raw: string): string {
  return decodeHtmlEntities(stripRealHtmlTags(raw)).trim()
}

function isCjkOrKana(ch: string): boolean {
  const cp = ch.codePointAt(0)
  if (cp === undefined) return false
  return (
    (cp >= 0x3040 && cp <= 0x30ff)
    || (cp >= 0x3100 && cp <= 0x312f)
    || (cp >= 0x31f0 && cp <= 0x31ff)
    || (cp >= 0x3400 && cp <= 0x4dbf)
    || (cp >= 0x4e00 && cp <= 0x9fff)
    || (cp >= 0xf900 && cp <= 0xfaff)
    || (cp >= 0x20000 && cp <= 0x2ebef)
  )
}

function toHalfwidthLowercase(input: string): string {
  let out = ''
  for (const ch of input) {
    const cp = ch.codePointAt(0)!
    if (cp === 0x3000) {
      out += ' '
    } else if (cp >= 0xff01 && cp <= 0xff5e) {
      out += String.fromCodePoint(cp - 0xfee0).toLowerCase()
    } else {
      out += ch.toLowerCase()
    }
  }
  return out
}

function collapseCjkAndLatinSpaces(input: string): string {
  const chars = Array.from(input)
  let out = ''
  let i = 0
  while (i < chars.length && /\s/.test(chars[i])) i += 1
  while (i < chars.length) {
    if (/\s/.test(chars[i])) {
      const left = out.length > 0 ? Array.from(out).pop()! : ''
      while (i < chars.length && /\s/.test(chars[i])) i += 1
      if (i >= chars.length) break
      const right = chars[i]
      if (!((left && isCjkOrKana(left)) || isCjkOrKana(right))) {
        out += ' '
      }
    } else {
      out += chars[i]
      i += 1
    }
  }
  return out
}

function stripOuterBookQuotes(s: string): string | null {
  for (const [open, close] of [['《', '》'], ['「', '」']] as const) {
    if (s.startsWith(open) && s.endsWith(close)) {
      const chars = Array.from(s)
      let depth = 0
      let closesBeforeEnd = false
      for (let i = 0; i < chars.length; i += 1) {
        if (chars[i] === open) depth += 1
        else if (chars[i] === close) {
          depth = Math.max(0, depth - 1)
          if (depth === 0 && i + 1 < chars.length) {
            closesBeforeEnd = true
            break
          }
        }
      }
      if (!closesBeforeEnd && depth === 0) {
        const inner = s.slice(open.length, s.length - close.length).trim()
        if (inner.length > 0) return inner
      }
    }
  }
  return null
}

function isFixedGenrePrefix(rawInner: string): boolean {
  const inner = rawInner.trim()
  if (!inner) return false
  if (FIXED_GENRE_PREFIXES.has(inner)) return true
  if (inner.endsWith('小说')) {
    return FIXED_GENRE_PREFIXES.has(inner.slice(0, -2).trim())
  }
  return false
}

function stripLeadingGenrePrefix(s: string): string | null {
  for (const [open, close] of [['[', ']'], ['【', '】'], ['(', ')']] as const) {
    if (s.startsWith(open)) {
      const closeIdx = s.indexOf(close, open.length)
      if (closeIdx > 0) {
        const inner = s.slice(open.length, closeIdx)
        if (isFixedGenrePrefix(inner)) {
          const rest = s.slice(closeIdx + close.length).trim()
          if (rest.length > 0) return rest
        }
      }
    }
  }
  return null
}

const DI_PART_RE = /第[0-9零〇一二三四五六七八九十百千万两兩壹贰叁肆伍陆柒捌玖拾佰仟]+[部卷季]/

function containsBlockedTrailingBracketWord(inner: string): boolean {
  if (TRAILING_BRACKET_BLOCK_SUBSTRINGS.some(kw => inner.includes(kw))) {
    return true
  }
  if (DI_PART_RE.test(inner)) {
    return true
  }
  return inner
    .split(/[\s/|·,、\-_:;+&.~()[\]【】《》「」]+/)
    .some(tok => PART_ORDER_TOKENS.has(tok))
}

function stripSingleTrailingBracket(s: string): string | null {
  let pair: readonly [string, string] | null = null
  if (s.endsWith(')')) pair = ['(', ')']
  else if (s.endsWith(']')) pair = ['[', ']']
  else if (s.endsWith('】')) pair = ['【', '】']
  if (!pair) return null

  const [open, close] = pair
  const closeIdx = s.length - close.length
  let depth = 0
  let openIdx = -1
  for (let i = s.length - 1; i >= 0; i -= 1) {
    const ch = s[i]
    if (ch === close) depth += 1
    else if (ch === open) {
      depth = Math.max(0, depth - 1)
      if (depth === 0) {
        openIdx = i
        break
      }
    }
  }
  if (openIdx < 0) return null
  const prefix = s.slice(0, openIdx).trimEnd()
  if (!prefix) return null
  const inner = s.slice(openIdx + open.length, closeIdx).trim()
  if (containsBlockedTrailingBracketWord(inner)) return null
  return prefix
}

export function normalizeTitle(raw: string): NormalizedNovelTitle {
  const cleaned = cleanBookField(raw)
  const halfwidth = toHalfwidthLowercase(cleaned)
  let current = collapseCjkAndLatinSpaces(halfwidth)

  for (let i = 0; i < 8; i += 1) {
    const unquoted = stripOuterBookQuotes(current)
    if (unquoted !== null) {
      current = unquoted
      continue
    }
    const unprefixed = stripLeadingGenrePrefix(current)
    if (unprefixed !== null) {
      current = unprefixed
      continue
    }
    break
  }

  const baseNormalized = current
  let strippedTrailingBracket = false
  const stripped = stripSingleTrailingBracket(baseNormalized)
  if (stripped !== null) {
    current = stripped
    strippedTrailingBracket = true
  }

  return {
    normalized: current,
    baseNormalized,
    strippedTrailingBracket,
  }
}

export function matchTitle(target: string, candidate: string): NovelTitleMatchKind | null {
  const cleanTarget = cleanBookField(target)
  const cleanCand = cleanBookField(candidate)
  if (!cleanTarget || !cleanCand) return null
  if (cleanTarget.toLowerCase() === cleanCand.toLowerCase()) {
    return 'exact'
  }
  const normTarget = normalizeTitle(cleanTarget)
  const normCand = normalizeTitle(cleanCand)
  if (!normTarget.normalized || !normCand.normalized) return null
  if (normTarget.baseNormalized === normCand.baseNormalized || normTarget.normalized === normCand.normalized) {
    return 'loose'
  }
  return null
}

export function isExactSearchTitleMatch(query: string, candidateTitle: string): boolean {
  return matchTitle(query, candidateTitle) !== null
}
