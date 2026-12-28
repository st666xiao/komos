// 漫画阅读器的双指放大：只计算画面的缩放和位移，不碰 DOM。
// 坐标都以阅读区（未缩放时的左上角）为原点；画面按 translate(x, y) scale(scale) 绘制，变换原点在左上角。

export const maxZoom = 4
/** 捏合到这个倍数以下松手，就当作缩回 1 倍。 */
export const zoomSnap = 1.02

export interface ZoomView { scale: number; x: number; y: number }
export interface Point { x: number; y: number }
/** 画面内容在某一方向上的范围（1 倍时的坐标）。 */
export interface Span { start: number; end: number }

export const unzoomed: ZoomView = Object.freeze({ scale: 1, x: 0, y: 0 })

export function isZoomed(view: ZoomView) {
  return view.scale > 1
}

export function distance(a: Point, b: Point) {
  return Math.hypot(a.x - b.x, a.y - b.y)
}

export function midpoint(a: Point, b: Point): Point {
  return { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 }
}

/**
 * 两指移动时的新画面：倍数按两指距离的比例变化，夹在 1 到 maxZoom 之间；
 * 开始时两指中点下的那一点，始终跟着两指中点走。
 */
export function pinchView(start: ZoomView, startMid: Point, startDistance: number, mid: Point, span: number): ZoomView {
  const ratio = startDistance > 0 ? span / startDistance : 1
  const scale = Math.min(maxZoom, Math.max(1, start.scale * ratio))
  if (scale <= 1) return { ...unzoomed }
  const anchorX = (startMid.x - start.x) / start.scale
  const anchorY = (startMid.y - start.y) / start.scale
  return { scale, x: mid.x - scale * anchorX, y: mid.y - scale * anchorY }
}

/**
 * 把一个方向上的位移夹在允许范围内：内容比屏幕大时，边缘不能离开屏幕边（不会露出空白）；
 * 内容比屏幕小时，内容不能跑出屏幕。返回夹紧后的位移和被夹掉的多余量。
 */
export function clampAxis(offset: number, scale: number, content: Span, size: number) {
  const a = 0 - scale * content.start
  const b = size - scale * content.end
  const clamped = Math.min(Math.max(offset, Math.min(a, b)), Math.max(a, b))
  return { offset: clamped, overflow: offset - clamped }
}

export function clampView(view: ZoomView, content: { x: Span; y: Span }, size: { width: number; height: number }) {
  if (!isZoomed(view)) return { view: { ...unzoomed }, overflow: { x: 0, y: 0 } }
  const x = clampAxis(view.x, view.scale, content.x, size.width)
  const y = clampAxis(view.y, view.scale, content.y, size.height)
  return { view: { scale: view.scale, x: x.offset, y: y.offset }, overflow: { x: x.overflow, y: y.overflow } }
}

/** 内容落在阅读区（0..size）里的那一段：阅读区外的内容被裁掉，要靠滚动才能看到。 */
export function visiblePart(content: Span, size: number): Span {
  const start = Math.max(0, content.start)
  const end = Math.min(size, content.end)
  return start < end ? { start, end } : { start: 0, end: size }
}

/**
 * 画面已经拖到阅读区边上、手指还在往外拖时，阅读区该滚动多少（正数往后滚）。
 * 只滚到内容的边为止，不会滚进内容后面的空白（例如长条末尾的留白）。
 */
export function scrollShift(overflow: number, scale: number, content: Span, size: number) {
  if (overflow > 0) return 0 - Math.min(overflow / scale, Math.max(0, 0 - content.start))
  if (overflow < 0) return Math.min(-overflow / scale, Math.max(0, content.end - size))
  return 0
}
