/**
 * 复制文本到剪贴板：
 * 1. 安全上下文下优先尝试 navigator.clipboard.writeText；
 * 2. 非安全上下文（如 http:// 局域网）或前者失败时，回退到临时 textarea + execCommand('copy')；
 * 3. 均失败则返回 false，由调用方切换到手动复制界面。
 */
export async function copyText(value: string, container?: HTMLElement | null): Promise<boolean> {
  const isSecure = typeof window !== 'undefined' && window.isSecureContext
  const clipboard = typeof navigator !== 'undefined' ? navigator.clipboard : undefined
  if (isSecure && clipboard && typeof clipboard.writeText === 'function') {
    try {
      await clipboard.writeText(value)
      return true
    } catch {
      // 回退到 execCommand
    }
  }

  if (typeof document === 'undefined' || typeof document.createElement !== 'function') {
    return false
  }

  const prevFocused = document.activeElement instanceof Object && 'focus' in document.activeElement
    ? (document.activeElement as HTMLElement)
    : null
  const parent = container?.closest?.('dialog') ?? document.body
  if (!parent) return false

  const field = document.createElement('textarea')
  field.value = value
  field.setAttribute('readonly', '')
  field.style.cssText = 'position:fixed;left:-9999px;top:0;opacity:0;font-size:16px'
  parent.append(field)
  try {
    field.focus?.()
    field.select()
    field.setSelectionRange?.(0, value.length)
    return Boolean(document.execCommand('copy'))
  } catch {
    return false
  } finally {
    field.remove()
    if (prevFocused && typeof prevFocused.focus === 'function') {
      try {
        prevFocused.focus({ preventScroll: true })
      } catch {
        prevFocused.focus()
      }
    }
  }
}
