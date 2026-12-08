import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'
import genkouTheme from '../themes/genkou.json' with { type: 'json' }
import plainTheme from '../themes/plain.json' with { type: 'json' }
import slateTheme from '../themes/slate.json' with { type: 'json' }
import {
  BUILTIN_THEME_IDS,
  BUILTIN_THEMES,
  FACTORY_APPEARANCE,
  STORAGE_KEY_PAINT,
  STORAGE_KEY_SITE,
  STORAGE_KEY_USER,
  THEME_COLOR_KEYS,
  applyAppearanceToDocument,
  applyStyleSelectionWithSuggestions,
  beginUserAppearanceLoad,
  blendRgb,
  buildMinimalAppearancePatch,
  cancelAppearancePreview,
  checkThemeContrast,
  clearUserAppearance,
  computeThemeCssVars,
  contrastRatio,
  getAppearanceSnapshot,
  initializeAppearance,
  isPublicPath,
  isReaderPath,
  markBackgroundUrlFailed,
  mergeAppearance,
  parseGlobalAppearance,
  parseHexRgb,
  previewAppearance,
  registerSiteTheme,
  registerThemes,
  resetAppearanceRuntimeForTest,
  sanitizeAppearancePatch,
  setAppearanceColorMode,
  setAppearanceRouteMode,
  setBackgroundUrls,
  setSiteAppearance,
  setUserAppearance,
  validateAppearancePatch,
  validateThemePack,
  type ThemePack,
} from './appearance.ts'

const srcDir = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const tokensPath = join(srcDir, 'styles/tokens.css')

function parseTokenBlock(css: string, selector: string): Record<string, string> {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const match = css.match(new RegExp(`${escaped}\\s*\\{([\\s\\S]*?)\\}`))
  assert.ok(match, `tokens.css 缺少选择块 ${selector}`)
  const out: Record<string, string> = {}
  for (const rawLine of match[1].split('\n')) {
    const line = rawLine.trim()
    if (!line || line.startsWith('/*')) continue
    const idx = line.indexOf(':')
    if (idx <= 0) continue
    const key = line.slice(0, idx).trim()
    const val = line.slice(idx + 1).replace(/;\s*$/, '').trim()
    out[key] = val
  }
  return out
}

function createMockDocument() {
  const inlineVars = new Map<string, string>()
  const attributes = new Map<string, string>()
  const dataset: Record<string, string | undefined> = new Proxy(
    {},
    {
      get(_target, prop: string) {
        const attr = 'data-' + prop.replace(/[A-Z]/g, m => `-${m.toLowerCase()}`)
        return attributes.get(attr)
      },
      set(_target, prop: string, value: string) {
        const attr = 'data-' + prop.replace(/[A-Z]/g, m => `-${m.toLowerCase()}`)
        attributes.set(attr, String(value))
        return true
      },
      deleteProperty(_target, prop: string) {
        const attr = 'data-' + prop.replace(/[A-Z]/g, m => `-${m.toLowerCase()}`)
        attributes.delete(attr)
        return true
      },
    },
  )

  const themeMeta = { content: '' }
  let hasThemeMeta = true

  const doc = {
    documentElement: {
      dataset,
      style: {
        setProperty(name: string, value: string) {
          inlineVars.set(name, String(value))
        },
        removeProperty(name: string) {
          inlineVars.delete(name)
        },
        getPropertyValue(name: string) {
          return inlineVars.get(name) ?? ''
        },
      },
      getAttribute(name: string) {
        return attributes.get(name) ?? null
      },
      setAttribute(name: string, value: string) {
        attributes.set(name, String(value))
      },
      removeAttribute(name: string) {
        attributes.delete(name)
      },
    },
    querySelector(selector: string) {
      if (selector === 'meta[name="theme-color"]' && hasThemeMeta) return themeMeta
      return null
    },
  }

  return {
    doc: doc as unknown as Document,
    inlineVars,
    attributes,
    themeMeta,
    setHasThemeMeta(value: boolean) {
      hasThemeMeta = value
    },
  }
}

function createMockStorage() {
  const map = new Map<string, string>()
  return {
    map,
    storage: {
      getItem(key: string) {
        return map.get(key) ?? null
      },
      setItem(key: string, value: string) {
        map.set(key, String(value))
      },
      removeItem(key: string) {
        map.delete(key)
      },
    } as Storage,
  }
}

