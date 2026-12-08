import { shallowRef, readonly } from 'vue'
import genkouRaw from '../themes/genkou.json' with { type: 'json' }
import plainRaw from '../themes/plain.json' with { type: 'json' }
import slateRaw from '../themes/slate.json' with { type: 'json' }

export type ColorMode = 'ink' | 'paper'
export const BUTTON_PRESETS = ['ink', 'thin', 'round'] as const
export type ButtonPreset = (typeof BUTTON_PRESETS)[number]
export const DENSITY_PRESETS = ['tight', 'std', 'loose'] as const
export type DensityPreset = (typeof DENSITY_PRESETS)[number]
export type BackgroundKind = 'grid' | 'plain' | 'theme' | 'own'
export type BackgroundFit = 'cover' | 'tile'
export const SHADOW_STYLES = ['hard', 'hard-sm', 'none'] as const
export type ShadowStyle = (typeof SHADOW_STYLES)[number]
export const HEADING_FONTS = ['serif', 'sans'] as const
export type HeadingFont = (typeof HEADING_FONTS)[number]

export const THEME_COLOR_KEYS = [
  'paper',
  'raised',
  'raised-2',
  'ink',
  'text',
  'dim',
  'faint',
  'hanko',
  'on-hanko',
  'gold',
  'ok',
  'warn',
  'error-text',
] as const

export type ThemeColorKey = (typeof THEME_COLOR_KEYS)[number]
export type BuiltinThemeId = 'genkou' | 'plain' | 'slate'
export const BUILTIN_THEME_IDS: readonly BuiltinThemeId[] = ['genkou', 'plain', 'slate']

export interface ThemeScheme {
  colors: Record<ThemeColorKey, string>
  lineAlpha: number
  grid: boolean
  shadow: ShadowStyle
  background?: string
  backgroundUrl?: string
  backgroundHash?: string
}

export interface ThemePack {
  spec: 1
  id: string
  name: string
  version: string
  author?: string
  description?: string
  light: ThemeScheme
  dark: ThemeScheme
  headingFont: HeadingFont
  posterRadius: number
  button?: ButtonPreset
  density?: DensityPreset
}

export interface BackgroundPreference {
  kind: BackgroundKind
  sheet: number
  fit: BackgroundFit
}

export interface AppearanceConfig {
  style: string
  button: ButtonPreset
  density: DensityPreset
  background: BackgroundPreference
}

export interface AppearancePatch {
  style?: string
  button?: ButtonPreset
  density?: DensityPreset
  background?: Partial<BackgroundPreference>
}

export interface RgbColor {
  r: number
  g: number
  b: number
}

export interface ContrastCheckResult {
  ok: boolean
  errors: string[]
  minSheetText: number
  minSheetDim: number
}

export type ThemeValidationResult =
  | { ok: true; theme: ThemePack; ignoredFields: string[] }
  | { ok: false; errors: string[] }

export type PatchValidationResult =
  | { ok: true; value: AppearancePatch }
  | { ok: false; errors: string[] }

export const FACTORY_APPEARANCE: AppearanceConfig = {
  style: 'genkou',
  button: 'ink',
  density: 'std',
  background: {
    kind: 'grid',
    sheet: 94,
    fit: 'cover',
  },
}

export const STORAGE_KEY_SITE = 'komga-appearance-site'
export const STORAGE_KEY_USER = 'komga-appearance-user'
export const STORAGE_KEY_PAINT = 'komga-appearance-paint'
export const STORAGE_KEY_DISMISSED = 'komga-appearance-dismissed'

const THEME_ID_RE = /^[a-z0-9][a-z0-9-]{1,38}$/
const HEX_COLOR_RE = /^#[0-9a-fA-F]{6}$/
const ASSET_PATH_RE = /^assets\/[a-z0-9-]{1,40}\.(png|jpg|jpeg|webp)$/
const VERSION_RE = /^(0|[1-9]\d{0,3})\.(0|[1-9]\d{0,3})\.(0|[1-9]\d{0,3})$/
const CONTROL_CHAR_RE = /[\u0000-\u001F\u007F]/
const HASH32_RE = /^[0-9a-f]{32}$/
const PAINT_HEX_RE = /^#[0-9a-f]{6}$/
const PAINT_RGBA_RE = /^(?:transparent|rgba\(\d{1,3}, \d{1,3}, \d{1,3}, (?:0|1|0?\.\d{1,3})\))$/
const PAINT_SHADOW_RE = /^(?:none|[2-5]px [2-5]px 0 rgba\(\d{1,3}, \d{1,3}, \d{1,3}, 0?\.\d{1,2}\))$/

const BUTTON_VALUES = new Set<ButtonPreset>(BUTTON_PRESETS)
const DENSITY_VALUES = new Set<DensityPreset>(DENSITY_PRESETS)
const BG_KIND_VALUES = new Set<BackgroundKind>(['grid', 'plain', 'theme', 'own'])
const BG_FIT_VALUES = new Set<BackgroundFit>(['cover', 'tile'])
const SHADOW_VALUES = new Set<ShadowStyle>(SHADOW_STYLES)
const HEADING_FONT_VALUES = new Set<HeadingFont>(HEADING_FONTS)

const THEME_TOP_KEYS = new Set([
  'spec',
  'id',
  'name',
  'version',
  'author',
  'description',
  'light',
  'dark',
  'headingFont',
  'posterRadius',
  'button',
  'density',
  'layout',
  'blocks',
])
const RESERVED_IGNORED_KEYS = new Set(['layout', 'blocks'])
const SERVER_THEME_TOP_KEYS = new Set(['available', 'sizeBytes', 'usedByCount'])
const SCHEME_KEYS = new Set(['colors', 'lineAlpha', 'grid', 'shadow', 'background'])
const SERVER_SCHEME_KEYS = new Set(['backgroundUrl', 'backgroundHash'])
const COLOR_KEY_SET = new Set<string>(THEME_COLOR_KEYS)
const PATCH_KEYS = new Set(['style', 'button', 'density', 'background'])
const PATCH_BG_KEYS = new Set(['kind', 'sheet', 'fit'])

const MANAGED_THEME_CSS_VARS = [
  ...THEME_COLOR_KEYS.map(key => `--${key}`),
  '--line',
  '--grid',
  '--src-bg',
  '--shadow',
  '--shadow-sm',
  '--focus',
  '--serif',
  '--poster-radius',
] as const

const MANAGED_BG_CSS_VARS = ['--bg-image', '--bg-size', '--sheet'] as const
const ALL_MANAGED_CSS_VARS = [...MANAGED_THEME_CSS_VARS, ...MANAGED_BG_CSS_VARS] as const

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function charCount(value: string): number {
  return Array.from(value).length
}

export function parseHexRgb(hex: string): RgbColor | null {
  if (typeof hex !== 'string' || !HEX_COLOR_RE.test(hex)) return null
  return {
    r: Number.parseInt(hex.slice(1, 3), 16),
    g: Number.parseInt(hex.slice(3, 5), 16),
    b: Number.parseInt(hex.slice(5, 7), 16),
  }
}

export function formatHexRgb(rgb: RgbColor): string {
  const byte = (n: number) => Math.max(0, Math.min(255, Math.round(n))).toString(16).padStart(2, '0')
  return `#${byte(rgb.r)}${byte(rgb.g)}${byte(rgb.b)}`
}

export function relativeLuminance(rgb: RgbColor): number {
  const channel = (c: number) => {
    const s = c / 255
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4
  }
  return 0.2126 * channel(rgb.r) + 0.7152 * channel(rgb.g) + 0.0722 * channel(rgb.b)
}

