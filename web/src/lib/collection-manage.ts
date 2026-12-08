export function reorderList<T>(items: readonly T[], fromIndex: number, toIndex: number): T[] {
  if (
    fromIndex < 0
    || toIndex < 0
    || fromIndex >= items.length
    || toIndex >= items.length
    || fromIndex === toIndex
  ) {
    return [...items]
  }
  const next = [...items]
  const [moved] = next.splice(fromIndex, 1)
  next.splice(toIndex, 0, moved)
  return next
}

export function mergeUniqueIds(existing: readonly string[], additions: readonly string[]): string[] {
  const seen = new Set(existing)
  const merged = [...existing]
  for (const id of additions) {
    if (!id || seen.has(id)) continue
    seen.add(id)
    merged.push(id)
  }
  return merged
}

export function isDuplicateCollectionName(
  candidate: string,
  collections: readonly { id: string; name: string }[],
  selfId?: string,
): boolean {
  const normalized = candidate.trim().toLowerCase()
  if (!normalized) return false
  return collections.some(
    item => item.id !== selfId && item.name.trim().toLowerCase() === normalized,
  )
}
