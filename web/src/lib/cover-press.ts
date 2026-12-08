import { onBeforeUnmount } from 'vue'

export function useCoverPress(activate: () => void) {
  let press: { id: number; x: number; y: number; timer: number } | undefined

  function cancel() {
    if (press) window.clearTimeout(press.timer)
    press = undefined
  }

  function start(event: PointerEvent) {
    if (!event.isPrimary || event.button !== 0) return
    cancel()
    press = {
      id: event.pointerId, x: event.clientX, y: event.clientY,
      timer: window.setTimeout(activate, 450),
    }
  }

  function move(event: PointerEvent) {
    if (press?.id === event.pointerId && Math.hypot(event.clientX - press.x, event.clientY - press.y) > 10) cancel()
  }

  onBeforeUnmount(cancel)
  return { start, move, cancel }
}