test('genkou.json 与 tokens.css 现值逐项相等，plain/slate 与样稿 S 一致', () => {
  const css = readFileSync(tokensPath, 'utf8')
  const darkBlock = parseTokenBlock(css, ':root')
  const lightBlock = { ...darkBlock, ...parseTokenBlock(css, '[data-theme="paper"]') }

  assert.equal(genkouTheme.id, 'genkou')
  assert.equal(genkouTheme.posterRadius, 3)
  assert.equal(genkouTheme.headingFont, 'serif')
  assert.equal(genkouTheme.dark.lineAlpha, 0.1)
  assert.equal(genkouTheme.light.lineAlpha, 0.14)
  assert.equal(genkouTheme.dark.grid, true)
  assert.equal(genkouTheme.light.grid, true)
  assert.equal(genkouTheme.dark.shadow, 'hard')
  assert.equal(genkouTheme.light.shadow, 'hard')

  for (const key of THEME_COLOR_KEYS) {
    assert.equal(
      genkouTheme.dark.colors[key],
      darkBlock[`--${key}`],
      `genkou.dark.colors.${key} 必须等于 tokens.css :root --${key}`,
    )
    assert.equal(
      genkouTheme.light.colors[key],
      lightBlock[`--${key}`],
      `genkou.light.colors.${key} 必须等于 tokens.css [data-theme="paper"] --${key}`,
    )
  }

  assert.deepEqual(plainTheme.dark.colors, {
    paper: '#17181a',
    raised: '#1f2123',
    'raised-2': '#292c2f',
    ink: '#c9ccd0',
    text: '#e6e7e8',
    dim: '#a4a8ac',
    faint: '#7f8489',
    hanko: '#e5584a',
    'on-hanko': '#1a0d0b',
    gold: '#c7ab74',
    ok: '#78b48c',
    warn: '#d6a85a',
    'error-text': '#f3c7c1',
  })
  assert.deepEqual(plainTheme.light.colors, {
    paper: '#f7f7f5',
    raised: '#ffffff',
    'raised-2': '#ebebe8',
    ink: '#3a3d40',
    text: '#202224',
    dim: '#5c6064',
    faint: '#777b7f',
    hanko: '#b92f25',
    'on-hanko': '#ffffff',
    gold: '#85661f',
    ok: '#2f7547',
    warn: '#8a5c10',
    'error-text': '#8b241c',
  })

  assert.deepEqual(slateTheme.dark.colors, {
    paper: '#12171b',
    raised: '#1a2126',
    'raised-2': '#232c33',
    ink: '#cfd9df',
    text: '#dfe6ea',
    dim: '#98a6af',
    faint: '#74838d',
    hanko: '#5fa8c8',
    'on-hanko': '#08161d',
    gold: '#c3ad76',
    ok: '#74b393',
    warn: '#d6ab60',
    'error-text': '#f2c6bf',
  })
  assert.deepEqual(slateTheme.light.colors, {
    paper: '#e9eef0',
    raised: '#f6f9fa',
    'raised-2': '#dbe3e6',
    ink: '#1c2a33',
    text: '#17212a',
    dim: '#4e5c66',
    faint: '#72808a',
    hanko: '#1f6484',
    'on-hanko': '#ffffff',
    gold: '#7d6220',
    ok: '#2c704a',
    warn: '#855810',
    'error-text': '#86261d',
  })
})

test('三个内置主题均通过校验与 §7 对比度，且实算参考值对得上', () => {
  for (const id of BUILTIN_THEME_IDS) {
    const raw = id === 'genkou' ? genkouTheme : id === 'plain' ? plainTheme : slateTheme
    const res = validateThemePack(raw, { allowBuiltinId: true })
    assert.equal(res.ok, true, `${id} 必须通过 validateThemePack: ${res.ok ? '' : res.errors.join('; ')}`)
    assert.ok(BUILTIN_THEMES[id])
  }

  // 规范 §7 实算参考值：hanko 3.91, on-hanko 3.82, faint 3.17
  const lightHanko = contrastRatio(
    parseHexRgb(genkouTheme.light.colors.hanko)!,
    parseHexRgb(genkouTheme.light.colors.paper)!,
  )
  const darkOnHanko = contrastRatio(
    parseHexRgb(genkouTheme.dark.colors['on-hanko'])!,
    parseHexRgb(genkouTheme.dark.colors.hanko)!,
  )
  const lightFaint = contrastRatio(
    parseHexRgb(genkouTheme.light.colors.faint)!,
    parseHexRgb(genkouTheme.light.colors.paper)!,
  )

  assert.equal(Number(lightHanko.toFixed(2)), 3.91)
  assert.equal(Number(darkOnHanko.toFixed(2)), 3.82)
  assert.equal(Number(lightFaint.toFixed(2)), 3.17)

  // 非内置导入不得占用内置 id
  const stolenId = validateThemePack(genkouTheme)
  assert.equal(stolenId.ok, false)

  // 三个内置主题 90% 遮盖最坏情况：text >= 10.8, dim >= 4.7
  for (const id of BUILTIN_THEME_IDS) {
    const c = checkThemeContrast(BUILTIN_THEMES[id])
    assert.equal(c.ok, true)
    assert.ok(c.minSheetText >= 10.8, `${id} 90% text=${c.minSheetText}`)
    assert.ok(c.minSheetDim >= 4.7, `${id} 90% dim=${c.minSheetDim}`)
  }
})

