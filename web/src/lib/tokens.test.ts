import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import { dirname, join, relative, resolve } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

const srcDir = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const tokensPath = join(srcDir, 'styles/tokens.css')

const READER_FILES = new Set([
  'styles/reader.css',
  'styles/epub-reader.css',
  'styles/novel-reader.css',
  'pages/Reader.vue',
  'pages/ReaderEpub.vue',
  'pages/NovelReader.vue',
  'components/reader/ReaderChrome.vue',
  'components/reader/ReaderHelpDialog.vue',
  'components/reader/ReaderImage.vue',
  'components/reader/ReaderPanel.vue',
  'components/reader/EpubDrawer.vue',
  'components/reader/EpubSelectionBar.vue',
  'components/reader/EpubTocTree.vue',
  'components/reader/EpubTypographyPane.vue',
  'components/novel/NovelReaderDrawer.vue',
])

const ALLOWED_PRESET_PROPS = new Set([
  '--btn-w',
  '--btn-radius',
  '--gap',
  '--row-y',
  '--poster-min',
  'min-height',
])

const M9_TOKENS = ['--btn-w', '--btn-radius', '--gap', '--row-y', '--poster-min'] as const

interface CssRule {
  selector: string
  atContext: string[]
  declarations: Array<{ prop: string; value: string }>
}

function stripCssComments(css: string): string {
  return css.replace(/\/\*[\s\S]*?\*\//g, '')
}

function parseCssRules(rawCss: string): CssRule[] {
  const css = stripCssComments(rawCss)
  const rules: CssRule[] = []

  function walk(block: string, atContext: string[], parentSelector: string) {
    let i = 0
    const len = block.length
    while (i < len) {
      while (i < len && /[\s;]/.test(block[i])) i++
      if (i >= len) break

      // 读取到下一个 '{' 或 ';'（处理引号与括号）
      let headerStart = i
      let inQuote: string | null = null
      let parenDepth = 0
      let found: '{' | ';' | null = null
      while (i < len) {
        const ch = block[i]
        if (inQuote) {
          if (ch === '\\') {
            i += 2
            continue
          }
          if (ch === inQuote) inQuote = null
          i++
          continue
        }
        if (ch === '"' || ch === "'") {
          inQuote = ch
          i++
          continue
        }
        if (ch === '(') parenDepth++
        else if (ch === ')' && parenDepth > 0) parenDepth--
        else if (parenDepth === 0) {
          if (ch === '{') {
            found = '{'
            break
          }
          if (ch === ';') {
            found = ';'
            break
          }
        }
        i++
      }

      const header = block.slice(headerStart, i).trim()
      if (!found) break
      if (found === ';') {
        // 顶层无 {} 的 at-rule（如 @import）
        i++
        continue
      }

      // 匹配 '{' 对应的 '}'
      i++
      const bodyStart = i
      let braceDepth = 1
      inQuote = null
      while (i < len && braceDepth > 0) {
        const ch = block[i]
        if (inQuote) {
          if (ch === '\\') {
            i += 2
            continue
          }
          if (ch === inQuote) inQuote = null
          i++
          continue
        }
        if (ch === '"' || ch === "'") {
          inQuote = ch
          i++
          continue
        }
        if (ch === '{') braceDepth++
        else if (ch === '}') braceDepth--
        i++
      }
      const body = block.slice(bodyStart, i - 1)

      if (header.startsWith('@')) {
        walk(body, [...atContext, header], parentSelector)
      } else {
        const selector = parentSelector ? `${parentSelector} ${header}` : header
        const decls: Array<{ prop: string; value: string }> = []
        // 提取当前层级的直接声明（忽略子嵌套块），同时递归处理子嵌套
        let j = 0
        let declStart = 0
        let q: string | null = null
        let pDepth = 0
        while (j < body.length) {
          const ch = body[j]
          if (q) {
            if (ch === '\\') {
              j += 2
              continue
            }
            if (ch === q) q = null
            j++
            continue
          }
          if (ch === '"' || ch === "'") {
            q = ch
            j++
            continue
          }
          if (ch === '(') pDepth++
          else if (ch === ')' && pDepth > 0) pDepth--
          else if (pDepth === 0) {
            if (ch === ';') {
              const part = body.slice(declStart, j).trim()
              const colon = part.indexOf(':')
              if (colon > 0) {
                decls.push({
                  prop: part.slice(0, colon).trim().toLowerCase(),
                  value: part.slice(colon + 1).trim(),
                })
              }
              declStart = j + 1
            } else if (ch === '{') {
              const subSelector = body.slice(declStart, j).trim()
              let subDepth = 1
              let k = j + 1
              let sq: string | null = null
              while (k < body.length && subDepth > 0) {
                const sc = body[k]
                if (sq) {
                  if (sc === '\\') {
                    k += 2
                    continue
                  }
                  if (sc === sq) sq = null
                  k++
                  continue
                }
                if (sc === '"' || sc === "'") {
                  sq = sc
                  k++
                  continue
                }
                if (sc === '{') subDepth++
                else if (sc === '}') subDepth--
                k++
              }
              const subBody = body.slice(j + 1, k - 1)
              if (subSelector.startsWith('@')) {
                walk(subBody, [...atContext, subSelector], selector)
              } else {
                walk(`${subSelector} { ${subBody} }`, atContext, selector)
              }
              j = k
              declStart = k
              continue
            }
          }
          j++
        }
        const tail = body.slice(declStart).trim()
        if (tail) {
          const colon = tail.indexOf(':')
          if (colon > 0) {
            decls.push({
              prop: tail.slice(0, colon).trim().toLowerCase(),
              value: tail.slice(colon + 1).trim(),
            })
          }
        }
        if (decls.length > 0) {
          rules.push({ selector, atContext, declarations: decls })
        }
      }
    }
  }

  walk(css, [], '')
  return rules
}

function collectStyleFiles(dir: string): string[] {
  const out: string[] = []
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name)
    if (entry.isDirectory()) {
      out.push(...collectStyleFiles(full))
    } else if (entry.name.endsWith('.css') || entry.name.endsWith('.vue')) {
      out.push(full)
    }
  }
  return out.sort()
}

