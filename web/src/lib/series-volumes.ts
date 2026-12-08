export function missingVolumeNumbers(expected: number | null | undefined, numbers: readonly number[]) {
  const total = typeof expected === 'number' && Number.isSafeInteger(expected) && expected > 0 ? expected : 0
  const present = [...new Set(numbers.filter(number => Number.isInteger(number) && number >= 1 && number <= total))]
    .sort((a, b) => a - b)

  function between(first: number, last: number, limit = Infinity) {
    const result: number[] = []
    let next = Math.max(1, first)
    const end = Math.min(last, total)
    for (const number of present) {
      if (number < next) continue
      while (next < number && next <= end && result.length < limit) result.push(next++)
      if (next > end || result.length >= limit) return result
      next = number + 1
    }
    while (next <= end && result.length < limit) result.push(next++)
    return result
  }

  return { count: total - present.length, between }
}
