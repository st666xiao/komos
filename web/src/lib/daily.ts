const dayInMilliseconds = 86_400_000

export function issueDate(date: Date) {
  return Math.floor(Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()) / dayInMilliseconds)
}

function hash(key: string) {
  let value = 2166136261
  for (const character of key) value = Math.imul(value ^ character.charCodeAt(0), 16777619)
  return value >>> 0
}

/** 稳定排列后按当地日期轮换，同一个候选池每天前移一位。 */
export function dailyOrder<T>(items: readonly T[], day: number, userId: string, section: string, key: (item: T) => string) {
  if (!items.length) return []
  const seed = `${userId}:${section}:`
  const ranked = items.map(item => ({ item, id: key(item), rank: hash(seed + key(item)) }))
    .sort((a, b) => a.rank - b.rank || (a.id < b.id ? -1 : Number(a.id > b.id)))
  const start = ((day + hash(seed)) % ranked.length + ranked.length) % ranked.length
  return [...ranked.slice(start), ...ranked.slice(0, start)].map(entry => entry.item)
}
