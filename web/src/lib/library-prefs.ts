// 个人书库顺序 / 固定 / 「先看哪一页」的纯函数（不依赖 Vue，供单测）。
// webui.libraries 的格式与上游 Komga 一致：{ [libraryId]: { order?: number, unpinned?: boolean } }。

export interface LibraryPref { order?: number; unpinned?: boolean }
export type LibraryPrefs = Record<string, LibraryPref>
export type Landing = 'wall' | 'books'
export type LandingPrefs = Record<string, Landing>

export const landings: readonly Landing[] = ['wall', 'books']

function parseObject(raw: string | undefined): Record<string, unknown> {
  if (!raw) return {}
  try {
    const value = JSON.parse(raw)
    return value && typeof value === 'object' && !Array.isArray(value) ? value : {}
  } catch {
    return {}
  }
}

export function parseLibraryPrefs(raw: string | undefined): LibraryPrefs {
  const prefs: LibraryPrefs = {}
  for (const [id, entry] of Object.entries(parseObject(raw))) {
    if (!entry || typeof entry !== 'object') continue
    const { order, unpinned } = entry as Record<string, unknown>
    prefs[id] = {
      ...(typeof order === 'number' && Number.isFinite(order) ? { order } : {}),
      ...(typeof unpinned === 'boolean' ? { unpinned } : {}),
    }
  }
  return prefs
}

export function parseLandingPrefs(raw: string | undefined): LandingPrefs {
  const prefs: LandingPrefs = {}
  for (const [id, value] of Object.entries(parseObject(raw))) {
    if (landings.includes(value as Landing)) prefs[id] = value as Landing
  }
  return prefs
}

/** 有 order 的按 order 排在前面，没有的保持服务器原顺序跟在后面。 */
export function orderLibraries<T extends { id: string }>(libraries: readonly T[], prefs: LibraryPrefs): T[] {
  return libraries
    .map((library, index) => ({ library, index, order: prefs[library.id]?.order }))
    .sort((a, b) => {
      if (a.order !== undefined && b.order !== undefined) return a.order - b.order || a.index - b.index
      if (a.order !== undefined) return -1
      if (b.order !== undefined) return 1
      return a.index - b.index
    })
    .map(entry => entry.library)
}

export function pinnedLibraries<T extends { id: string }>(libraries: readonly T[], prefs: LibraryPrefs): T[] {
  return orderLibraries(libraries, prefs).filter(library => !prefs[library.id]?.unpinned)
}

/** 按当前顺序写回 order，保留已有未知字段之外的 unpinned。 */
export function encodeLibraryPrefs(ids: readonly string[], unpinned: ReadonlySet<string>): LibraryPrefs {
  return Object.fromEntries(ids.map((id, order) => [id, unpinned.has(id) ? { order, unpinned: true } : { order }]))
}

export function moveItem<T>(items: readonly T[], from: number, to: number): T[] {
  const next = [...items]
  if (from < 0 || from >= next.length) return next
  const target = Math.max(0, Math.min(next.length - 1, to))
  const [item] = next.splice(from, 1)
  next.splice(target, 0, item)
  return next
}

export function landingRoute(id: string, landing: Landing | undefined) {
  return landing === 'books'
    ? { name: 'library-books', params: { id } }
    : { name: 'library', params: { id } }
}
