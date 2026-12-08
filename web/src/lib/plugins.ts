export type PermissionRow = {
  key: string
  added: boolean
}

export function markNewPermissions(keys: readonly string[], widened: readonly string[]): PermissionRow[] {
  const added = new Set(widened.map(key => key.replace(/^(memoryMb|callSecs|requests) \d+ -> \d+$/, '$1')))
  return keys.map(key => ({ key, added: added.has(key) }))
}

export type SourceChapter = {
  id: string
  title: string
  group: string | null
  published: number | null
}

export type ChapterGroup<T extends SourceChapter = SourceChapter> = {
  label: string | null
  chapters: T[]
}

export function groupSourceChapters<T extends SourceChapter>(chapters: readonly T[], order: 'newest' | 'oldest'): ChapterGroup<T>[] {
  const groups = new Map<string | null, T[]>()
  for (const chapter of chapters) {
    const label = chapter.group || null
    const group = groups.get(label)
    if (group) group.push(chapter)
    else groups.set(label, [chapter])
  }
  const ungrouped = groups.get(null)
  groups.delete(null)
  if (ungrouped) groups.set(null, ungrouped)
  return Array.from(groups, ([label, entries]) => ({
    label,
    chapters: entries.sort((a, b) => {
      if (a.published === null) return b.published === null ? 0 : 1
      if (b.published === null) return -1
      return (a.published - b.published) * (order === 'oldest' ? 1 : -1)
    }),
  }))
}

export type SourceFailure = {
  kind: 'login-required' | 'network' | 'timeout' | 'busy' | 'empty' | 'other'
  retryAfterSeconds?: number
}

export type SourceResult =
  | { status: 200; itemCount: number }
  | { status: number; code: string; retryAfter?: string }

export function classifySourceResult(result: SourceResult): SourceFailure | null {
  if ('itemCount' in result) return result.itemCount === 0 ? { kind: 'empty' } : null
  if (result.status === 429) {
    const raw = result.retryAfter
    const seconds = raw && /^\d+$/.test(raw) ? Number(raw) : raw ? Math.ceil((Date.parse(raw) - Date.now()) / 1000) : 0
    return seconds > 0 && Number.isFinite(seconds) ? { kind: 'busy', retryAfterSeconds: seconds } : { kind: 'busy' }
  }
  if (result.code === 'login-required') return { kind: 'login-required' }
  if (result.code === 'network' || result.status === 0) return { kind: 'network' }
  if (result.code === 'timeout') return { kind: 'timeout' }
  return { kind: 'other' }
}