export function contrastRatio(fg: RgbColor, bg: RgbColor): number {
  const l1 = relativeLuminance(fg)
  const l2 = relativeLuminance(bg)
  const light = Math.max(l1, l2)
  const dark = Math.min(l1, l2)
  return (light + 0.05) / (dark + 0.05)
}

export function blendRgb(backdrop: RgbColor, overlay: RgbColor, alpha: number): RgbColor {
  const inv = 1 - alpha
  return {
    r: overlay.r * alpha + backdrop.r * inv,
    g: overlay.g * alpha + backdrop.g * inv,
    b: overlay.b * alpha + backdrop.b * inv,
  }
}

export const CONTRAST_RULES: ReadonlyArray<{
  fgs: readonly ThemeColorKey[]
  bgs: readonly ThemeColorKey[]
  min: number
}> = [
  { fgs: ['text'], bgs: ['paper', 'raised', 'raised-2'], min: 7.0 },
  { fgs: ['dim'], bgs: ['paper', 'raised', 'raised-2'], min: 4.5 },
  { fgs: ['ink', 'error-text'], bgs: ['paper', 'raised'], min: 4.5 },
  { fgs: ['hanko'], bgs: ['paper', 'raised'], min: 3.5 },
  { fgs: ['on-hanko'], bgs: ['hanko'], min: 3.5 },
  { fgs: ['faint', 'gold', 'ok', 'warn'], bgs: ['paper', 'raised'], min: 3.0 },
]

const PURE_BLACK: RgbColor = { r: 0, g: 0, b: 0 }
const PURE_WHITE: RgbColor = { r: 255, g: 255, b: 255 }

export function checkThemeContrast(theme: ThemePack): ContrastCheckResult {
  const errors: string[] = []
  let minSheetText = Infinity
  let minSheetDim = Infinity

  for (const [modeKey, label] of [
    ['light', '昼'],
    ['dark', '夜'],
  ] as const) {
    const colors = theme[modeKey].colors
    const parsed = {} as Record<ThemeColorKey, RgbColor>
    for (const key of THEME_COLOR_KEYS) {
      const rgb = parseHexRgb(colors[key])
      if (!rgb) {
        errors.push(`${modeKey}.colors.${key} 不是合法的 #rrggbb`)
        return { ok: false, errors, minSheetText: 0, minSheetDim: 0 }
      }
      parsed[key] = rgb
    }

    for (const rule of CONTRAST_RULES) {
      for (const fg of rule.fgs) {
        let lowest = Infinity
        let lowestBg: ThemeColorKey = rule.bgs[0]
        for (const bg of rule.bgs) {
          const ratio = contrastRatio(parsed[fg], parsed[bg])
          if (ratio < lowest) {
            lowest = ratio
            lowestBg = bg
          }
        }
        if (lowest < rule.min) {
          errors.push(`${label}：${fg} 对 ${lowestBg} 对比度为 ${lowest.toFixed(2)}，至少要 ${rule.min}`)
        }
      }
    }

    // 90% 不透明度背景图最坏情况（纯黑或纯白底）
    const overBlack = blendRgb(PURE_BLACK, parsed.paper, 0.9)
    const overWhite = blendRgb(PURE_WHITE, parsed.paper, 0.9)
    const textSheet = Math.min(
      contrastRatio(parsed.text, overBlack),
      contrastRatio(parsed.text, overWhite),
    )
    const dimSheet = Math.min(
      contrastRatio(parsed.dim, overBlack),
      contrastRatio(parsed.dim, overWhite),
    )
    minSheetText = Math.min(minSheetText, textSheet)
    minSheetDim = Math.min(minSheetDim, dimSheet)
    if (textSheet < 7.0) {
      errors.push(`${label}：90% 遮盖下 text 最坏对比度为 ${textSheet.toFixed(2)}，至少要 7`)
    }
    if (dimSheet < 4.5) {
      errors.push(`${label}：90% 遮盖下 dim 最坏对比度为 ${dimSheet.toFixed(2)}，至少要 4.5`)
    }
  }

  return {
    ok: errors.length === 0,
    errors: errors.slice(0, 20),
    minSheetText,
    minSheetDim,
  }
}

function validateScheme(
  raw: unknown,
  path: 'light' | 'dark',
  errors: string[],
  options: { allowServerFields?: boolean } = {},
): ThemeScheme | null {
  if (!isPlainObject(raw)) {
    errors.push(`${path} 必须是对象`)
    return null
  }
  for (const key of Object.keys(raw)) {
    if (!SCHEME_KEYS.has(key) && !(options.allowServerFields && SERVER_SCHEME_KEYS.has(key))) {
      errors.push(`${path}.${key}：未知字段`)
    }
  }

  let colorsValid = true
  const colors = {} as Record<ThemeColorKey, string>
  if (!isPlainObject(raw.colors)) {
    errors.push(`${path}.colors 必须是对象`)
    colorsValid = false
  } else {
    for (const key of Object.keys(raw.colors)) {
      if (!COLOR_KEY_SET.has(key)) {
        errors.push(`${path}.colors.${key}：未知颜色变量`)
      }
    }
    for (const key of THEME_COLOR_KEYS) {
      const v = raw.colors[key]
      const rgb = typeof v === 'string' ? parseHexRgb(v) : null
      if (!rgb) {
        errors.push(`${path}.colors.${key}：必须写成 #rrggbb`)
        colorsValid = false
      } else {
        colors[key] = formatHexRgb(rgb)
      }
    }
  }

  let lineAlpha = 0.12
  if (raw.lineAlpha !== undefined) {
    if (
      typeof raw.lineAlpha !== 'number' ||
      !Number.isFinite(raw.lineAlpha) ||
      raw.lineAlpha < 0.08 ||
      raw.lineAlpha > 0.3
    ) {
      errors.push(`${path}.lineAlpha：必须是 0.08 到 0.30 之间的数字`)
    } else {
      lineAlpha = Math.round(raw.lineAlpha * 1000) / 1000
    }
  }

  let grid = true
  if (raw.grid !== undefined) {
    if (typeof raw.grid !== 'boolean') {
      errors.push(`${path}.grid：必须是布尔值`)
    } else {
      grid = raw.grid
    }
  }

  let shadow: ShadowStyle = 'hard'
  if (raw.shadow !== undefined) {
    if (typeof raw.shadow !== 'string' || !SHADOW_VALUES.has(raw.shadow as ShadowStyle)) {
      errors.push(`${path}.shadow：必须是 hard、hard-sm 或 none`)
    } else {
      shadow = raw.shadow as ShadowStyle
    }
  }

  let background: string | undefined
  if (raw.background !== undefined) {
    if (typeof raw.background !== 'string' || !ASSET_PATH_RE.test(raw.background)) {
      errors.push(`${path}.background：必须是合法的 assets/ 图片路径`)
    } else {
      background = raw.background
    }
  }

  let backgroundUrl: string | undefined
  if (options.allowServerFields && typeof raw.backgroundUrl === 'string') {
    if (raw.backgroundUrl.startsWith('/api/rr/v1/themes/') && isSafeSameOriginUrl(raw.backgroundUrl)) {
      backgroundUrl = raw.backgroundUrl
    }
  }

  let backgroundHash: string | undefined
  if (options.allowServerFields && typeof raw.backgroundHash === 'string' && HASH32_RE.test(raw.backgroundHash)) {
    backgroundHash = raw.backgroundHash
  }

  if (!colorsValid) return null
  return {
    colors,
    lineAlpha,
    grid,
    shadow,
    ...(background !== undefined ? { background } : {}),
    ...(backgroundUrl !== undefined ? { backgroundUrl } : {}),
    ...(backgroundHash !== undefined ? { backgroundHash } : {}),
  }
}

