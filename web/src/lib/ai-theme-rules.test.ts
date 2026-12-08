import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'
import {
  BUILTIN_THEME_IDS,
  BUTTON_PRESETS,
  CONTRAST_RULES,
  DENSITY_PRESETS,
  HEADING_FONTS,
  SHADOW_STYLES,
  THEME_COLOR_KEYS,
  validateThemePack,
} from './appearance.ts'
import {
  buildAiErrorPrompt,
  buildAiRulesPrompt,
  normalizeAiStyleWant,
} from './ai-theme-rules.ts'
import { copyText } from './clipboard.ts'

const srcDir = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const rulesPath = join(srcDir, 'themes', 'ai-theme-rules.txt')

test('ai-theme-rules.txt 存在且内嵌示例通过前端主题包校验', () => {
  const rulesText = readFileSync(rulesPath, 'utf8')
  const marker = '【能直接导入的例子】'
  const idx = rulesText.indexOf(marker)
  assert.ok(idx >= 0, '缺少【能直接导入的例子】段落')
  const jsonStart = rulesText.indexOf('{', idx)
  assert.ok(jsonStart >= 0, '未找到示例 JSON 起始大括号')
  const example = JSON.parse(rulesText.slice(jsonStart))
  const res = validateThemePack(example)
  assert.equal(res.ok, true, res.ok ? '' : res.errors.join('; '))
})

test('ai-theme-rules.txt 里的 13 个颜色键、对比度下限、保留 id 与枚举和代码常量一致', () => {
  const rulesText = readFileSync(rulesPath, 'utf8')

  // 13 个颜色键
  const colorSection = rulesText.slice(
    rulesText.indexOf('【13 个颜色】'),
    rulesText.indexOf('【对比度'),
  )
  for (const key of THEME_COLOR_KEYS) {
    assert.ok(
      new RegExp(`(?:^|[\\s；;])${key}\\b`).test(colorSection),
      `13 个颜色段缺少 ${key}`,
    )
  }

  // 保留 id（与 BUILTIN_THEME_IDS 一致）
  const idLine = rulesText.split('\n').find(line => line.startsWith('- id：'))
  assert.ok(idLine, '缺少 - id：说明行')
  for (const builtinId of BUILTIN_THEME_IDS) {
    assert.ok(idLine.includes(builtinId), `id 说明缺少保留内置 id: ${builtinId}`)
  }

  // 枚举与 appearance.ts 常量一致
  for (const preset of SHADOW_STYLES) {
    assert.ok(rulesText.includes(`"${preset}"`), `缺少 shadow 枚举 "${preset}"`)
  }
  for (const font of HEADING_FONTS) {
    assert.ok(rulesText.includes(`"${font}"`), `缺少 headingFont 枚举 "${font}"`)
  }
  for (const btn of BUTTON_PRESETS) {
    assert.ok(rulesText.includes(`"${btn}"`), `缺少 button 枚举 "${btn}"`)
  }
  for (const density of DENSITY_PRESETS) {
    assert.ok(rulesText.includes(`"${density}"`), `缺少 density 枚举 "${density}"`)
  }

  // 对比度下限与 CONTRAST_RULES 一致
  const contrastSection = rulesText.slice(
    rulesText.indexOf('【对比度'),
    rulesText.indexOf('【能直接导入的例子】'),
  )
  for (const rule of CONTRAST_RULES) {
    for (const fg of rule.fgs) {
      for (const bg of rule.bgs) {
        const matched = contrastSection.split('\n').some(line =>
          line.includes(fg) && line.includes(bg) && line.includes(String(rule.min)),
        )
        assert.ok(matched, `对比度段未写明 ${fg} 对 ${bg} >= ${rule.min}`)
      }
    }
  }
})

