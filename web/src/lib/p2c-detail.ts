export function externalFetchAge(fetchedAt: number | string | null | undefined, now = Date.now()) {
  if (fetchedAt == null || fetchedAt === '') return null
  const timestamp = typeof fetchedAt === 'number'
    ? (fetchedAt < 10_000_000_000 ? fetchedAt * 1000 : fetchedAt)
    : Date.parse(fetchedAt)
  const date = new Date(timestamp)
  if (!Number.isFinite(date.getTime())) return null
  const month = String(date.getMonth() + 1).padStart(2, '0')
  const day = String(date.getDate()).padStart(2, '0')
  return { days: Math.max(0, Math.floor((now - timestamp) / 86_400_000)), date: `${month}-${day}` }
}