export function validateThemePack(
  raw: unknown,
  options: { allowBuiltinId?: boolean; allowServerFields?: boolean } = {},
): ThemeValidationResult {
  const errors: string[] = []
  const ignoredFields: string[] = []

  if (!isPlainObject(raw)) {
    return { ok: false, errors: ['主题文件根节点必须是 JSON 对象'] }
  }

  for (const key of Object.keys(raw)) {
    if (!THEME_TOP_KEYS.has(key) && !(options.allowServerFields && SERVER_THEME_TOP_KEYS.has(key))) {
      errors.push(`${key}：未知字段`)
    } else if (RESERVED_IGNORED_KEYS.has(key)) {
      ignoredFields.push(key)
    }
  }

  if (raw.spec !== 1) {
    errors.push(`spec：只支持规范 1，当前为 ${String(raw.spec)}`)
  }

  const id = raw.id
  if (typeof id !== 'string' || !THEME_ID_RE.test(id)) {
    errors.push('id：必须是 2–39 位小写字母、数字或连字符，且以字母或数字开头')
  } else if (!options.allowBuiltinId && (BUILTIN_THEME_IDS as readonly string[]).includes(id)) {
    errors.push(`id：「${id}」属于内置风格，主题包不能重名`)
  }

  const name = raw.name
  if (
    typeof name !== 'string' ||
    name.trim().length === 0 ||
    charCount(name) > 40 ||
    CONTROL_CHAR_RE.test(name)
  ) {
    errors.push('name：必须是 1–40 字且不含控制字符')
  }

  const version = raw.version
  if (typeof version !== 'string' || !VERSION_RE.test(version)) {
    errors.push('version：必须为 主.次.修，每段 0–9999')
  }

  let author: string | undefined
  if (raw.author !== undefined) {
    if (
      typeof raw.author !== 'string' ||
      charCount(raw.author) > 60 ||
      CONTROL_CHAR_RE.test(raw.author)
    ) {
      errors.push('author：必须是 0–60 字且不含控制字符')
    } else {
      author = raw.author
    }
  }

  let description: string | undefined
  if (raw.description !== undefined) {
    if (
      typeof raw.description !== 'string' ||
      charCount(raw.description) > 200 ||
      CONTROL_CHAR_RE.test(raw.description)
    ) {
      errors.push('description：最多 200 字且不含控制字符')
    } else {
      description = raw.description
    }
  }

  let headingFont: HeadingFont = 'serif'
  if (raw.headingFont !== undefined) {
    if (
      typeof raw.headingFont !== 'string' ||
      !HEADING_FONT_VALUES.has(raw.headingFont as HeadingFont)
    ) {
      errors.push('headingFont：必须是 serif 或 sans')
    } else {
      headingFont = raw.headingFont as HeadingFont
    }
  }

  let posterRadius = 3
  if (raw.posterRadius !== undefined) {
    if (
      typeof raw.posterRadius !== 'number' ||
      !Number.isInteger(raw.posterRadius) ||
      raw.posterRadius < 0 ||
      raw.posterRadius > 8
    ) {
      errors.push('posterRadius：必须是 0 到 8 的整数')
    } else {
      posterRadius = raw.posterRadius
    }
  }

  let button: ButtonPreset | undefined
  if (raw.button !== undefined) {
    if (typeof raw.button !== 'string' || !BUTTON_VALUES.has(raw.button as ButtonPreset)) {
      errors.push('button：必须是 ink、thin 或 round')
    } else {
      button = raw.button as ButtonPreset
    }
  }

  let density: DensityPreset | undefined
  if (raw.density !== undefined) {
    if (typeof raw.density !== 'string' || !DENSITY_VALUES.has(raw.density as DensityPreset)) {
      errors.push('density：必须是 tight、std 或 loose')
    } else {
      density = raw.density as DensityPreset
    }
  }

  const light = validateScheme(raw.light, 'light', errors, {
    allowServerFields: options.allowServerFields,
  })
  const dark = validateScheme(raw.dark, 'dark', errors, {
    allowServerFields: options.allowServerFields,
  })

  if (errors.length > 0 || !light || !dark) {
    return { ok: false, errors: errors.slice(0, 20) }
  }

  const theme: ThemePack = {
    spec: 1,
    id: id as string,
    name: name as string,
    version: version as string,
    ...(author !== undefined ? { author } : {}),
    ...(description !== undefined ? { description } : {}),
    light,
    dark,
    headingFont,
    posterRadius,
    ...(button !== undefined ? { button } : {}),
    ...(density !== undefined ? { density } : {}),
  }

  const contrast = checkThemeContrast(theme)
  if (!contrast.ok) {
    return { ok: false, errors: contrast.errors }
  }

  return { ok: true, theme, ignoredFields }
}

function buildBuiltinThemes(): Record<BuiltinThemeId, ThemePack> {
  const entries: Array<[BuiltinThemeId, unknown]> = [
    ['genkou', genkouRaw],
    ['plain', plainRaw],
    ['slate', slateRaw],
  ]
  const out = {} as Record<BuiltinThemeId, ThemePack>
  for (const [id, raw] of entries) {
    const res = validateThemePack(raw, { allowBuiltinId: true })
    if (!res.ok) {
      throw new Error(`内置主题 ${id} 校验失败：${res.errors.join('; ')}`)
    }
    out[id] = res.theme
  }
  return out
}

export const BUILTIN_THEMES: Record<BuiltinThemeId, ThemePack> = buildBuiltinThemes()

export function validateAppearancePatch(raw: unknown): PatchValidationResult {
  if (!isPlainObject(raw)) {
    return { ok: false, errors: ['appearance 必须是 JSON 对象'] }
  }
  const errors: string[] = []
  for (const key of Object.keys(raw)) {
    if (!PATCH_KEYS.has(key)) {
      errors.push(`未知字段：${key}`)
    }
  }
  const out: AppearancePatch = {}

  if (raw.style !== undefined) {
    if (typeof raw.style !== 'string' || !THEME_ID_RE.test(raw.style)) {
      errors.push('style 格式不合法')
    } else {
      out.style = raw.style
    }
  }
  if (raw.button !== undefined) {
    if (typeof raw.button !== 'string' || !BUTTON_VALUES.has(raw.button as ButtonPreset)) {
      errors.push('button 必须是 ink、thin 或 round')
    } else {
      out.button = raw.button as ButtonPreset
    }
  }
  if (raw.density !== undefined) {
    if (typeof raw.density !== 'string' || !DENSITY_VALUES.has(raw.density as DensityPreset)) {
      errors.push('density 必须是 tight、std 或 loose')
    } else {
      out.density = raw.density as DensityPreset
    }
  }
  if (raw.background !== undefined) {
    if (!isPlainObject(raw.background)) {
      errors.push('background 必须是对象')
    } else {
      for (const key of Object.keys(raw.background)) {
        if (!PATCH_BG_KEYS.has(key)) {
          errors.push(`background 存在未知字段：${key}`)
        }
      }
      const bg: Partial<BackgroundPreference> = {}
      if (raw.background.kind !== undefined) {
        if (
          typeof raw.background.kind !== 'string' ||
          !BG_KIND_VALUES.has(raw.background.kind as BackgroundKind)
        ) {
          errors.push('background.kind 必须是 grid、plain、theme 或 own')
        } else {
          bg.kind = raw.background.kind as BackgroundKind
        }
      }
      if (raw.background.sheet !== undefined) {
        if (
          typeof raw.background.sheet !== 'number' ||
          !Number.isInteger(raw.background.sheet) ||
          raw.background.sheet < 90 ||
          raw.background.sheet > 100
        ) {
          errors.push('background.sheet 必须是 90–100 的整数')
        } else {
          bg.sheet = raw.background.sheet
        }
      }
      if (raw.background.fit !== undefined) {
        if (
          typeof raw.background.fit !== 'string' ||
          !BG_FIT_VALUES.has(raw.background.fit as BackgroundFit)
        ) {
          errors.push('background.fit 必须是 cover 或 tile')
        } else {
          bg.fit = raw.background.fit as BackgroundFit
        }
      }
      if (Object.keys(bg).length > 0) out.background = bg
    }
  }

  return errors.length > 0 ? { ok: false, errors } : { ok: true, value: out }
}

