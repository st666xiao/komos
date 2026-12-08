export type SieveAction = 'hidden' | 'want' | 'later'

type Totals = { total: number; hidden: number; want: number }

export function localDay(date = new Date()) {
  return [date.getFullYear(), date.getMonth() + 1, date.getDate()].join('-')
}

export function sieveToday(user: string, day: string, change?: { action: SieveAction; delta: 1 | -1; fallback: Totals }): Totals {
  const key = 'komga.sieve-today.' + user
  let totals: Totals = { total: 0, hidden: 0, want: 0 }
  let readable = false
  try {
    const recorded = JSON.parse(localStorage.getItem(key) || 'null')
    readable = true
    if (recorded?.day === day && [recorded.total, recorded.hidden, recorded.want].every(
      count => Number.isSafeInteger(count) && count >= 0,
    )) {
      totals = { total: recorded.total, hidden: recorded.hidden, want: recorded.want }
    }
  } catch {
    // Reading may be disabled, for example in a restricted browser context.
  }
  if (change) {
    if (change.fallback.total > 0 && !readable) totals = { ...change.fallback }
    totals.total = Math.max(0, totals.total + change.delta)
    if (change.action !== 'later') totals[change.action] = Math.max(0, totals[change.action] + change.delta)
    try {
      localStorage.setItem(key, JSON.stringify({ day, ...totals }))
    } catch {
      // This visit still displays the returned totals.
    }
  }
  return totals
}
