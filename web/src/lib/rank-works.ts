import type { BookRating } from '../api/ext'

type Ratings = Record<string, BookRating>

export type RankBook = {
  id: string
  name: string
  created: Date | string
  metadata: { title: string; tags: string[] }
  readProgress: { completed: boolean; page: number; readDate: Date | string } | null
}
export type RatingField = 'eh' | 'dl' | 'dl_count'
export type RatingGroup = { key: string; ids: string[]; rating: BookRating }
export type RankWork<T extends RankBook> = { key: string; book: T; books: T[]; rating: BookRating }

const NUMBERS = ['eh', 'eh_fav', 'dl', 'dl_count'] as const
const rootsCache = new WeakMap<Ratings, Map<string, string>>()

/** 作品标题键和 DLsite 作品键都能连接不同版本。 */
function workRoots(ratings: Ratings) {
  const cached = rootsCache.get(ratings)
  if (cached) return cached
  const parent = new Map<string, string>()
  const find = (key: string): string => {
    let root = key
    while (parent.has(root) && parent.get(root) !== root) root = parent.get(root)!
    parent.set(key, root)
    return root
  }
  const join = (a: string, b: string) => {
    const ra = find(a), rb = find(b)
    if (ra === rb) return
    // 有作品键时用作品键分组，只有无键的书才用书 ID。
    const first = (ra.startsWith('b:') ? 1 : 0) - (rb.startsWith('b:') ? 1 : 0) || (ra < rb ? -1 : 1)
    if (first < 0) parent.set(rb, ra)
    else parent.set(ra, rb)
  }
  for (const [id, value] of Object.entries(ratings)) {
    const keys = [value?.w?.trim(), value?.w2?.trim()].filter((key): key is string => !!key)
    join(`b:${id}`, keys[0] ?? `b:${id}`)
    for (const key of keys) join(keys[0]!, key)
  }
  const roots = new Map<string, string>()
  for (const id of Object.keys(ratings)) roots.set(id, find(`b:${id}`))
  rootsCache.set(ratings, roots)
  return roots
}

export const workKey = (id: string, ratings: Ratings) => workRoots(ratings).get(id) ?? `b:${id}`
const time = (value: Date | string | undefined) => value ? new Date(value).getTime() || 0 : 0

/** 同作品的评分和销量取各版本的最大值。 */
function mergeRating(target: BookRating, value: BookRating = {}) {
  for (const field of NUMBERS) {
    if (value[field] != null) target[field] = Math.max(target[field] ?? value[field], value[field])
  }
}

export function ratingGroups(ratings: Ratings, eligible?: ReadonlySet<string>): RatingGroup[] {
  const groups = new Map<string, RatingGroup>()
  for (const [id, value] of Object.entries(ratings)) {
    if (eligible && !eligible.has(id)) continue
    const key = workKey(id, ratings)
    const group = groups.get(key) ?? { key, ids: [], rating: {} }
    group.ids.push(id)
    mergeRating(group.rating, value)
    groups.set(key, group)
  }
  return [...groups.values()]
}

export function sortedRatingGroups(ratings: Ratings, field: RatingField, asc = false, eligible?: ReadonlySet<string>) {
  return ratingGroups(ratings, eligible).filter((group) => group.rating[field] != null).sort((a, b) =>
    (asc ? 1 : -1) * (a.rating[field]! - b.rating[field]!) ||
    (b.rating.dl_count ?? 0) - (a.rating.dl_count ?? 0) || a.key.localeCompare(b.key),
  )
}

const languageText = (book: RankBook) => `${book.name} ${book.metadata.title} ${book.metadata.tags.join(' ')}`
export const isChinese = (book: RankBook) => /chinese|中国翻[訳译]|汉化|漢化|中文|中[文國国]翻[译譯訳]|简体|繁体/i.test(languageText(book))
export const hasRead = (book: RankBook) => !!book.readProgress && (book.readProgress.completed || book.readProgress.page > 0)
const inProgress = (book: RankBook) => hasRead(book) && !book.readProgress!.completed

export function toRankWork<T extends RankBook>(key: string, books: T[], ratings: Ratings): RankWork<T> | undefined {
  const unique = [...new Map(books.map((book) => [book.id, book])).values()]
  if (!unique.length) return undefined
  const ordered = unique.sort((a, b) => Number(inProgress(b)) - Number(inProgress(a)) ||
    Number(isChinese(b)) - Number(isChinese(a)) || time(b.created) - time(a.created) || a.id.localeCompare(b.id))
  const rating: BookRating = {}
  for (const book of ordered) mergeRating(rating, ratings[book.id])
  return { key, book: ordered[0]!, books: ordered, rating }
}

export function groupRankBooks<T extends RankBook>(books: T[], ratings: Ratings): RankWork<T>[] {
  const grouped = new Map<string, T[]>()
  for (const book of books) {
    const key = workKey(book.id, ratings)
    const members = grouped.get(key) ?? []
    members.push(book)
    grouped.set(key, members)
  }
  return [...grouped].map(([key, members]) => toRankWork(key, members, ratings)!)
}

export function lastReadTime(work: RankWork<RankBook>) {
  return work.books.reduce((latest, book) => book.readProgress?.completed
    ? Math.max(latest, time(book.readProgress.readDate))
    : latest, 0)
}
