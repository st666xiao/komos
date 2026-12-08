import { onBeforeUnmount, ref } from 'vue'

type UpdateHidden = (id: string, patch: { hidden: boolean }) => Promise<unknown>

export async function changeHiddenBatch(update: UpdateHidden, ids: string[], hidden: boolean) {
  const succeeded: string[] = []
  const failed: string[] = []
  let firstError: unknown
  for (let start = 0; start < ids.length; start += 4) {
    const chunk = ids.slice(start, start + 4)
    const results = await Promise.allSettled(chunk.map(id => update(id, { hidden })))
    results.forEach((result, index) => {
      if (result.status === 'fulfilled') succeeded.push(chunk[index])
      else {
        failed.push(chunk[index])
        firstError ??= result.reason
      }
    })
  }
  return { succeeded, failed, firstError }
}

export function useHiddenUndo(update: UpdateHidden) {
  const pending = ref<{ ids: string[]; title?: string }>()
  let timer: number | undefined

  function clearUndo() {
    window.clearTimeout(timer)
    pending.value = undefined
  }

  function rememberHidden(ids: string[], title?: string) {
    clearUndo()
    pending.value = { ids, title }
    timer = window.setTimeout(clearUndo, 9000)
  }

  async function restoreHidden(signal: AbortSignal) {
    const batch = pending.value
    if (!batch) return
    window.clearTimeout(timer)
    const result = await changeHiddenBatch(update, batch.ids, false)
    if (!signal.aborted) {
      if (result.failed.length) rememberHidden(result.failed, batch.title)
      else clearUndo()
    }
    return result
  }

  onBeforeUnmount(clearUndo)
  return { pending, rememberHidden, restoreHidden }
}
