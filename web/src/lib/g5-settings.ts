export type SeriesGroupMode = 'none' | 'pinyin' | 'kana'

export interface RestartSettingSource {
  configurationSource: number | string | null
  databaseSource: number | string | null
  effectiveValue: number | string | null
}

/** 系列删除确认：至少输入 4 个字前缀（标题本身不足 4 字时需全长），忽略大小写和首尾空白。 */
export function matchesDeleteConfirm(input: string, candidates: readonly (string | undefined)[]): boolean {
  const normalized = input.trim().toLocaleLowerCase()
  if (!normalized) return false
  for (const raw of candidates) {
    const target = raw?.trim().toLocaleLowerCase()
    if (!target) continue
    const minLength = Math.min(4, target.length)
    if (normalized.length >= minLength && target.startsWith(normalized)) return true
  }
  return false
}

/** 上下文路径校验：空或 `/` 视为根路径（清空数据库覆盖），非空必须以 `/` 开头且末尾为字母或数字。 */
export function validateContextPath(raw: string): string {
  const value = raw.trim()
  if (value === '' || value === '/') return ''
  if (!value.startsWith('/')) return '上下文路径必须以 / 开头'
  if (value.endsWith('/')) return '上下文路径不能以 / 结尾'
  if (!/^\/[A-Za-z0-9/_-]*[A-Za-z0-9]$/.test(value)) {
    return '上下文路径仅支持字母、数字、/、_、-，且末尾不能是斜杠'
  }
  return ''
}

export function normalizeContextPath(raw: string): string | null {
  const value = raw.trim()
  return value === '' || value === '/' ? null : value
}

export function pendingRestartSettings(settings: {
  serverPort: RestartSettingSource
  serverContextPath: RestartSettingSource
} | undefined): string[] {
  if (!settings) return []
  const pending: string[] = []
  const port = settings.serverPort
  if (port.configurationSource === null && port.databaseSource !== null && port.databaseSource !== port.effectiveValue) {
    pending.push('端口')
  }
  const ctx = settings.serverContextPath
  if (ctx.configurationSource === null) {
    const db = ctx.databaseSource ?? ''
    const eff = ctx.effectiveValue ?? ''
    if (db !== eff) pending.push('上下文路径')
  }
  return pending
}

const PINYIN_BOUNDS: readonly [string, string][] = [
  ['啊', 'A'], ['芭', 'B'], ['擦', 'C'], ['搭', 'D'], ['蛾', 'E'], ['发', 'F'],
  ['噶', 'G'], ['哈', 'H'], ['讥', 'J'], ['喀', 'K'], ['垃', 'L'], ['妈', 'M'],
  ['拿', 'N'], ['哦', 'O'], ['啪', 'P'], ['期', 'Q'], ['然', 'R'], ['撒', 'S'],
  ['塌', 'T'], ['挖', 'W'], ['昔', 'X'], ['压', 'Y'], ['匝', 'Z'],
]

const pinyinCollator = new Intl.Collator('zh-Hans-CN-u-co-pinyin', { sensitivity: 'base' })

function pinyinGroupKey(title: string): string {
  const first = title.trim()[0]
  if (!first) return '#'
  if (/^[A-Za-z]$/.test(first)) return first.toUpperCase()
  if (/[\u4e00-\u9fff\u3400-\u4dbf]/.test(first)) {
    if (pinyinCollator.compare(first, PINYIN_BOUNDS[0][0]) < 0) return '#'
    for (let i = PINYIN_BOUNDS.length - 1; i >= 0; i--) {
      if (pinyinCollator.compare(first, PINYIN_BOUNDS[i][0]) >= 0) return PINYIN_BOUNDS[i][1]
    }
  }
  return '#'
}

function kanaGroupKey(title: string): string {
  const first = title.trim()[0]
  if (!first) return '#'
  const code = first.charCodeAt(0)
  // 平假名 (0x3041..0x3096) 与片假名 (0x30A1..0x30F6) 映射到同一偏移
  const hira = code >= 0x30a1 && code <= 0x30f6 ? code - 0x60 : code
  if (hira >= 0x3041 && hira <= 0x304a) return 'あ行'
  if (hira >= 0x304b && hira <= 0x3054) return 'か行'
  if (hira >= 0x3055 && hira <= 0x305e) return 'さ行'
  if (hira >= 0x305f && hira <= 0x3069) return 'た行'
  if (hira >= 0x306a && hira <= 0x306e) return 'な行'
  if (hira >= 0x306f && hira <= 0x307d) return 'は行'
  if (hira >= 0x307e && hira <= 0x3082) return 'ま行'
  if (hira >= 0x3083 && hira <= 0x3088) return 'や行'
  if (hira >= 0x3089 && hira <= 0x308d) return 'ら行'
  if (hira >= 0x308e && hira <= 0x3093) return 'わ行'
  if (/^[A-Za-z]$/.test(first)) return first.toUpperCase()
  return '#'
}

export function groupSeriesByInitial<T>(
  items: readonly T[],
  mode: SeriesGroupMode,
  titleOf: (item: T) => string,
): { label: string; items: T[] }[] {
  if (!items.length) return []
  if (mode === 'none') return [{ label: '', items: [...items] }]
  const keyFn = mode === 'kana' ? kanaGroupKey : pinyinGroupKey
  const buckets = new Map<string, T[]>()
  for (const item of items) {
    const key = keyFn(titleOf(item))
    let group = buckets.get(key)
    if (!group) {
      group = []
      buckets.set(key, group)
    }
    group.push(item)
  }
  return [...buckets.entries()].map(([label, group]) => ({ label, items: group }))
}

export function formatDurationZh(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds))
  const days = Math.floor(s / 86400)
  const hours = Math.floor((s % 86400) / 3600)
  const minutes = Math.floor((s % 3600) / 60)
  if (days) return `${days} 天 ${hours} 小时`
  if (hours) return `${hours} 小时 ${minutes} 分钟`
  if (minutes) return `${minutes} 分钟`
  return `${s} 秒`
}