function extractCssFromFile(fullPath: string): string {
  const text = readFileSync(fullPath, 'utf8')
  if (fullPath.endsWith('.css')) return text
  const blocks: string[] = []
  const re = /<style\b[^>]*>([\s\S]*?)<\/style>/g
  let m: RegExpExecArray | null
  while ((m = re.exec(text)) !== null) {
    blocks.push(m[1])
  }
  return blocks.join('\n')
}

function normalizeAttrSelector(sel: string): string {
  return sel.replace(/\s+/g, ' ').replace(/'/g, '"').trim()
}

test('tokens.css 定义了 M9-1 五个变量、精确缺省值与预设覆盖规则', () => {
  const rules = parseCssRules(readFileSync(tokensPath, 'utf8'))

  const rootDecls = new Map<string, string>()
  for (const r of rules) {
    if (r.atContext.length === 0 && r.selector.split(',').some(s => s.trim() === ':root')) {
      for (const d of r.declarations) rootDecls.set(d.prop, d.value)
    }
  }

  assert.equal(rootDecls.get('--btn-w'), '2px')
  assert.equal(rootDecls.get('--btn-radius'), '0px')
  assert.equal(rootDecls.get('--gap'), '16px')
  assert.equal(rootDecls.get('--row-y'), '16px')
  assert.equal(rootDecls.get('--poster-min'), '108px')

  // 原有基础令牌不可改动
  assert.equal(rootDecls.get('--radius'), '0px')
  assert.equal(rootDecls.get('--ink-w'), '3px')
  assert.equal(rootDecls.get('--ink-w-thin'), '2px')

  const findPreset = (sel: string) => {
    const map = new Map<string, string>()
    for (const r of rules) {
      if (r.atContext.length === 0 && normalizeAttrSelector(r.selector) === sel) {
        for (const d of r.declarations) map.set(d.prop, d.value)
      }
    }
    return map
  }

  assert.deepEqual(Object.fromEntries(findPreset('[data-button="thin"]')), { '--btn-w': '1px' })
  assert.deepEqual(Object.fromEntries(findPreset('[data-button="round"]')), {
    '--btn-w': '1px',
    '--btn-radius': '8px',
  })
  assert.deepEqual(Object.fromEntries(findPreset('[data-density="tight"]')), {
    '--gap': '10px',
    '--row-y': '10px',
    '--poster-min': '92px',
  })
  assert.deepEqual(Object.fromEntries(findPreset('[data-density="loose"]')), {
    '--gap': '22px',
    '--row-y': '22px',
    '--poster-min': '132px',
  })
})

test('[data-button] 与 [data-density] 规则只修改 5 个变量与按钮 min-height，且触屏保障 44px', () => {
  const files = collectStyleFiles(srcDir)
  let hasCoarseTight44 = false
  const usedTokens = new Set<string>()

  for (const file of files) {
    const rel = relative(srcDir, file).replace(/\\/g, '/')
    if (READER_FILES.has(rel)) continue
    const css = extractCssFromFile(file)
    if (!css) continue

    for (const tok of M9_TOKENS) {
      if (css.includes(`var(${tok})`)) usedTokens.add(tok)
    }

    const rules = parseCssRules(css)
    for (const r of rules) {
      if (!/\[data-(button|density)/.test(r.selector)) continue
      for (const d of r.declarations) {
        assert.ok(
          ALLOWED_PRESET_PROPS.has(d.prop),
          `${rel} 中选择器 "${r.selector}" 不允许声明 "${d.prop}: ${d.value}"`,
        )
      }
      if (
        r.atContext.some(a => /@media\s*\(\s*pointer\s*:\s*coarse\s*\)/.test(a)) &&
        r.selector.includes('[data-density') &&
        r.selector.includes('tight') &&
        r.declarations.some(d => d.prop === 'min-height' && d.value === '44px')
      ) {
        hasCoarseTight44 = true
      }
    }
  }

  for (const tok of M9_TOKENS) {
    assert.ok(usedTokens.has(tok), `全站样式未引用 var(${tok})`)
  }
  assert.ok(hasCoarseTight44, '缺少 @media (pointer: coarse) 下 [data-density="tight"] 的 min-height: 44px 规则')
})

test('三个阅读器样式与页面未引用 M9-1 的 5 个变量或 data-button/data-density', () => {
  for (const rel of READER_FILES) {
    const full = join(srcDir, rel)
    const content = readFileSync(full, 'utf8')
    for (const forbidden of [...M9_TOKENS, 'data-button', 'data-density']) {
      assert.ok(
        !content.includes(forbidden),
        `阅读器文件 ${rel} 不得引用 "${forbidden}"`,
      )
    }
  }
})
