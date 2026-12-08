export type SlotRow = { kind: 'book'; id: string; number: number } | { kind: 'withheld'; number: number; count: number }

/** Numbers every slot; neighbouring withheld slots become one row. */
export function slotRows(slots: (string | null)[]): SlotRow[] {
  const rows: SlotRow[] = []
  slots.forEach((id, index) => {
    const number = index + 1
    const last = rows.at(-1)
    if (id) rows.push({ kind: 'book', id, number })
    else if (last?.kind === 'withheld') last.count++
    else rows.push({ kind: 'withheld', number, count: 1 })
  })
  return rows
}