export function sanitizeAppearancePatch(raw: unknown): AppearancePatch {
  let obj: unknown = raw
  if (typeof obj === 'string') {
    try {
      obj = JSON.parse(obj)
    } catch {
      return {}
    }
  }
  if (!isPlainObject(obj)) return {}

  const out: AppearancePatch = {}
  if (typeof obj.style === 'string' && THEME_ID_RE.test(obj.style)) {
    out.style = obj.style
  }
  if (typeof obj.button === 'string' && BUTTON_VALUES.has(obj.button as ButtonPreset)) {
    out.button = obj.button as ButtonPreset
  }
  if (typeof obj.density === 'string' && DENSITY_VALUES.has(obj.density as DensityPreset)) {
    out.density = obj.density as DensityPreset
  }
  if (isPlainObject(obj.background)) {
    const bg: Partial<BackgroundPreference> = {}
    if (
      typeof obj.background.kind === 'string' &&
      BG_KIND_VALUES.has(obj.background.kind as BackgroundKind)
    ) {
      bg.kind = obj.background.kind as BackgroundKind
    }
    if (
      typeof obj.background.sheet === 'number' &&
      Number.isInteger(obj.background.sheet) &&
      obj.background.sheet >= 90 &&
      obj.background.sheet <= 100
    ) {
      bg.sheet = obj.background.sheet
    }
    if (
      typeof obj.background.fit === 'string' &&
      BG_FIT_VALUES.has(obj.background.fit as BackgroundFit)
    ) {
      bg.fit = obj.background.fit as BackgroundFit
    }
    if (Object.keys(bg).length > 0) {
      out.background = bg
    }
  }
  return out
}

export function parseGlobalAppearance(raw: string | undefined | null): AppearancePatch {
  if (!raw || typeof raw !== 'string') return {}
  return sanitizeAppearancePatch(raw)
}

export function mergeAppearance(
  site: AppearancePatch,
  user: AppearancePatch,
  availableThemes: ReadonlyMap<string, ThemePack> | Record<string, ThemePack> = BUILTIN_THEMES,
): { effective: AppearanceConfig; missingStyle?: string } {
  const hasTheme = (id: string): boolean =>
    availableThemes instanceof Map ? availableThemes.has(id) : Object.hasOwn(availableThemes, id)

  const button: ButtonPreset = user.button ?? site.button ?? FACTORY_APPEARANCE.button
  const density: DensityPreset = user.density ?? site.density ?? FACTORY_APPEARANCE.density
  const background: BackgroundPreference = {
    kind: user.background?.kind ?? site.background?.kind ?? FACTORY_APPEARANCE.background.kind,
    sheet: user.background?.sheet ?? site.background?.sheet ?? FACTORY_APPEARANCE.background.sheet,
    fit: user.background?.fit ?? site.background?.fit ?? FACTORY_APPEARANCE.background.fit,
  }

  let missingStyle: string | undefined
  let resolvedStyle: string = FACTORY_APPEARANCE.style

  if (user.style !== undefined) {
    if (hasTheme(user.style)) {
      resolvedStyle = user.style
    } else {
      missingStyle = user.style
      if (site.style !== undefined && hasTheme(site.style)) {
        resolvedStyle = site.style
      }
    }
  } else if (site.style !== undefined) {
    if (hasTheme(site.style)) {
      resolvedStyle = site.style
    } else {
      missingStyle = site.style
    }
  }

  return {
    effective: { style: resolvedStyle, button, density, background },
    missingStyle,
  }
}

export function computeThemeCssVars(theme: ThemePack, mode: ColorMode): Array<[string, string]> {
  const checked = validateThemePack(theme, { allowBuiltinId: true, allowServerFields: true })
  if (!checked.ok) {
    return []
  }
  const safeTheme = checked.theme
  if (safeTheme.id === 'genkou') {
    // 原稿主题直接使用 tokens.css 样式表，不写内联变量以保证与现值零偏差。
    return []
  }

  const isDark = mode === 'ink'
  const scheme = isDark ? safeTheme.dark : safeTheme.light
  const out: Array<[string, string]> = []

  for (const key of THEME_COLOR_KEYS) {
    const rgb = parseHexRgb(scheme.colors[key])
    if (!rgb) return []
    out.push([`--${key}`, formatHexRgb(rgb)])
  }

  const textRgb = parseHexRgb(scheme.colors.text)!
  const paperRgb = parseHexRgb(scheme.colors.paper)!
  const inkRgb = parseHexRgb(scheme.colors.ink)!
  const hankoRgb = parseHexRgb(scheme.colors.hanko)!

  const lineAlpha = Number(scheme.lineAlpha.toFixed(3))
  out.push(['--line', `rgba(${textRgb.r}, ${textRgb.g}, ${textRgb.b}, ${lineAlpha})`])
  out.push([
    '--grid',
    scheme.grid
      ? `rgba(${textRgb.r}, ${textRgb.g}, ${textRgb.b}, ${isDark ? 0.035 : 0.05})`
      : 'transparent',
  ])
  out.push(['--src-bg', `rgba(${paperRgb.r}, ${paperRgb.g}, ${paperRgb.b}, ${isDark ? 0.85 : 0.92})`])

  if (scheme.shadow === 'none') {
    out.push(['--shadow', 'none'], ['--shadow-sm', 'none'])
  } else if (scheme.shadow === 'hard') {
    if (isDark) {
      out.push(
        ['--shadow', '5px 5px 0 rgba(0, 0, 0, 0.55)'],
        ['--shadow-sm', '3px 3px 0 rgba(0, 0, 0, 0.5)'],
      )
    } else {
      out.push(
        ['--shadow', `5px 5px 0 rgba(${inkRgb.r}, ${inkRgb.g}, ${inkRgb.b}, 0.85)`],
        ['--shadow-sm', `3px 3px 0 rgba(${inkRgb.r}, ${inkRgb.g}, ${inkRgb.b}, 0.85)`],
      )
    }
  } else {
    if (isDark) {
      out.push(
        ['--shadow', '4px 4px 0 rgba(0, 0, 0, 0.45)'],
        ['--shadow-sm', '2px 2px 0 rgba(0, 0, 0, 0.4)'],
      )
    } else {
      out.push(
        ['--shadow', `4px 4px 0 rgba(${inkRgb.r}, ${inkRgb.g}, ${inkRgb.b}, 0.6)`],
        ['--shadow-sm', `2px 2px 0 rgba(${inkRgb.r}, ${inkRgb.g}, ${inkRgb.b}, 0.6)`],
      )
    }
  }

  out.push(['--focus', formatHexRgb(hankoRgb)])
  if (safeTheme.headingFont === 'sans') {
    out.push(['--serif', 'var(--sans)'])
  }
  out.push(['--poster-radius', `${safeTheme.posterRadius}px`])

  return out
}

function clearManagedVars(root: HTMLElement) {
  for (const prop of ALL_MANAGED_CSS_VARS) {
    root.style.removeProperty(prop)
  }
}

