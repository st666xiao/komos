import type { CreatorSeries } from '../api/creators'

export interface EventSeriesGroup {
  event: string
  items: CreatorSeries[]
}

export function formatYearMonth(iso: string | null | undefined) {
  if (!iso) return '—'
  const match = iso.match(/^(\d{4}-\d{2})/)
  return match ? match[1] : '—'
}

export function formatCircleMembers(members: string[], total: number) {
  if (!members.length || total <= 0) return '—'
  if (total <= 2) return members.slice(0, total).join('、')
  const first = members[0]
  return `${first}、ほか ${total - 1} 名`
}

export function pickDefaultCanonical(
  items: { name: string; booksCount: number; checked: boolean }[],
  fallback: string,
) {
  const checked = items.filter(item => item.checked)
  if (!checked.length) return fallback
  return checked.reduce((best, current) =>
    current.booksCount > best.booksCount ? current : best,
  ).name
}

function eventOrder(event: string) {
  const match = /^(.*?)(\d+)$/.exec(event.normalize('NFKC').trim())
  return match ? { prefix: match[1].toUpperCase(), number: Number(match[2]) } : undefined
}

export function groupSeriesByEvent(
  seriesList: CreatorSeries[],
  sort: 'recent' | 'name',
): EventSeriesGroup[] {
  const map = new Map<string, { latest: string; items: CreatorSeries[] }>()
  for (const item of seriesList) {
    const key = item.event?.trim() || '其他'
    let entry = map.get(key)
    if (!entry) {
      entry = { latest: item.created, items: [] }
      map.set(key, entry)
    }
    if (item.created > entry.latest) entry.latest = item.created
    entry.items.push(item)
  }

  const groups = [...map.entries()].map(([event, entry]) => {
    const items = [...entry.items].sort((a, b) => {
      if (sort === 'name') {
        return (a.metadata.titleSort || a.name).localeCompare(b.metadata.titleSort || b.name, 'ja')
      }
      return b.created.localeCompare(a.created)
        || (a.metadata.titleSort || a.name).localeCompare(b.metadata.titleSort || b.name, 'ja')
    })
    return { event, latest: entry.latest, items }
  })

  groups.sort((a, b) => {
    if (a.event === '其他' && b.event !== '其他') return 1
    if (b.event === '其他' && a.event !== '其他') return -1
    // Same event series (C104 / C105, COMIC1☆23 / ☆24): the higher number is the newer event.
    const ea = eventOrder(a.event)
    const eb = eventOrder(b.event)
    if (ea && eb && ea.prefix === eb.prefix && ea.number !== eb.number) return eb.number - ea.number
    return b.latest.localeCompare(a.latest) || a.event.localeCompare(b.event, 'ja')
  })

  return groups.map(({ event, items }) => ({ event, items }))
}