test('validateThemePack 拒绝越界字段、未知字段与不达标对比度，保留 layout/blocks', () => {
  const validPack = structuredClone(slateTheme) as Record<string, unknown>
  validPack.id = 'old-bookshop'
  validPack.layout = { hideMast: true }
  validPack.blocks = ['x']
  const withReserved = validateThemePack(validPack)
  assert.equal(withReserved.ok, true)
  if (withReserved.ok) {
    assert.deepEqual(withReserved.ignoredFields, ['layout', 'blocks'])
  }

  // 未知字段必须拒绝
  const withUnknown = structuredClone(validPack)
  withUnknown.extra = 'bad'
  const unknownRes = validateThemePack(withUnknown)
  assert.equal(unknownRes.ok, false)

  // spec=2 拒绝
  const wrongSpec = structuredClone(validPack)
  wrongSpec.spec = 2
  assert.equal(validateThemePack(wrongSpec).ok, false)

  // 非法 id / version / lineAlpha / posterRadius / background / hex
  for (const mutate of [
    (p: Record<string, unknown>) => { p.id = '-bad' },
    (p: Record<string, unknown>) => { p.id = 'a' },
    (p: Record<string, unknown>) => { p.id = 'BadId' },
    (p: Record<string, unknown>) => { p.version = '1.0' },
    (p: Record<string, unknown>) => { p.version = '10000.0.0' },
    (p: Record<string, unknown>) => { p.posterRadius = 3.5 },
    (p: Record<string, unknown>) => { p.posterRadius = 9 },
    (p: Record<string, unknown>) => { p.name = 'a\nb' },
    (p: Record<string, unknown>) => { (p.light as Record<string, unknown>).lineAlpha = 0.05 },
    (p: Record<string, unknown>) => { (p.light as Record<string, unknown>).lineAlpha = 0.35 },
    (p: Record<string, unknown>) => { (p.light as Record<string, unknown>).background = '../x.png' },
    (p: Record<string, unknown>) => { (p.light as Record<string, unknown>).background = 'assets/bg.svg' },
    (p: Record<string, unknown>) => {
      ((p.light as Record<string, unknown>).colors as Record<string, string>).hanko = 'url(https://x)'
    },
    (p: Record<string, unknown>) => {
      ((p.dark as Record<string, unknown>).colors as Record<string, string>).paper = '#11223344'
    },
    (p: Record<string, unknown>) => {
      delete ((p.dark as Record<string, unknown>).colors as Record<string, string>).warn
    },
  ]) {
    const copy = structuredClone(validPack)
    mutate(copy)
    assert.equal(validateThemePack(copy).ok, false)
  }

  // 对比度不达标：text < 7, dim < 4.5, hanko < 3.5, on-hanko < 3.5, faint < 3.0
  const lowText = structuredClone(validPack)
  ;((lowText.light as Record<string, unknown>).colors as Record<string, string>).text = '#777777'
  assert.equal(validateThemePack(lowText).ok, false)

  const lowOnHanko = structuredClone(validPack)
  ;((lowOnHanko.dark as Record<string, unknown>).colors as Record<string, string>)['on-hanko'] = '#5588aa'
  assert.equal(validateThemePack(lowOnHanko).ok, false)

  // 90% 遮盖最坏情况测试：dim 对纯纸接近 4.6（勉强过 4.5），但 90% 叠纯黑后会跌破 4.5 -> 应拒绝
  const lowSheetDim = structuredClone(validPack)
  ;((lowSheetDim.light as Record<string, unknown>).colors as Record<string, string>).paper = '#f2ecdd'
  ;((lowSheetDim.light as Record<string, unknown>).colors as Record<string, string>).raised = '#f2ecdd'
  ;((lowSheetDim.light as Record<string, unknown>).colors as Record<string, string>)['raised-2'] = '#f2ecdd'
  ;((lowSheetDim.light as Record<string, unknown>).colors as Record<string, string>).dim = '#6f695c'
  const solidDim = contrastRatio(parseHexRgb('#6f695c')!, parseHexRgb('#f2ecdd')!)
  assert.ok(solidDim >= 4.5 && solidDim < 4.9, `构造边界用例 solidDim=${solidDim}`)
  assert.equal(validateThemePack(lowSheetDim).ok, false)
})

test('validateAppearancePatch 与 sanitizeAppearancePatch 校验规则', () => {
  assert.equal(validateAppearancePatch({}).ok, true)
  assert.equal(validateAppearancePatch({ style: 'old-bookshop' }).ok, true)
  assert.equal(
    validateAppearancePatch({
      style: 'slate',
      button: 'round',
      density: 'loose',
      background: { kind: 'plain', sheet: 90, fit: 'tile' },
    }).ok,
    true,
  )

  for (const bad of [
    null,
    [],
    'slate',
    { style: 'genkou', extra: 1 },
    { style: 'GENKOU' },
    { style: 'a' },
    { style: '-bad' },
    { button: 'flat' },
    { density: 'huge' },
    { background: { kind: 'grid', extra: true } },
    { background: { kind: 'video' } },
    { background: { sheet: 89 } },
    { background: { sheet: 101 } },
    { background: { sheet: 94.5 } },
    { background: { fit: 'repeat' } },
  ]) {
    assert.equal(validateAppearancePatch(bad).ok, false, `应当拒绝 ${JSON.stringify(bad)}`)
  }

  assert.deepEqual(sanitizeAppearancePatch('{bad json'), {})
  assert.deepEqual(
    sanitizeAppearancePatch({
      style: 'slate',
      button: 'invalid',
      background: { kind: 'plain', sheet: 105, fit: 'tile' },
      unknownKey: 123,
    }),
    { style: 'slate', background: { kind: 'plain', fit: 'tile' } },
  )
  assert.deepEqual(parseGlobalAppearance('{"style":"plain","button":"thin"}'), {
    style: 'plain',
    button: 'thin',
  })
  assert.deepEqual(parseGlobalAppearance('not-json'), {})
})

