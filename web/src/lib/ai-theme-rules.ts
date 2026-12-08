const MAX_AI_STYLE_CHARS = 100

/** 清理「想要的风格」输入：压缩换行为空格、去首尾空白并按码点截断至 100 字。 */
export function normalizeAiStyleWant(raw: string): string {
  const collapsed = raw.replace(/[\r\n\t]+/g, ' ').replace(/\s{2,}/g, ' ').trim()
  const chars = Array.from(collapsed)
  return chars.length > MAX_AI_STYLE_CHARS ? chars.slice(0, MAX_AI_STYLE_CHARS).join('').trim() : collapsed
}

export function buildAiRulesPrompt(rulesText: string, wantRaw: string): string {
  const want = normalizeAiStyleWant(wantRaw)
  const suffix = want || '（在这里写，比如「深海蓝、安静」）'
  return `${rulesText}\n\n我想要的风格：${suffix}`
}

export function buildAiErrorPrompt(items: readonly string[]): string {
  return `你给的主题包没有通过检查，请改正下面的问题，只输出改好的完整 JSON：\n- ${items.join('\n- ')}`
}
