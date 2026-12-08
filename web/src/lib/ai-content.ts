/**
 * AI 生成内容识别：标题中的括号标注 + 精确标签。
 * 服务端 contains/doesNotContain 为大小写不敏感（containsIgnoreCase），无需大小写变体。
 * 只匹配括号标注，「AI汉化」「AI翻译」等不在清单内，不会误伤；作者名是独立字段，不参与匹配。
 */
const AI_TITLE_BRACKETS = ['[', '(', '（', '【']
const AI_TITLE_KEYWORDS = ['AI生成', 'AI绘画', 'AI Generated', 'AI-generated']

export const AI_TITLE_MARKERS: string[] = AI_TITLE_KEYWORDS.flatMap((keyword) =>
  AI_TITLE_BRACKETS.map((bracket) => bracket + keyword),
)

export const AI_TAGS = ['AI生成', 'AI Generated']

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

// 与服务端条件同一套模式，用于客户端角标展示
const AI_TITLE_REGEX = new RegExp(AI_TITLE_MARKERS.map(escapeRegExp).join('|'), 'i')

/**
 * 三态筛选条件：
 * - `e`（排除）：allOf 全部否定条件
 * - `i`（仅看）：anyOf 全部肯定条件（即排除条件的取反）
 * - 其他（全部）：不加条件
 */
type AiCondition =
  | { title: { operator: 'contains' | 'doesNotContain'; value: string } }
  | { tag: { operator: 'is' | 'isNot'; value: string } }

export function aiContentCondition(filter: { i: string }): { allOf?: AiCondition[]; anyOf?: AiCondition[] } | null {
  if (filter.i === 'e')
    return {
      allOf: [
        ...AI_TITLE_MARKERS.map<AiCondition>((marker) => ({
          title: { operator: 'doesNotContain', value: marker },
        })),
        ...AI_TAGS.map<AiCondition>((tag) => ({ tag: { operator: 'isNot', value: tag } })),
      ],
    }
  if (filter.i === 'i')
    return {
      anyOf: [
        ...AI_TITLE_MARKERS.map<AiCondition>((marker) => ({
          title: { operator: 'contains', value: marker },
        })),
        ...AI_TAGS.map<AiCondition>((tag) => ({ tag: { operator: 'is', value: tag } })),
      ],
    }
  return null
}

/**
 * 客户端角标判定：书名 metadata.title 与文件名 name 都查括号标注，标签按精确匹配。
 */
export function isAiContentBook(book: { name: string; metadata: { title: string; tags: string[] } }): boolean {
  return (
    AI_TITLE_REGEX.test(book.metadata.title) ||
    AI_TITLE_REGEX.test(book.name) ||
    book.metadata.tags.some((tag) => AI_TAGS.includes(tag))
  )
}