test('mergeAppearance 遵循 出厂 < 全站 < 个人，并在 style 不存在时回退', () => {
  assert.deepEqual(mergeAppearance({}, {}), {
    effective: FACTORY_APPEARANCE,
    missingStyle: undefined,
  })

  const merged = mergeAppearance(
    {
      style: 'plain',
      button: 'thin',
      background: { kind: 'plain', sheet: 92, fit: 'tile' },
    },
    {
      density: 'loose',
      background: { sheet: 98 },
    },
  )
  assert.deepEqual(merged.effective, {
    style: 'plain',
    button: 'thin',
    density: 'loose',
    background: { kind: 'plain', sheet: 98, fit: 'tile' },
  })
  assert.equal(merged.missingStyle, undefined)

  // 个人 style 找不到时退回全站，再找不到时退回 genkou
  const fallbackToSite = mergeAppearance(
    { style: 'slate' },
    { style: 'deleted-pack' },
  )
  assert.equal(fallbackToSite.effective.style, 'slate')
  assert.equal(fallbackToSite.missingStyle, 'deleted-pack')

  const fallbackToGenkou = mergeAppearance(
    { style: 'missing-site-pack' },
    { style: 'missing-user-pack' },
  )
  assert.equal(fallbackToGenkou.effective.style, 'genkou')
  assert.equal(fallbackToGenkou.missingStyle, 'missing-user-pack')

  const siteMissing = mergeAppearance({ style: 'missing-site-pack' }, {})
  assert.equal(siteMissing.effective.style, 'genkou')
  assert.equal(siteMissing.missingStyle, 'missing-site-pack')
})

