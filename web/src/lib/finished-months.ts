/** Local month starts of a year, plus the start of the next one. */
export function monthBounds(year: number): Date[] {
  return Array.from({ length: 13 }, (_, month) => new Date(year, month, 1))
}

/** Months before the first record or still to come have nothing to show. */
export function monthCounts(year: number, counts: number[], earliest: string | null, now = new Date()): (number | null)[] {
  const bounds = monthBounds(year)
  const first = earliest ? new Date(earliest) : now
  return counts.map((count, month) => bounds[month + 1] <= first || bounds[month] > now ? null : count)
}

/** From this year back to the first record. */
export function finishYears(earliest: string | null, now = new Date()): number[] {
  const last = now.getFullYear()
  const first = earliest ? Math.min(last, new Date(earliest).getFullYear()) : last
  return Array.from({ length: last - first + 1 }, (_, index) => last - index)
}