function updateThemeColorMeta(doc: Document, hexColor: string) {
  const meta = doc.querySelector('meta[name="theme-color"]') as HTMLMetaElement | null
  if (meta) {
    meta.content = hexColor
  }
}

export function isSafeSameOriginUrl(url: string): boolean {
  if (!url || typeof url !== 'string') return false
  if (url.startsWith('/api/') && !url.startsWith('//') && !/["'()\r\n\\]/.test(url)) {
    return true
  }
  return false
}

export interface ApplyAppearanceOptions {
  themes?: ReadonlyMap<string, ThemePack> | Record<string, ThemePack>
  suspended?: boolean
  publicOnly?: boolean
  backgroundImageUrl?: string
}

export function applyAppearanceToDocument(
  doc: Document | undefined,
  effective: AppearanceConfig,
  mode: ColorMode,
  options: ApplyAppearanceOptions = {},
) {
  if (!doc) return
  const root = doc.documentElement
  const themes = options.themes ?? BUILTIN_THEMES
  const getTheme = (id: string): ThemePack | undefined => {
    if (themes instanceof Map) return themes.get(id)
    const record = themes as Record<string, ThemePack>
    return Object.hasOwn(record, id) ? record[id] : undefined
  }

  const builtinGenkou = BUILTIN_THEMES.genkou
  const genkouPaper = builtinGenkou[mode === 'ink' ? 'dark' : 'light'].colors.paper

  clearManagedVars(root)

  if (options.suspended) {
    delete root.dataset.button
    delete root.dataset.density
    delete root.dataset.bg
    updateThemeColorMeta(doc, genkouPaper)
    return
  }

  const activeTheme = getTheme(effective.style) ?? builtinGenkou
  const vars = computeThemeCssVars(activeTheme, mode)
  for (const [name, value] of vars) {
    root.style.setProperty(name, value)
  }

  const activePaper = activeTheme[mode === 'ink' ? 'dark' : 'light'].colors.paper
  updateThemeColorMeta(doc, activePaper)

  if (options.publicOnly) {
    delete root.dataset.button
    delete root.dataset.density
    delete root.dataset.bg
    return
  }

  if (effective.button === 'ink') {
    delete root.dataset.button
  } else {
    root.dataset.button = effective.button
  }

  if (effective.density === 'std') {
    delete root.dataset.density
  } else {
    root.dataset.density = effective.density
  }

  if (effective.background.kind === 'plain') {
    root.dataset.bg = 'plain'
  } else if (
    (effective.background.kind === 'theme' || effective.background.kind === 'own') &&
    options.backgroundImageUrl &&
    isSafeSameOriginUrl(options.backgroundImageUrl)
  ) {
    root.dataset.bg = 'image'
    root.style.setProperty('--bg-image', `url("${options.backgroundImageUrl}")`)
    root.style.setProperty('--bg-size', effective.background.fit === 'tile' ? '240px' : 'cover')
    root.style.setProperty('--sheet', `${effective.background.sheet}%`)
  } else {
    delete root.dataset.bg
  }
}

export function isReaderPath(pathname: string): boolean {
  return /^\/(?:books\/[^/]+\/read(?:\/epub)?|novel\/books\/[^/]+\/read\/[^/]+)\/?$/.test(
    pathname,
  )
}

export function isPublicPath(pathname: string): boolean {
  return /^\/(?:login|setup)\/?$/.test(pathname)
}

// ===== 运行时状态与首屏缓存 =====

interface RuntimeState {
  colorMode: ColorMode
  suspended: boolean
  publicOnly: boolean
  site: AppearancePatch
  user: AppearancePatch
  cachedUserId?: string
  preview?: AppearancePatch
  previewScope?: 'me' | 'site'
  previewBackgroundImageUrl?: string
  userBackgroundUrl?: string
  siteBackgroundUrl?: string
  themesLoaded: boolean
  siteThemeLoaded: boolean
  siteThemeId?: string
  failedBgUrls: Set<string>
  verifiedBgUrls: Set<string>
  themes: Map<string, ThemePack>
  doc?: Document
  storage?: Storage
}

function makeInitialRuntime(): RuntimeState {
  return {
    colorMode: 'ink',
    suspended: false,
    publicOnly: false,
    site: {},
    user: {},
    themesLoaded: false,
    siteThemeLoaded: false,
    failedBgUrls: new Set<string>(),
    verifiedBgUrls: new Set<string>(),
    themes: new Map<string, ThemePack>(
      BUILTIN_THEME_IDS.map(id => [id, BUILTIN_THEMES[id]]),
    ),
  }
}

let runtime = makeInitialRuntime()

const appearanceSnapshotRef = shallowRef<{
  site: AppearancePatch
  user: AppearancePatch
  effective: AppearanceConfig
  missingStyle?: string
  userBackgroundUrl?: string
  siteBackgroundUrl?: string
  activeBackgroundUrl?: string
  activeBackgroundFailed: boolean
}>({
  site: {},
  user: {},
  effective: FACTORY_APPEARANCE,
  activeBackgroundFailed: false,
})

const dismissedMissingStylesRef = shallowRef<Set<string>>(new Set())

function loadDismissedMissingStyles(): Set<string> {
  if (typeof sessionStorage === 'undefined') return new Set()
  try {
    const raw = sessionStorage.getItem(STORAGE_KEY_DISMISSED)
    if (!raw) return new Set()
    const parsed: unknown = JSON.parse(raw)
    if (!Array.isArray(parsed)) return new Set()
    return new Set(parsed.filter((v): v is string => typeof v === 'string' && THEME_ID_RE.test(v)))
  } catch {
    return new Set()
  }
}

function saveDismissedMissingStyles(next: Set<string>) {
  if (typeof sessionStorage === 'undefined') return
  try {
    if (next.size > 0) {
      sessionStorage.setItem(STORAGE_KEY_DISMISSED, JSON.stringify([...next]))
    } else {
      sessionStorage.removeItem(STORAGE_KEY_DISMISSED)
    }
  } catch {
    // Storage is optional.
  }
}

export const dismissedMissingStyles = readonly(dismissedMissingStylesRef)

export function dismissMissingStyle(styleId: string) {
  if (!styleId) return
  const next = new Set(dismissedMissingStylesRef.value)
  next.add(styleId)
  dismissedMissingStylesRef.value = next
  saveDismissedMissingStyles(next)
}

function isBuiltinTheme(id: string): boolean {
  return (BUILTIN_THEME_IDS as readonly string[]).includes(id)
}

function isStylePending(style: string | undefined, publicOnly: boolean): boolean {
  if (!style || isBuiltinTheme(style) || runtime.themes.has(style)) {
    return false
  }
  return publicOnly ? !runtime.siteThemeLoaded : !runtime.themesLoaded
}

function hasAnyKeys(patch: AppearancePatch): boolean {
  return (
    patch.style !== undefined ||
    patch.button !== undefined ||
    patch.density !== undefined ||
    (patch.background !== undefined && Object.keys(patch.background).length > 0)
  )
}

function readCachedUserEntry(
  storage: Storage | undefined,
): { userId: string; appearance: AppearancePatch } | null {
  if (!storage) return null
  try {
    const raw = storage.getItem(STORAGE_KEY_USER)
    if (!raw) return null
    const parsed: unknown = JSON.parse(raw)
    if (!isPlainObject(parsed) || typeof parsed.userId !== 'string' || !parsed.userId) {
      return null
    }
    return {
      userId: parsed.userId,
      appearance: sanitizeAppearancePatch(parsed.appearance),
    }
  } catch {
    return null
  }
}

interface PaintPayload {
  style?: string
  light: Array<[string, string]>
  dark: Array<[string, string]>
  lightPaper: string
  darkPaper: string
  button?: 'thin' | 'round'
  density?: 'tight' | 'loose'
  bg?: 'plain'
}

function isValidPaintPayload(raw: unknown): raw is PaintPayload {
  if (!isPlainObject(raw)) return false
  if (!Array.isArray(raw.light) || !Array.isArray(raw.dark)) return false
  if (typeof raw.lightPaper !== 'string' || !PAINT_HEX_RE.test(raw.lightPaper)) return false
  if (typeof raw.darkPaper !== 'string' || !PAINT_HEX_RE.test(raw.darkPaper)) return false
  return true
}

function readPaintStorage(storage: Storage | undefined): { site?: PaintPayload; user?: PaintPayload } | null {
  if (!storage) return null
  try {
    const raw = storage.getItem(STORAGE_KEY_PAINT)
    if (!raw) return null
    const parsed: unknown = JSON.parse(raw)
    if (!isPlainObject(parsed)) return null
    return {
      site: isValidPaintPayload(parsed.site) ? parsed.site : undefined,
      user: isValidPaintPayload(parsed.user) ? parsed.user : undefined,
    }
  } catch {
    return null
  }
}

function buildPaintPayload(
  effective: AppearanceConfig,
  themes: ReadonlyMap<string, ThemePack>,
): PaintPayload {
  const theme = themes.get(effective.style) ?? BUILTIN_THEMES.genkou
  return {
    style: theme.id,
    light: computeThemeCssVars(theme, 'paper'),
    dark: computeThemeCssVars(theme, 'ink'),
    lightPaper: theme.light.colors.paper,
    darkPaper: theme.dark.colors.paper,
    ...(effective.button === 'thin' || effective.button === 'round'
      ? { button: effective.button }
      : {}),
    ...(effective.density === 'tight' || effective.density === 'loose'
      ? { density: effective.density }
      : {}),
    ...(effective.background.kind === 'plain' ? { bg: 'plain' as const } : {}),
  }
}

function preservePendingPaint(
  prevCandidates: Array<PaintPayload | undefined>,
  desiredStyle: string,
  effective: AppearanceConfig,
): PaintPayload | null {
  const matched = prevCandidates.find(
    cand => cand && (!cand.style || cand.style === desiredStyle),
  )
  if (!matched) return null
  return {
    style: desiredStyle,
    light: matched.light,
    dark: matched.dark,
    lightPaper: matched.lightPaper,
    darkPaper: matched.darkPaper,
    ...(effective.button === 'thin' || effective.button === 'round'
      ? { button: effective.button }
      : {}),
    ...(effective.density === 'tight' || effective.density === 'loose'
      ? { density: effective.density }
      : {}),
    ...(effective.background.kind === 'plain' ? { bg: 'plain' as const } : {}),
  }
}

function writePaintStorage(
  storage: Storage | undefined,
  sitePatch: AppearancePatch,
  userId: string | undefined,
  userPatch: AppearancePatch,
  themes: ReadonlyMap<string, ThemePack>,
) {
  if (!storage) return
  try {
    const prev = readPaintStorage(storage)
    const out: { site?: PaintPayload; user?: PaintPayload } = {}
    if (hasAnyKeys(sitePatch)) {
      const siteEffective = mergeAppearance(sitePatch, {}, themes).effective
      const siteDesired = sitePatch.style
      const sitePending = Boolean(
        siteDesired &&
        !isBuiltinTheme(siteDesired) &&
        !themes.has(siteDesired) &&
        !runtime.themesLoaded &&
        !runtime.siteThemeLoaded,
      )
      out.site = (sitePending && siteDesired && preservePendingPaint([prev?.site], siteDesired, siteEffective))
        || buildPaintPayload(siteEffective, themes)
    }
    if (userId && hasAnyKeys(userPatch)) {
      const userEffective = mergeAppearance(sitePatch, userPatch, themes).effective
      const userDesired = userPatch.style ?? sitePatch.style
      const userPending = Boolean(
        userDesired &&
        !isBuiltinTheme(userDesired) &&
        !themes.has(userDesired) &&
        !runtime.themesLoaded,
      )
      out.user = (userPending && userDesired && preservePendingPaint([prev?.user, prev?.site], userDesired, userEffective))
        || buildPaintPayload(userEffective, themes)
    }
    if (out.site || out.user) {
      storage.setItem(STORAGE_KEY_PAINT, JSON.stringify(out))
    } else {
      storage.removeItem(STORAGE_KEY_PAINT)
    }
  } catch {
    // Storage is optional.
  }
}

function writeSiteStorage(storage: Storage | undefined, patch: AppearancePatch) {
  if (!storage) return
  try {
    if (hasAnyKeys(patch)) {
      storage.setItem(STORAGE_KEY_SITE, JSON.stringify(patch))
    } else {
      storage.removeItem(STORAGE_KEY_SITE)
    }
  } catch {
    // Storage is optional.
  }
}

function writeUserStorage(
  storage: Storage | undefined,
  userId: string | undefined,
  patch: AppearancePatch,
) {
  if (!storage) return
  try {
    if (userId && hasAnyKeys(patch)) {
      storage.setItem(STORAGE_KEY_USER, JSON.stringify({ userId, appearance: patch }))
    } else {
      storage.removeItem(STORAGE_KEY_USER)
    }
  } catch {
    // Storage is optional.
  }
}

const PAINT_COLOR_SET = new Set([
  '--paper', '--raised', '--raised-2', '--ink', '--text', '--dim',
  '--faint', '--hanko', '--on-hanko', '--gold', '--ok', '--warn',
  '--error-text', '--focus',
])

function applyPendingPaintToDocument(
  doc: Document | undefined,
  entry: PaintPayload,
  effective: AppearanceConfig,
  mode: ColorMode,
  options: { suspended: boolean; publicOnly: boolean },
) {
  if (!doc) return
  const root = doc.documentElement
  clearManagedVars(root)
  if (options.suspended) {
    delete root.dataset.button
    delete root.dataset.density
    delete root.dataset.bg
    const genkouPaper = BUILTIN_THEMES.genkou[mode === 'ink' ? 'dark' : 'light'].colors.paper
    updateThemeColorMeta(doc, genkouPaper)
    return
  }

  const pairs = mode === 'paper' ? entry.light : entry.dark
  if (Array.isArray(pairs)) {
    for (const pair of pairs) {
      if (!Array.isArray(pair) || pair.length !== 2) continue
      const [k, v] = pair
      if (typeof k !== 'string' || typeof v !== 'string') continue
      let ok = false
      if (PAINT_COLOR_SET.has(k)) ok = PAINT_HEX_RE.test(v)
      else if (k === '--line' || k === '--grid' || k === '--src-bg') ok = PAINT_RGBA_RE.test(v)
      else if (k === '--shadow' || k === '--shadow-sm') ok = PAINT_SHADOW_RE.test(v)
      else if (k === '--serif') ok = v === 'var(--sans)'
      else if (k === '--poster-radius') ok = /^[0-8]px$/.test(v)
      if (ok) root.style.setProperty(k, v)
    }
  }
  const paperHex = mode === 'paper' ? entry.lightPaper : entry.darkPaper
  if (PAINT_HEX_RE.test(paperHex)) {
    updateThemeColorMeta(doc, paperHex)
  }

  if (options.publicOnly) {
    delete root.dataset.button
    delete root.dataset.density
    delete root.dataset.bg
    return
  }

  if (effective.button === 'ink') delete root.dataset.button
  else root.dataset.button = effective.button

  if (effective.density === 'std') delete root.dataset.density
  else root.dataset.density = effective.density

  if (effective.background.kind === 'plain') root.dataset.bg = 'plain'
  else delete root.dataset.bg
}

function resolveRawBackgroundImageUrl(
  effective: AppearanceConfig,
  mode: ColorMode,
  activeUser: AppearancePatch,
  isSitePreview: boolean,
): string | undefined {
  if (effective.background.kind === 'theme') {
    const activeTheme = runtime.themes.get(effective.style)
    if (!activeTheme) return undefined
    const scheme = mode === 'ink' ? activeTheme.dark : activeTheme.light
    return scheme.backgroundUrl
  }
  if (effective.background.kind === 'own') {
    if (isSitePreview) {
      return runtime.siteBackgroundUrl
    }
    if (activeUser.background?.kind === 'own') {
      return runtime.userBackgroundUrl
    }
    return runtime.siteBackgroundUrl
  }
  return undefined
}

function probeBackgroundImage(url: string) {
  if (typeof Image === 'undefined') return
  if (!isSafeSameOriginUrl(url)) return
  if (runtime.verifiedBgUrls.has(url) || runtime.failedBgUrls.has(url)) return
  const img = new Image()
  img.onload = () => {
    runtime.verifiedBgUrls.add(url)
  }
  img.onerror = () => {
    markBackgroundUrlFailed(url)
  }
  img.src = url
}

function syncRuntime() {
  const isSitePreview = Boolean(runtime.preview && runtime.previewScope === 'site')
  const activeUser = runtime.preview && !isSitePreview ? runtime.preview : runtime.user
  const activeSite = isSitePreview && runtime.preview ? runtime.preview : runtime.site
  const desiredStyle = runtime.publicOnly
    ? (activeSite.style ?? FACTORY_APPEARANCE.style)
    : (activeUser.style ?? activeSite.style ?? FACTORY_APPEARANCE.style)

  const pending = !runtime.preview && isStylePending(desiredStyle, runtime.publicOnly)
  const { effective, missingStyle } = mergeAppearance(
    activeSite,
    runtime.publicOnly || isSitePreview ? {} : activeUser,
    runtime.themes,
  )

  if (pending) {
    const paint = readPaintStorage(runtime.storage)
    const entry = runtime.publicOnly ? paint?.site : (paint?.user || paint?.site)
    appearanceSnapshotRef.value = {
      site: runtime.site,
      user: runtime.user,
      effective: { ...effective, style: desiredStyle },
      missingStyle: undefined,
      userBackgroundUrl: runtime.userBackgroundUrl,
      siteBackgroundUrl: runtime.siteBackgroundUrl,
      activeBackgroundUrl: undefined,
      activeBackgroundFailed: false,
    }
    if (entry && (!entry.style || entry.style === desiredStyle)) {
      applyPendingPaintToDocument(runtime.doc, entry, effective, runtime.colorMode, {
        suspended: runtime.suspended,
        publicOnly: runtime.publicOnly,
      })
      return
    }
  }

  const rawBgUrl = runtime.preview && runtime.previewBackgroundImageUrl !== undefined
    ? runtime.previewBackgroundImageUrl
    : resolveRawBackgroundImageUrl(effective, runtime.colorMode, activeUser, isSitePreview)

  const activeBgFailed = Boolean(rawBgUrl && runtime.failedBgUrls.has(rawBgUrl))
  const resolvedBgUrl = rawBgUrl && !activeBgFailed ? rawBgUrl : undefined

  appearanceSnapshotRef.value = {
    site: runtime.site,
    user: runtime.user,
    effective,
    missingStyle: pending ? undefined : missingStyle,
    userBackgroundUrl: runtime.userBackgroundUrl,
    siteBackgroundUrl: runtime.siteBackgroundUrl,
    activeBackgroundUrl: rawBgUrl,
    activeBackgroundFailed: activeBgFailed,
  }

  applyAppearanceToDocument(runtime.doc, effective, runtime.colorMode, {
    themes: runtime.themes,
    suspended: runtime.suspended,
    publicOnly: runtime.publicOnly,
    backgroundImageUrl: resolvedBgUrl,
  })

  if (!runtime.suspended && !runtime.publicOnly && resolvedBgUrl) {
    probeBackgroundImage(resolvedBgUrl)
  }
}

export const appearanceState = readonly(appearanceSnapshotRef)

export function getAppearanceSnapshot() {
  return appearanceSnapshotRef.value
}

export function resetAppearanceRuntimeForTest() {
  runtime = makeInitialRuntime()
  dismissedMissingStylesRef.value = new Set()
  appearanceSnapshotRef.value = {
    site: {},
    user: {},
    effective: FACTORY_APPEARANCE,
    activeBackgroundFailed: false,
  }
}

export function initializeAppearance(
  pathname = typeof window !== 'undefined' ? window.location.pathname : '/',
  doc: Document | undefined = typeof document !== 'undefined' ? document : undefined,
  storage: Storage | undefined = typeof localStorage !== 'undefined' ? localStorage : undefined,
) {
  runtime.doc = doc
  runtime.storage = storage
  if (doc) {
    runtime.colorMode = doc.documentElement.dataset.theme === 'paper' ? 'paper' : 'ink'
  }
  runtime.suspended = isReaderPath(pathname)
  runtime.publicOnly = isPublicPath(pathname)
  dismissedMissingStylesRef.value = loadDismissedMissingStyles()

  if (storage) {
    try {
      const rawSite = storage.getItem(STORAGE_KEY_SITE)
      runtime.site = rawSite ? sanitizeAppearancePatch(rawSite) : {}
    } catch {
      runtime.site = {}
    }
    const cachedUser = readCachedUserEntry(storage)
    if (cachedUser) {
      runtime.cachedUserId = cachedUser.userId
      runtime.user = cachedUser.appearance
    } else {
      runtime.cachedUserId = undefined
      runtime.user = {}
      try {
        storage.removeItem(STORAGE_KEY_USER)
      } catch {
        // Storage is optional.
      }
    }
    try {
      const rawPaint = storage.getItem(STORAGE_KEY_PAINT)
      if (rawPaint) {
        const parsedPaint: unknown = JSON.parse(rawPaint)
        if (!isPlainObject(parsedPaint)) {
          storage.removeItem(STORAGE_KEY_PAINT)
        }
      }
    } catch {
      try {
        storage.removeItem(STORAGE_KEY_PAINT)
      } catch {
        // Storage is optional.
      }
    }
  }

  syncRuntime()
}

export function setAppearanceColorMode(mode: ColorMode) {
  runtime.colorMode = mode
  syncRuntime()
}

export function setAppearanceRouteMode(options: { suspended: boolean; publicOnly: boolean }) {
  runtime.suspended = options.suspended
  runtime.publicOnly = options.publicOnly
  syncRuntime()
}

export function setSiteAppearance(raw: string | AppearancePatch | undefined | null) {
  runtime.site = typeof raw === 'string' || raw == null ? parseGlobalAppearance(raw) : sanitizeAppearancePatch(raw)
  writeSiteStorage(runtime.storage, runtime.site)
  writePaintStorage(runtime.storage, runtime.site, runtime.cachedUserId, runtime.user, runtime.themes)
  syncRuntime()
}

export function beginUserAppearanceLoad(userId: string) {
  if (runtime.cachedUserId !== userId) {
    runtime.cachedUserId = userId
    runtime.user = {}
    runtime.preview = undefined
    runtime.previewScope = undefined
    runtime.previewBackgroundImageUrl = undefined
    runtime.userBackgroundUrl = undefined
    writeUserStorage(runtime.storage, undefined, {})
    writePaintStorage(runtime.storage, runtime.site, undefined, {}, runtime.themes)
    syncRuntime()
  }
}

export function setUserAppearance(userId: string, raw: unknown): AppearancePatch {
  const sanitized = sanitizeAppearancePatch(raw)
  runtime.cachedUserId = userId
  runtime.user = sanitized
  writeUserStorage(runtime.storage, userId, sanitized)
  writePaintStorage(runtime.storage, runtime.site, userId, sanitized, runtime.themes)
  syncRuntime()
  return sanitized
}

export function clearUserAppearance() {
  runtime.cachedUserId = undefined
  runtime.user = {}
  runtime.preview = undefined
  runtime.previewScope = undefined
  runtime.previewBackgroundImageUrl = undefined
  runtime.userBackgroundUrl = undefined
  runtime.themesLoaded = false
  writeUserStorage(runtime.storage, undefined, {})
  writePaintStorage(runtime.storage, runtime.site, undefined, {}, runtime.themes)
  syncRuntime()
}

export function previewAppearance(
  patch: AppearancePatch,
  options: { backgroundImageUrl?: string; scope?: 'me' | 'site' } = {},
) {
  runtime.preview = sanitizeAppearancePatch(patch)
  runtime.previewScope = options.scope ?? 'me'
  runtime.previewBackgroundImageUrl = options.backgroundImageUrl
  syncRuntime()
}

export function cancelAppearancePreview() {
  if (
    runtime.preview === undefined &&
    runtime.previewScope === undefined &&
    runtime.previewBackgroundImageUrl === undefined
  ) {
    return
  }
  runtime.preview = undefined
  runtime.previewScope = undefined
  runtime.previewBackgroundImageUrl = undefined
  syncRuntime()
}

export function setBackgroundUrls(urls: { user?: string | null; site?: string | null }) {
  if (urls.user !== undefined) {
    const next = urls.user && isSafeSameOriginUrl(urls.user) ? urls.user : undefined
    if (next && next !== runtime.userBackgroundUrl) {
      runtime.failedBgUrls.delete(next)
      runtime.verifiedBgUrls.delete(next)
    }
    runtime.userBackgroundUrl = next
  }
  if (urls.site !== undefined) {
    const next = urls.site && isSafeSameOriginUrl(urls.site) ? urls.site : undefined
    if (next && next !== runtime.siteBackgroundUrl) {
      runtime.failedBgUrls.delete(next)
      runtime.verifiedBgUrls.delete(next)
    }
    runtime.siteBackgroundUrl = next
  }
  syncRuntime()
}

export function markBackgroundUrlFailed(url: string) {
  if (!url) return
  runtime.failedBgUrls.add(url)
  runtime.verifiedBgUrls.delete(url)
  syncRuntime()
}

export function registerThemes(packs: readonly unknown[]) {
  const next = new Map<string, ThemePack>(
    BUILTIN_THEME_IDS.map(id => [id, BUILTIN_THEMES[id]]),
  )
  for (const pack of packs) {
    if (!isPlainObject(pack) || typeof pack.id !== 'string' || isBuiltinTheme(pack.id)) continue
    if (pack.available === false) continue
    const res = validateThemePack(pack, { allowServerFields: true })
    if (res.ok) {
      next.set(res.theme.id, res.theme)
    }
  }
  runtime.themes = next
  runtime.themesLoaded = true
  runtime.siteThemeId = undefined
  writePaintStorage(runtime.storage, runtime.site, runtime.cachedUserId, runtime.user, runtime.themes)
  syncRuntime()
}

export function validateSiteTheme(raw: unknown): ThemePack | null {
  if (!isPlainObject(raw)) return null
  if (raw.spec !== 1 || typeof raw.id !== 'string' || !THEME_ID_RE.test(raw.id) || isBuiltinTheme(raw.id)) {
    return null
  }
  const candidate = {
    spec: 1,
    id: raw.id,
    name: raw.id,
    version: '0.0.0',
    light: raw.light,
    dark: raw.dark,
    ...(raw.headingFont !== undefined ? { headingFont: raw.headingFont } : {}),
    ...(raw.posterRadius !== undefined ? { posterRadius: raw.posterRadius } : {}),
    ...(raw.button !== undefined ? { button: raw.button } : {}),
    ...(raw.density !== undefined ? { density: raw.density } : {}),
  }
  const res = validateThemePack(candidate)
  return res.ok ? res.theme : null
}

export function registerSiteTheme(raw: unknown | null) {
  if (runtime.siteThemeId && !runtime.themesLoaded) {
    runtime.themes.delete(runtime.siteThemeId)
  }
  runtime.siteThemeId = undefined
  runtime.siteThemeLoaded = true
  if (raw !== null && raw !== undefined) {
    const valid = validateSiteTheme(raw)
    if (valid) {
      runtime.themes.set(valid.id, valid)
      runtime.siteThemeId = valid.id
    }
  }
  writePaintStorage(runtime.storage, runtime.site, runtime.cachedUserId, runtime.user, runtime.themes)
  syncRuntime()
}

export function applyStyleSelectionWithSuggestions(
  current: AppearanceConfig,
  baseline: AppearanceConfig,
  nextStyleId: string,
  themes: ReadonlyMap<string, ThemePack> | Record<string, ThemePack> = BUILTIN_THEMES,
): AppearanceConfig {
  if (nextStyleId === current.style) return current
  const getTheme = (id: string): ThemePack | undefined => {
    if (themes instanceof Map) return themes.get(id)
    const record = themes as Record<string, ThemePack>
    return Object.hasOwn(record, id) ? record[id] : undefined
  }
  const oldTheme = getTheme(current.style)
  const nextTheme = getTheme(nextStyleId)

  let button = current.button
  let density = current.density
  let bgKind = current.background.kind

  if (oldTheme?.button && current.button === oldTheme.button) {
    button = baseline.button
  }
  if (oldTheme?.density && current.density === oldTheme.density) {
    density = baseline.density
  }
  if (bgKind === 'theme') {
    bgKind = baseline.background.kind === 'theme' ? 'grid' : baseline.background.kind
  }

  if (nextTheme?.button) {
    button = nextTheme.button
  }
  if (nextTheme?.density) {
    density = nextTheme.density
  }
  if (
    nextTheme &&
    (nextTheme.light.background || nextTheme.dark.background || nextTheme.light.backgroundUrl || nextTheme.dark.backgroundUrl)
  ) {
    bgKind = 'theme'
  }

  return {
    style: nextStyleId,
    button,
    density,
    background: {
      ...current.background,
      kind: bgKind,
    },
  }
}

export function buildMinimalAppearancePatch(
  draft: AppearanceConfig,
  baseline: AppearanceConfig,
  existing: AppearancePatch = {},
): AppearancePatch {
  const out: AppearancePatch = {}
  if (draft.style !== baseline.style || existing.style !== undefined) {
    out.style = draft.style
  }
  if (draft.button !== baseline.button || existing.button !== undefined) {
    out.button = draft.button
  }
  if (draft.density !== baseline.density || existing.density !== undefined) {
    out.density = draft.density
  }
  const bg: Partial<BackgroundPreference> = {}
  if (draft.background.kind !== baseline.background.kind || existing.background?.kind !== undefined) {
    bg.kind = draft.background.kind
  }
  if (draft.background.sheet !== baseline.background.sheet || existing.background?.sheet !== undefined) {
    bg.sheet = draft.background.sheet
  }
  if (draft.background.fit !== baseline.background.fit || existing.background?.fit !== undefined) {
    bg.fit = draft.background.fit
  }
  if (Object.keys(bg).length > 0) {
    out.background = bg
  }
  return out
}