test('computeThemeCssVars、applyAppearanceToDocument、阅读器隔离、预览与 localStorage 生命周期', () => {
  // genkou 不写内联颜色变量
  assert.deepEqual(computeThemeCssVars(BUILTIN_THEMES.genkou, 'ink'), [])
  assert.deepEqual(computeThemeCssVars(BUILTIN_THEMES.genkou, 'paper'), [])

  // slate 算出固定白名单变量和推导值
  const slateVars = Object.fromEntries(computeThemeCssVars(BUILTIN_THEMES.slate, 'ink'))
  assert.equal(slateVars['--paper'], '#12171b')
  assert.equal(slateVars['--focus'], '#5fa8c8')
  assert.equal(slateVars['--line'], 'rgba(223, 230, 234, 0.11)')
  assert.equal(slateVars['--grid'], 'rgba(223, 230, 234, 0.035)')
  assert.equal(slateVars['--src-bg'], 'rgba(18, 23, 27, 0.85)')
  assert.equal(slateVars['--shadow'], '4px 4px 0 rgba(0, 0, 0, 0.45)')
  assert.equal(slateVars['--shadow-sm'], '2px 2px 0 rgba(0, 0, 0, 0.4)')
  assert.equal(slateVars['--poster-radius'], '3px')
  assert.equal(slateVars['--serif'], undefined)

  // headingFont === 'sans' 时设置 --serif: var(--sans)
  const sansPackRes = validateThemePack({
    ...slateTheme,
    id: 'sans-pack',
    headingFont: 'sans',
    posterRadius: 6,
  } as ThemePack)
  assert.equal(sansPackRes.ok, true)
  if (sansPackRes.ok) {
    const vars = Object.fromEntries(computeThemeCssVars(sansPackRes.theme, 'paper'))
    assert.equal(vars['--serif'], 'var(--sans)')
    assert.equal(vars['--poster-radius'], '6px')
    assert.equal(vars['--shadow'], '4px 4px 0 rgba(28, 42, 51, 0.6)')
  }

  // DOM 应用、切换 genkou 清理、theme-color 跟随、阅读器挂起与恢复、登录页仅全站配色
  const { doc, inlineVars, attributes, themeMeta, setHasThemeMeta } = createMockDocument()
  applyAppearanceToDocument(
    doc,
    { style: 'slate', button: 'round', density: 'loose', background: { kind: 'plain', sheet: 94, fit: 'cover' } },
    'ink',
  )
  assert.equal(inlineVars.get('--paper'), '#12171b')
  assert.equal(attributes.get('data-button'), 'round')
  assert.equal(attributes.get('data-density'), 'loose')
  assert.equal(attributes.get('data-bg'), 'plain')
  assert.equal(themeMeta.content, '#12171b')

  // 昼夜切换
  applyAppearanceToDocument(
    doc,
    { style: 'slate', button: 'round', density: 'loose', background: { kind: 'plain', sheet: 94, fit: 'cover' } },
    'paper',
  )
  assert.equal(inlineVars.get('--paper'), '#e9eef0')
  assert.equal(themeMeta.content, '#e9eef0')

  // 进入阅读器：撤掉全部主题变量与外观属性
  applyAppearanceToDocument(
    doc,
    { style: 'slate', button: 'round', density: 'loose', background: { kind: 'plain', sheet: 94, fit: 'cover' } },
    'paper',
    { suspended: true },
  )
  assert.equal(inlineVars.size, 0)
  assert.equal(attributes.has('data-button'), false)
  assert.equal(attributes.has('data-density'), false)
  assert.equal(attributes.has('data-bg'), false)
  assert.equal(themeMeta.content, '#f2ecdd')

  // 无 theme-color meta 时也不报错
  setHasThemeMeta(false)
  applyAppearanceToDocument(
    doc,
    { style: 'genkou', button: 'ink', density: 'std', background: { kind: 'grid', sheet: 94, fit: 'cover' } },
    'ink',
  )
  assert.equal(inlineVars.size, 0)
  assert.equal(attributes.has('data-bg'), false)

  // 运行时状态机：首屏缓存、损坏缓存回退、预览不落盘、登出清缓存、切账号不串、登录页仅全站配色
  setHasThemeMeta(true)
  resetAppearanceRuntimeForTest()
  const { map: storageMap, storage } = createMockStorage()
  storageMap.set(STORAGE_KEY_SITE, '{broken-json')
  storageMap.set(STORAGE_KEY_USER, JSON.stringify({ userId: 123, appearance: { style: 'slate' } }))

  initializeAppearance('/', doc, storage)
  assert.equal(getAppearanceSnapshot().effective.style, 'genkou')
  assert.equal(inlineVars.size, 0)

  setSiteAppearance(JSON.stringify({ style: 'plain', button: 'thin', background: { kind: 'plain' } }))
  assert.equal(inlineVars.get('--paper'), '#17181a')
  assert.equal(attributes.get('data-button'), 'thin')
  assert.equal(attributes.get('data-bg'), 'plain')
  const paintAfterSite = JSON.parse(storageMap.get(STORAGE_KEY_PAINT) ?? '{}')
  assert.equal(paintAfterSite.site.bg, 'plain')
  assert.equal(paintAfterSite.site.button, 'thin')
  assert.equal(paintAfterSite.user, undefined)

  setAppearanceColorMode('paper')
  assert.equal(inlineVars.get('--paper'), '#f7f7f5')

  setUserAppearance('u1', { style: 'slate', density: 'tight' })
  assert.equal(inlineVars.get('--paper'), '#e9eef0')
  assert.equal(attributes.get('data-density'), 'tight')
  const savedUserJson = storageMap.get(STORAGE_KEY_USER)
  assert.ok(savedUserJson?.includes('"u1"'))
  const savedPaintJson = storageMap.get(STORAGE_KEY_PAINT)
  assert.equal(JSON.parse(savedPaintJson ?? '{}').user.lightPaper, '#e9eef0')

  // 预览不改 localStorage，取消恢复
  previewAppearance({ style: 'genkou', button: 'round' })
  assert.equal(inlineVars.size, 0)
  assert.equal(attributes.get('data-button'), 'round')
  assert.equal(storageMap.get(STORAGE_KEY_USER), savedUserJson)
  assert.equal(storageMap.get(STORAGE_KEY_PAINT), savedPaintJson)
  cancelAppearancePreview()
  assert.equal(inlineVars.get('--paper'), '#e9eef0')
  assert.equal(attributes.get('data-button'), 'thin')

  // 路由进入登录页：仅全站配色，不用背景与按钮密度
  setAppearanceRouteMode({ suspended: false, publicOnly: true })
  assert.equal(inlineVars.get('--paper'), '#f7f7f5')
  assert.equal(attributes.has('data-bg'), false)
  assert.equal(attributes.has('data-button'), false)
  assert.equal(attributes.has('data-density'), false)

  // 退出登录页进入正常页面：恢复个人外观
  setAppearanceRouteMode({ suspended: false, publicOnly: false })
  assert.equal(inlineVars.get('--paper'), '#e9eef0')

  // 路由进入阅读器：撤掉外观，退出恢复
  setAppearanceRouteMode({ suspended: true, publicOnly: false })
  assert.equal(inlineVars.size, 0)
  setAppearanceRouteMode({ suspended: false, publicOnly: false })
  assert.equal(inlineVars.get('--paper'), '#e9eef0')

  // 换账号 u2：立刻清掉 u1 的外观，不串号；同时保留全站 paint 缓存
  beginUserAppearanceLoad('u2')
  assert.equal(inlineVars.get('--paper'), '#f7f7f5')
  assert.equal(storageMap.has(STORAGE_KEY_USER), false)
  const paintAfterSwitch = JSON.parse(storageMap.get(STORAGE_KEY_PAINT) ?? '{}')
  assert.equal(paintAfterSwitch.user, undefined)
  assert.equal(paintAfterSwitch.site.bg, 'plain')

  // 登出清掉用户外观，同时保留全站 paint 缓存
  setUserAppearance('u2', { style: 'slate' })
  assert.equal(inlineVars.get('--paper'), '#e9eef0')
  clearUserAppearance()
  assert.equal(inlineVars.get('--paper'), '#f7f7f5')
  assert.equal(storageMap.has(STORAGE_KEY_USER), false)
  const paintAfterLogout = JSON.parse(storageMap.get(STORAGE_KEY_PAINT) ?? '{}')
  assert.equal(paintAfterLogout.user, undefined)
  assert.equal(paintAfterLogout.site.bg, 'plain')

  // 模拟刷新页面后用 localStorage 首屏初始化（同账号 u1 先写入）
  setUserAppearance('u1', { style: 'slate', button: 'round' })
  resetAppearanceRuntimeForTest()
  doc.documentElement.dataset.theme = 'paper'
  initializeAppearance('/', doc, storage)
  assert.equal(inlineVars.get('--paper'), '#e9eef0')
  assert.equal(attributes.get('data-button'), 'round')
  // 同账号加载开始时不闪回全站默认
  beginUserAppearanceLoad('u1')
  assert.equal(inlineVars.get('--paper'), '#e9eef0')
})

