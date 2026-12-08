/** 书名清洗 + 译名。

同人志/日漫标题常见格式：`[社团] [作者] 标题 (原作) [汉化组]`，或 `(C100) [作者] 标题`。
本模块把括号内容剥掉、只留「正标题」；正标题是外文且命中词典时，返回 `{original, translation}`，
UI 把译名用单独美术风格渲染（前段外文、后段中文）。
词典可增补（常用词优先，专名不硬翻）。
*/

// 中文/日文/韩文判定
const CJK_RE = /[\u4e00-\u9fff\u3040-\u30ff\uac00-\ud7af]/
// 最内层括号对（内容不含任何括号字符）
const BRACKET_PAIR_RE = /[\[\(【（][^\[\]\(\)【】（）]*[\]\)】）]/g

// 常用外文标题词 → 中文（语义翻译，按需增补）
const TITLE_TRANSLATIONS: Record<string, string> = {
  money: '钱',
  love: '爱',
  dream: '梦',
  summer: '夏',
  winter: '冬',
  spring: '春',
  autumn: '秋',
  fall: '秋',
  secret: '秘密',
  memory: '回忆',
  memories: '回忆',
  promise: '约定',
  wish: '愿望',
  star: '星',
  moon: '月',
  sky: '天空',
  rain: '雨',
  snow: '雪',
  flower: '花',
  cat: '猫',
  dog: '狗',
  angel: '天使',
  devil: '恶魔',
  master: '主人',
  teacher: '老师',
  sister: '姐姐',
  brother: '哥哥',
  heart: '心',
  kiss: '吻',
  night: '夜',
  day: '日',
  time: '时间',
  world: '世界',
  light: '光',
  dark: '暗',
  fire: '火',
  water: '水',
  wind: '风',
  first: '初',
  last: '终',
  end: '终',
  beginning: '始',
  forever: '永远',
  home: '家',
  school: '学校',
  sea: '海',
  mountain: '山',
  senpai: '前辈',
  kouhai: '后辈',
  sensei: '老师',
  oneechan: '姐姐',
  imouto: '妹妹',
}

/** 迭代剥离所有括号内容（含嵌套），只留正标题。 */
export function cleanTitle(title: string): string {
  if (!title) return title
  let text = title
  let prev: string
  do {
    prev = text
    text = text.replace(BRACKET_PAIR_RE, ' ')
  } while (text !== prev)
  return text.replace(/\s+/g, ' ').trim()
}

export interface TitleParts {
  /** 干净的正标题 */
  original: string
  /** 译名（外文且命中词典时才有） */
  translation?: string
}

/** 拆出正标题 + 可选译名。 */
export function titleParts(title: string): TitleParts {
  const clean = cleanTitle(title)
  if (!clean) return { original: title }
  if (CJK_RE.test(clean)) return { original: clean }
  const zh = TITLE_TRANSLATIONS[clean.toLowerCase()]
  return zh ? { original: clean, translation: zh } : { original: clean }
}

/**
 * 同人志标题解析（社区标准：`(Event) [Artist] TITLE (Series) [Language]`）。
 * 参考 LANraragi 的 Filename Parsing 插件。
 */
export interface TitleInfo {
  event?: string
  group?: string
  artist?: string
  title: string
  series?: string
  language?: string
}

// (Event)? [Artist]? TITLE (Series)? [Language]?
const TITLE_PARSE_RE =
  /(?:\(([^([]+)\))?\s*(?:\[([^\]]+)\])?\s*([^([]+)\s*(?:\(([^()]+)\))?\s*(?:\[([^\]]+)\])?/

export function parseTitleInfo(text: string): TitleInfo | null {
  if (!text) return null
  const m = text.trim().match(TITLE_PARSE_RE)
  if (!m) return null
  const title = (m[3] || '').trim()
  if (!title) return null

  let artist: string | undefined
  let group: string | undefined
  const artistBracket = m[2]
  if (artistBracket) {
    const am = artistBracket.match(/^(?<group>.*?)\s*\((?<artist>.*)\)$/)
    if (am?.groups) {
      group = am.groups.group?.trim() || undefined
      artist = am.groups.artist?.trim() || undefined
    } else {
      artist = artistBracket.trim()
    }
  }

  return {
    event: m[1]?.trim() || undefined,
    group,
    artist,
    title,
    series: m[4]?.trim() || undefined,
    language: m[5]?.trim() || undefined,
  }
}
