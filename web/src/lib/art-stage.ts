/** 开屏与登录页艺术舞台的共享数据结构与几何计算（绝不放大低清图）。 */

export type ArtMotion =
  | { type: 'kenburns' }
  | { type: 'video'; src: string; poster?: string }
  | { type: 'depth'; depth: string }
  | { type: 'layers'; layers: { src: string; z: number }[] }

export type ArtItem = {
  src: string
  w: number
  h: number
  color: string
  key?: string
  book?: string
  page?: number
  title?: string
  original?: string
  author?: string
  rating?: number
  motion?: ArtMotion
}

export type KenBurnsVariant = 'push' | 'pull' | 'left' | 'right' | 'up'

export const ART_MOTION_TYPES = ['kenburns', 'video', 'depth', 'layers'] as const

/** 过滤非法缓存或清单项，避免脏数据进入渲染器。 */
export function normalizeArtItem(value: Partial<ArtItem> | null | undefined): ArtItem | null {
  if (!value || typeof value.src !== 'string' || !value.src.trim()) return null
  const w = Number(value.w)
  const h = Number(value.h)
  if (!Number.isFinite(w) || !Number.isFinite(h) || w <= 0 || h <= 0) return null
  const color = typeof value.color === 'string' && value.color.trim() ? value.color : '#161310'
  return { ...value, src: value.src.trim(), w, h, color }
}

/**
 * 计算 contain 尺寸，绝不将图片放大超过自身自然 CSS 像素（scale <= 1）。
 * 调用方必须传入已加载元素的 naturalWidth / naturalHeight。
 */
export function fitContainedSize(sourceW: number, sourceH: number, boxW: number, boxH: number) {
  if (!(sourceW > 0 && sourceH > 0 && boxW > 0 && boxH > 0)) return { width: 0, height: 0, scale: 1 }
  const scale = Math.min(1, boxW / sourceW, boxH / sourceH)
  return { width: sourceW * scale, height: sourceH * scale, scale }
}

/** contain 后的最大推拉放大倍数，上限 1.06 且不超过 1 / fit.scale（绝不放大自然像素）。 */
export function maxMotionScale(sourceW: number, sourceH: number, boxW: number, boxH: number) {
  const fit = fitContainedSize(sourceW, sourceH, boxW, boxH)
  return fit.scale > 0 ? Math.min(1.06, 1 / fit.scale) : 1
}

export type KenBurnsLayout = {
  width: number
  height: number
  left: number
  top: number
  scale: number
  dx: number
  dy: number
}

/**
 * Ken Burns 包装框纯几何计算：始终把缩放和平移限制在舞台范围内且不放大低清图。
 */
export function kenBurnsLayout(
  natW: number,
  natH: number,
  boxW: number,
  boxH: number,
  variant: KenBurnsVariant,
  align: 'start' | 'center' = 'center',
  slot = 0.94,
): KenBurnsLayout | undefined {
  const fit = fitContainedSize(natW, natH, boxW * slot, boxH * slot)
  if (!(fit.width > 0 && fit.height > 0)) return undefined
  const width = fit.width
  const height = fit.height
  const scale = Math.max(1, Math.min(1.06, 1 / fit.scale, boxW / width, boxH / height))
  const slackX = Math.max(0, boxW - width * scale)
  const slackY = Math.max(0, boxH - height * scale)
  const padX = align === 'start' ? Math.min(slackX / 2, boxW * 0.04) : slackX / 2
  const padY = slackY / 2
  const shift = Math.min(boxW, boxH) * 0.02
  const roomX = Math.max(0, Math.min(padX, boxW - padX - width * scale))
  const roomY = Math.max(0, Math.min(padY, boxH - padY - height * scale))
  const ax = Math.min(shift, roomX)
  const ay = Math.min(shift, roomY)
  const r = (v: number) => Math.round(v * 100) / 100
  return {
    width: r(width),
    height: r(height),
    left: r(padX + ((scale - 1) * width) / 2),
    top: r(padY + ((scale - 1) * height) / 2),
    scale: Math.round(scale * 10000) / 10000,
    dx: variant === 'left' ? -r(ax) : variant === 'right' ? r(ax) : 0,
    dy: variant === 'up' ? -r(ay) : 0,
  }
}

/** 稳定的每图轨迹选择（FNV-1a）。 */
export function motionVariant(item: Pick<ArtItem, 'src'>, index = 0): KenBurnsVariant {
  let hash = 2166136261 ^ index
  for (let i = 0; i < item.src.length; i++) hash = Math.imul(hash ^ item.src.charCodeAt(i), 16777619)
  return (['push', 'pull', 'left', 'right', 'up'] as KenBurnsVariant[])[Math.abs(hash) % 5]!
}

export function artItemKey(item: Pick<ArtItem, 'src' | 'book' | 'page'>, index = 0) {
  return `${item.src}|${item.book ?? ''}|${item.page ?? ''}|${index}`
}