test('路径识别与静态安全约束：appearance.ts 不含 innerHTML、cssText 或 <style>', () => {
  assert.equal(isReaderPath('/books/b1/read'), true)
  assert.equal(isReaderPath('/books/b1/read/epub'), true)
  assert.equal(isReaderPath('/novel/books/n1/read/0'), true)
  assert.equal(isReaderPath('/books/b1'), false)
  assert.equal(isPublicPath('/login'), true)
  assert.equal(isPublicPath('/setup'), true)
  assert.equal(isPublicPath('/'), false)

  const source = readFileSync(join(srcDir, 'lib/appearance.ts'), 'utf8')
  assert.equal(source.includes('innerHTML'), false)
  assert.equal(source.includes('cssText'), false)
  assert.equal(source.includes('<style'), false)

  const indexHtml = readFileSync(resolve(srcDir, '../index.html'), 'utf8')
  assert.equal(indexHtml.includes('innerHTML'), false)
  assert.equal(indexHtml.includes('cssText'), false)
  assert.equal(indexHtml.includes('<style'), false)
})

test('共享对比度样例 contrast_cases.json 与前后端同口径一致', () => {
  const fixturePath = resolve(srcDir, '../../crates/server/tests/fixtures/m9_themes/contrast_cases.json')
  const fixture = JSON.parse(readFileSync(fixturePath, 'utf8')) as {
    pairs: Array<{
      label: string
      fg: string
      bg: string
      ratio: number
      sheet90OverBlack?: number
      sheet90OverWhite?: number
    }>
    packs: Array<{
      name: string
      ok: boolean
      minSheetText: number
      minSheetDim: number
      theme: ThemePack
    }>
  }

  assert.ok(fixture.pairs.length >= 8)
  assert.ok(fixture.packs.length >= 14)

  for (const pair of fixture.pairs) {
    const fg = parseHexRgb(pair.fg)!
    const bg = parseHexRgb(pair.bg)!
    const actual = contrastRatio(fg, bg)
    assert.ok(Math.abs(actual - pair.ratio) < 1e-6, `${pair.label}: ${actual} != ${pair.ratio}`)
    if (pair.sheet90OverBlack !== undefined) {
      const overBlack = contrastRatio(fg, blendRgb({ r: 0, g: 0, b: 0 }, bg, 0.9))
      assert.ok(Math.abs(overBlack - pair.sheet90OverBlack) < 1e-6, `${pair.label} overBlack`)
    }
    if (pair.sheet90OverWhite !== undefined) {
      const overWhite = contrastRatio(fg, blendRgb({ r: 255, g: 255, b: 255 }, bg, 0.9))
      assert.ok(Math.abs(overWhite - pair.sheet90OverWhite) < 1e-6, `${pair.label} overWhite`)
    }
  }

  for (const item of fixture.packs) {
    const contrast = checkThemeContrast(item.theme)
    assert.equal(contrast.ok, item.ok, `${item.name}: checkThemeContrast`)
    assert.ok(
      Math.abs(contrast.minSheetText - item.minSheetText) < 1e-6,
      `${item.name}: minSheetText ${contrast.minSheetText} != ${item.minSheetText}`,
    )
    assert.ok(
      Math.abs(contrast.minSheetDim - item.minSheetDim) < 1e-6,
      `${item.name}: minSheetDim ${contrast.minSheetDim} != ${item.minSheetDim}`,
    )
    const validated = validateThemePack(item.theme)
    assert.equal(validated.ok, item.ok, `${item.name}: validateThemePack`)
  }
})

