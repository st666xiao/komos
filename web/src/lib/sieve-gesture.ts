export function sieveSwipe(x: number, y: number, velocityX: number, sinceLastMove: number) {
  if (y < -65 && -y > Math.abs(x)) return 'later'
  if (Math.abs(x) < Math.abs(y)) return
  const flick = Math.abs(x) >= 24 && sinceLastMove <= 100 && Math.sign(x) * velocityX > 0.55
  if (Math.abs(x) > 65 || flick) return x < 0 ? 'hidden' : 'want'
}
