import { fetchEpubResourceText } from '../api/epub'
import { normalizeResourceHref, type RawWebPubManifest } from './epub'

function writingModeRules(css: string): CSSStyleRule[] {
  const sheet = new CSSStyleSheet()
  sheet.replaceSync(css.replace(/-(?:epub|webkit)-writing-mode\s*:/gi, 'writing-mode:'))
  function matchingRules(rules: CSSRuleList): CSSStyleRule[] {
    return Array.from(rules).flatMap(rule => {
      if (rule instanceof CSSStyleRule) return rule.style.writingMode ? [rule] : []
      if (rule instanceof CSSMediaRule && !matchMedia(rule.conditionText).matches) return []
      if (rule instanceof CSSSupportsRule && !CSS.supports(rule.conditionText)) return []
      return rule instanceof CSSGroupingRule ? matchingRules(rule.cssRules) : []
    })
  }
  return matchingRules(sheet.cssRules)
}

function declaredWritingMode(doc: Document, rules: CSSStyleRule[]) {
  const paragraph = [...doc.querySelectorAll('p')].find(node => node.textContent?.trim())
  const lastFirst = [...rules].reverse()
  for (let node: HTMLElement | null = paragraph ?? doc.body; node; node = node.parentElement) {
    const inline = node.getAttribute('style')
    const style = inline ? writingModeRules('p {' + inline + '}')[0]?.style.writingMode : undefined
    if (style) return style
    const rule = lastFirst.find(rule => node?.matches(rule.selectorText))
    if (rule) return rule.style.writingMode
  }
}

// Inspect publisher styles before choosing the Readium layout. Front matter can be image-only.
export async function hasVerticalEpubLayout(id: string, manifest: RawWebPubManifest, signal: AbortSignal) {
  const base = new URL('/api/v1/books/' + encodeURIComponent(id) + '/resource/', location.origin)
  const stylesheets = new Map<string, Promise<string>>()
  const spine = manifest.readingOrder.filter(link => link.href && (!link.type || /(?:xhtml|html)/i.test(link.type)))
  for (const { href } of spine.slice(0, 3)) {
    if (!href || signal.aborted) break
    const path = normalizeResourceHref(href, id).split(/[?#]/)[0]
    const xhtml = await fetchEpubResourceText(id, path, signal).catch(() => '')
    if (!xhtml || signal.aborted) continue
    const doc = new DOMParser().parseFromString(xhtml, 'text/html')
    if (!doc.body.textContent?.trim()) continue
    const styles = await Promise.all([...doc.querySelectorAll<HTMLLinkElement | HTMLStyleElement>('style, link[rel~="stylesheet"][href]')]
      .map(node => {
        if (node.media && !matchMedia(node.media).matches) return ''
        const relative = node.getAttribute('href')
        if (!relative) return node.textContent ?? ''
        let url: URL
        try { url = new URL(relative, new URL(path, base)) } catch { return '' }
        if (url.origin !== base.origin || !url.pathname.startsWith(base.pathname)) return ''
        const cssPath = url.pathname.slice(base.pathname.length)
        if (!stylesheets.has(cssPath)) {
          stylesheets.set(cssPath, fetchEpubResourceText(id, cssPath, signal).catch(() => ''))
        }
        return stylesheets.get(cssPath)
      }))
    const mode = declaredWritingMode(doc, styles.flatMap(css => css ? writingModeRules(css) : []))
    if (mode) return /^vertical-(rl|lr)$/.test(mode)
  }
  return false
}