function makeSamplePack(id = 'old-bookshop'): ThemePack {
  const base = structuredClone(slateTheme) as ThemePack
  return {
    ...base,
    id,
    name: '旧书店',
    version: '1.0.0',
    button: 'thin',
    density: 'tight',
    light: {
      ...base.light,
      colors: {
        paper: '#efe4d2',
        raised: '#f9f1e4',
        'raised-2': '#e3d5bd',
        ink: '#33241a',
        text: '#2b1f17',
        dim: '#62523f',
        faint: '#8b7963',
        hanko: '#a8451a',
        'on-hanko': '#ffffff',
        gold: '#82601a',
        ok: '#45703a',
        warn: '#85560c',
        'error-text': '#83270f',
      },
      background: 'assets/day.webp',
      backgroundUrl: `/api/rr/v1/themes/${id}/background/light?h=0123456789abcdef0123456789abcdef`,
    } as ThemePack['light'] & { backgroundUrl?: string },
    dark: {
      ...base.dark,
      colors: {
        paper: '#1a1411',
        raised: '#251d18',
        'raised-2': '#30261f',
        ink: '#e6d6bd',
        text: '#ecdfca',
        dim: '#ac9b84',
        faint: '#80715f',
        hanko: '#d9763c',
        'on-hanko': '#1d0d04',
        gold: '#cfae68',
        ok: '#86b07a',
        warn: '#dcaa4c',
        'error-text': '#f5cdb8',
      },
    },
  }
}

function createStorage() {
  const map = new Map<string, string>()
  return {
    map,
    storage: {
      get length() { return map.size },
      clear() { map.clear() },
      getItem(k: string) { return map.get(k) ?? null },
      key(i: number) { return [...map.keys()][i] ?? null },
      removeItem(k: string) { map.delete(k) },
      setItem(k: string, v: string) { map.set(k, String(v)) },
    } as Storage,
  }
}

test('已装主题包首屏保色不闪：列表未到前保留 paint 缓存，加载后再确认或退回', () => {
  resetAppearanceRuntimeForTest()
  const { doc, inlineVars, attributes } = createMockDocument()
  const { storage, map } = createStorage()
  const pack = makeSamplePack('old-bookshop')

  // 1. 先模拟上一会话已加载主题包并保存个人与全站缓存
  doc.documentElement.dataset.theme = 'paper'
  initializeAppearance('/', doc, storage)
  registerThemes([pack])
  setSiteAppearance({ style: 'old-bookshop', button: 'thin' })
  setUserAppearance('u1', { style: 'old-bookshop', density: 'tight' })
  const savedPaintBeforeReload = map.get(STORAGE_KEY_PAINT)
  assert.ok(savedPaintBeforeReload)
  assert.equal(inlineVars.get('--paper'), '#efe4d2')

  // 2. 刷新页面后，主题包尚未注册：initializeAppearance / setSiteAppearance / setUserAppearance 均不得写坏颜色或缓存
  resetAppearanceRuntimeForTest()
  doc.documentElement.dataset.theme = 'paper'
  initializeAppearance('/', doc, storage)
  assert.equal(inlineVars.get('--paper'), '#efe4d2')
  assert.equal(getAppearanceSnapshot().missingStyle, undefined)
  assert.equal(JSON.parse(map.get(STORAGE_KEY_PAINT) ?? '{}').user.lightPaper, '#efe4d2')

  setSiteAppearance({ style: 'old-bookshop', button: 'thin' })
  setUserAppearance('u1', { style: 'old-bookshop', density: 'tight' })
  assert.equal(inlineVars.get('--paper'), '#efe4d2')
  assert.equal(attributes.get('data-density'), 'tight')
  assert.equal(getAppearanceSnapshot().missingStyle, undefined)
  assert.equal(JSON.parse(map.get(STORAGE_KEY_PAINT) ?? '{}').user.lightPaper, '#efe4d2')

  // 3. 主题包列表到达且包含 old-bookshop：保持该包颜色且仍无 missingStyle
  registerThemes([pack])
  assert.equal(inlineVars.get('--paper'), '#efe4d2')
  assert.equal(getAppearanceSnapshot().missingStyle, undefined)

  // 4. 若再次刷新后服务器返回空列表（包被管理员删除），此时才退回并标 missingStyle
  resetAppearanceRuntimeForTest()
  doc.documentElement.dataset.theme = 'paper'
  initializeAppearance('/', doc, storage)
  assert.equal(inlineVars.get('--paper'), '#efe4d2')
  registerThemes([])
  assert.equal(inlineVars.size, 0) // 退回 genkou
  assert.equal(getAppearanceSnapshot().missingStyle, 'old-bookshop')
  assert.equal(JSON.parse(map.get(STORAGE_KEY_PAINT) ?? '{}').user.lightPaper, '#f2ecdd')

  // 5. 登录页（/login）全站默认使用主题包时，在 registerSiteTheme 之前同样保色
  resetAppearanceRuntimeForTest()
  map.set(STORAGE_KEY_PAINT, savedPaintBeforeReload!)
  doc.documentElement.dataset.theme = 'ink'
  initializeAppearance('/login', doc, storage)
  assert.equal(inlineVars.get('--paper'), '#1a1411')
  setSiteAppearance({ style: 'old-bookshop' })
  assert.equal(inlineVars.get('--paper'), '#1a1411')
  registerSiteTheme({
    spec: pack.spec,
    id: pack.id,
    light: { colors: pack.light.colors, lineAlpha: pack.light.lineAlpha, grid: pack.light.grid, shadow: pack.light.shadow },
    dark: { colors: pack.dark.colors, lineAlpha: pack.dark.lineAlpha, grid: pack.dark.grid, shadow: pack.dark.shadow },
    headingFont: pack.headingFont,
    posterRadius: pack.posterRadius,
    button: pack.button,
    density: pack.density,
  })
  assert.equal(inlineVars.get('--paper'), '#1a1411')
  registerSiteTheme(null)
  assert.equal(inlineVars.size, 0)
})