test('normalizeAiStyleWant 与 prompt 拼接函数正确处理空格、换行、长度上限与报错列表', () => {
  assert.equal(normalizeAiStyleWant('  深海蓝\n\r安静 \t 圆一点  '), '深海蓝 安静 圆一点')
  const longInput = '字'.repeat(120)
  assert.equal(Array.from(normalizeAiStyleWant(longInput)).length, 100)

  const withWant = buildAiRulesPrompt('RULES', '  复古\n暖色  ')
  assert.equal(withWant, 'RULES\n\n我想要的风格：复古 暖色')

  const emptyWant = buildAiRulesPrompt('RULES', '   \n\t  ')
  assert.equal(emptyWant, 'RULES\n\n我想要的风格：（在这里写，比如「深海蓝、安静」）')

  const errPrompt = buildAiErrorPrompt(['问题一', '问题二'])
  assert.equal(
    errPrompt,
    '你给的主题包没有通过检查，请改正下面的问题，只输出改好的完整 JSON：\n- 问题一\n- 问题二',
  )
})

test('copyText 支持安全上下文、非安全上下文 execCommand 与全失败回退且清理节点', async () => {
  const prevWindow = (globalThis as { window?: unknown }).window
  const prevNavigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator')
  const prevDocument = (globalThis as { document?: unknown }).document

  try {
    // 1. 安全上下文走 navigator.clipboard.writeText
    let copiedViaClipboard = ''
    Object.defineProperty(globalThis, 'navigator', {
      configurable: true,
      value: {
        clipboard: {
          writeText: async (text: string) => {
            copiedViaClipboard = text
          },
        },
      },
    })
    ;(globalThis as { window?: unknown }).window = { isSecureContext: true }
    assert.equal(await copyText('hello-secure'), true)
    assert.equal(copiedViaClipboard, 'hello-secure')

    // 2. 非安全上下文走临时 textarea + execCommand，且挂在最近的 dialog 并清理
    const appended: unknown[] = []
    const removed: unknown[] = []
    let execCommandCalled = false
    let activeFocused = false
    const fakeTextarea = {
      value: '',
      style: { cssText: '' },
      setAttribute() {},
      focus() {},
      select() {},
      setSelectionRange() {},
      remove() {
        removed.push(this)
      },
    }
    const fakeDialog = {
      append(node: unknown) {
        appended.push(node)
      },
    }
    const fakeAnchor = {
      closest(selector: string) {
        return selector === 'dialog' ? fakeDialog : null
      },
    } as unknown as HTMLElement

    ;(globalThis as { window?: unknown }).window = { isSecureContext: false }
    ;(globalThis as { document?: unknown }).document = {
      activeElement: {
        focus() {
          activeFocused = true
        },
      },
      body: {
        append() {
          throw new Error('不应挂到 body')
        },
      },
      createElement(tag: string) {
        assert.equal(tag, 'textarea')
        return fakeTextarea
      },
      execCommand(cmd: string) {
        assert.equal(cmd, 'copy')
        execCommandCalled = true
        return true
      },
    }
    assert.equal(await copyText('hello-http', fakeAnchor), true)
    assert.equal(execCommandCalled, true)
    assert.equal(appended.length, 1)
    assert.equal(removed.length, 1)
    assert.equal(fakeTextarea.value, 'hello-http')
    assert.equal(activeFocused, true)

    // 3. 两者都失败返回 false 且仍清理临时节点
    ;(globalThis as { window?: unknown }).window = { isSecureContext: true }
    Object.defineProperty(globalThis, 'navigator', {
      configurable: true,
      value: {
        clipboard: {
          writeText: async () => {
            throw new Error('denied')
          },
        },
      },
    })
    ;(globalThis as { document?: unknown }).document = {
      activeElement: null,
      body: {
        append(node: unknown) {
          appended.push(node)
        },
      },
      createElement() {
        return fakeTextarea
      },
      execCommand() {
        return false
      },
    }
    assert.equal(await copyText('fail-all'), false)
    assert.equal(removed.length, 2)
  } finally {
    if (prevWindow === undefined) delete (globalThis as { window?: unknown }).window
    else (globalThis as { window?: unknown }).window = prevWindow
    if (prevNavigator) Object.defineProperty(globalThis, 'navigator', prevNavigator)
    if (prevDocument === undefined) delete (globalThis as { document?: unknown }).document
    else (globalThis as { document?: unknown }).document = prevDocument
  }
})