test('背景图 URL 解析与加载失败退回格线', () => {
  resetAppearanceRuntimeForTest()
  const { doc, inlineVars, attributes } = createMockDocument()
  const { storage } = createStorage()
  const pack = makeSamplePack('old-bookshop')

  doc.documentElement.dataset.theme = 'paper'
  initializeAppearance('/', doc, storage)
  registerThemes([pack])
  setBackgroundUrls({
    user: '/api/rr/v1/appearance/background?h=aaaa1111bbbb2222cccc3333dddd4444',
    site: '/api/rr/v1/appearance/site-background?h=1111aaaa2222bbbb3333cccc4444dddd',
  })

  // 1. theme 背景：白天有图，夜间无图退回格线
  setUserAppearance('u1', { style: 'old-bookshop', background: { kind: 'theme', sheet: 92, fit: 'tile' } })
  assert.equal(attributes.get('data-bg'), 'image')
  assert.match(inlineVars.get('--bg-image') ?? '', /\/api\/rr\/v1\/themes\/old-bookshop\/background\/light\?/)
  assert.equal(inlineVars.get('--sheet'), '92%')
  assert.equal(inlineVars.get('--bg-size'), '240px')

  setAppearanceColorMode('ink')
  assert.equal(attributes.has('data-bg'), false)
  setAppearanceColorMode('paper')
  assert.equal(attributes.get('data-bg'), 'image')

  // 2. 图片加载失败标记后立即退回格线
  const themeLightUrl = (pack.light as ThemePack['light'] & { backgroundUrl?: string }).backgroundUrl!
  markBackgroundUrlFailed(themeLightUrl)
  assert.equal(attributes.has('data-bg'), false)

  // 3. own 背景：用户未覆盖 background.kind 时跟随 siteBackgroundUrl；用户设为 own 时优先 userBackgroundUrl
  setSiteAppearance({ background: { kind: 'own', sheet: 95, fit: 'cover' } })
  setUserAppearance('u1', { style: 'genkou' })
  assert.equal(attributes.get('data-bg'), 'image')
  assert.match(inlineVars.get('--bg-image') ?? '', /\/api\/rr\/v1\/appearance\/site-background\?/)

  setUserAppearance('u1', { style: 'genkou', background: { kind: 'own', sheet: 91, fit: 'cover' } })
  assert.match(inlineVars.get('--bg-image') ?? '', /\/api\/rr\/v1\/appearance\/background\?/)
})

test('主题建议值带出、离开只撤未改项与最小保存补丁', () => {
  const pack = makeSamplePack('old-bookshop')
  const themes = new Map<string, ThemePack>([
    ['genkou', BUILTIN_THEMES.genkou],
    ['plain', BUILTIN_THEMES.plain],
    ['slate', BUILTIN_THEMES.slate],
    [pack.id, pack],
  ])
  const base = { ...FACTORY_APPEARANCE }

  // 1. 选旧书店：带出 button='thin'、density='tight'、background.kind='theme'
  const step1 = applyStyleSelectionWithSuggestions(base, base, pack.id, themes)
  assert.equal(step1.style, 'old-bookshop')
  assert.equal(step1.button, 'thin')
  assert.equal(step1.density, 'tight')
  assert.equal(step1.background.kind, 'theme')

  // 2. 用户手动把 button 改为 'round'，其余两项保持包建议值；再切到 plain，只撤 density 和 background，保留 button='round'
  const step2 = { ...step1, button: 'round' as const }
  const step3 = applyStyleSelectionWithSuggestions(step2, base, 'plain', themes)
  assert.equal(step3.style, 'plain')
  assert.equal(step3.button, 'round')
  assert.equal(step3.density, 'std')
  assert.equal(step3.background.kind, 'grid')

  // 3. 最小补丁：只存相对全站基准改动过的字段
  const patch = buildMinimalAppearancePatch(
    { style: 'plain', button: 'round', density: 'std', background: { kind: 'grid', sheet: 94, fit: 'cover' } },
    base,
    {},
  )
  assert.deepEqual(patch, { style: 'plain', button: 'round' })
})
