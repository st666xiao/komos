// 站台和电车：只画两张小图，颜色一张，灯光一张
const M = 120
type Pen = CanvasRenderingContext2D
export interface Sprite { a: HTMLCanvasElement; e: HTMLCanvasElement; w: number; h: number }
type Point = [number, number]
function pair(w: number, h: number, paint: (g: Pen, e: Pen) => void): Sprite {
  const make = (): [HTMLCanvasElement, Pen] => { const c = document.createElement('canvas'); c.width = Math.round(w * M); c.height = Math.round(h * M); const g = c.getContext('2d')!; g.scale(M, -M); g.translate(0, -h); g.lineJoin = g.lineCap = 'round'; return [c, g] }
  const [a, ga] = make(), [e, ge] = make()
  ge.fillStyle = '#000'; ge.fillRect(0, 0, w, h)
  paint(ga, ge)
  return { a, e, w, h }
}
const box = (g: Pen, c: string, x: number, y: number, w: number, h: number, r = 0) => { g.fillStyle = c; g.beginPath(); if (r) g.roundRect(x, y, w, h, r); else g.rect(x, y, w, h); g.fill() }
const trace = (g: Pen, p: Point[]) => p.forEach(([x, y], i) => { if (i) g.lineTo(x, y); else g.moveTo(x, y) })
const poly = (g: Pen, c: string, ...p: Point[]) => { g.fillStyle = c; g.beginPath(); trace(g, p); g.closePath(); g.fill() }
const bar = (g: Pen, c: string, w: number, ...p: Point[]) => { g.strokeStyle = c; g.lineWidth = w; g.beginPath(); trace(g, p); g.stroke() }
const words = (g: Pen, c: string, s: string, x: number, y: number, size: number, font: string) => { g.save(); g.translate(x, y); g.scale(1, -1); g.fillStyle = c; g.textAlign = 'center'; g.textBaseline = 'alphabetic'; g.font = `${size}px ${font}`; g.fillText(s, 0, size * .36); g.restore() }
const SERIF = '"Songti SC","Noto Serif SC","Source Han Serif SC",serif'

/** 站台：13.6 米宽。水线在 y=0。snowy 时屋顶积雪 */
export function platform(snowy: boolean) {
  return pair(13.6, 6, (g, e) => {
    // 桩和台面
    for (const x of [.7, 2.9, 5.1, 7.3, 9.5, 11.7]) { box(g, '#55504e', x, -.3, .34, 1.5); box(g, '#6f6863', x, -.3, .1, 1.5) }
    box(g, '#7d766f', .2, .98, 12.7, .2); box(g, '#b3aa9d', .1, 1.16, 12.9, .22, .03)
    box(g, '#e2c04a', .1, 1.33, 12.9, .05)
    // 下到水里的小台阶
    for (const x of [12.45, 12.85]) box(g, '#59544f', x, -.3, .06, 1.5)
    for (let i = 0; i < 5; i++) box(g, '#6f6863', 12.45, .02 + i * .22, .46, .05)
    // 候车亭
    const back = '#a6664a'
    box(g, '#6d4636', 1.25, 1.38, 5.3, 2.35); for (let i = 0; i < 21; i++) box(g, i % 2 ? '#8a5742' : '#7c4d3b', 1.3 + i * .25, 1.42, .235, 2.25)
    box(g, '#c9dce0', 2.0, 2.45, 1.5, .85); box(g, '#c9dce0', 4.3, 2.45, 1.5, .85)
    for (const x of [2.0, 4.3]) { bar(g, '#4d3126', .07, [x, 2.45], [x + 1.5, 2.45], [x + 1.5, 3.3], [x, 3.3], [x, 2.45]); bar(g, '#4d3126', .05, [x + .75, 2.45], [x + .75, 3.3]); bar(g, '#4d3126', .05, [x, 2.88], [x + 1.5, 2.88]) }
    for (const x of [1.15, 6.5]) box(g, '#4a3027', x, 1.38, .15, 2.5)
    poly(g, '#3f4a57', [.65, 3.72], [7.2, 3.72], [6.75, 4.42], [1.15, 4.42]); poly(g, '#56636f', [1.0, 4.24], [6.87, 4.24], [6.75, 4.42], [1.15, 4.42])
    for (let i = 0; i < 25; i++) bar(g, 'rgba(20,24,32,.35)', .03, [.8 + i * .262, 3.74], [1.2 + i * .23, 4.4])
    box(g, '#2f3843', .6, 3.62, 6.65, .13)
    if (snowy) { g.fillStyle = '#f2f5fa'; g.beginPath(); g.moveTo(.86, 4.1); g.bezierCurveTo(1.4, 3.98, 1.9, 4.12, 2.6, 4.03); g.bezierCurveTo(3.4, 3.95, 4.2, 4.12, 5, 4.02); g.bezierCurveTo(5.8, 3.95, 6.4, 4.1, 7.02, 4.05); g.lineTo(6.78, 4.52); g.bezierCurveTo(5, 4.62, 3, 4.6, 1.12, 4.53); g.fill()
      g.beginPath(); g.moveTo(.1, 1.37); g.bezierCurveTo(.5, 1.47, 1, 1.42, 1.25, 1.42); g.lineTo(1.25, 1.37); g.fill(); g.beginPath(); g.moveTo(10.6, 1.37); g.bezierCurveTo(11.4, 1.5, 12.4, 1.45, 13, 1.37); g.fill() }
    // 长椅
    for (const x of [7.35, 9.35]) { box(g, '#33291f', x, 1.38, .09, .5) }
    box(g, '#6d4a2e', 7.15, 1.84, 2.5, .1, .03); for (const y of [2.12, 2.32]) box(g, '#7c5535', 7.15, y, 2.5, .12, .03); for (const x of [7.3, 9.42]) box(g, '#33291f', x, 1.9, .07, .56)
    reader(g, 8.55, 1.94)
    cat(g, 7.62, 1.94)
    // 灯
    box(g, '#2b3038', 10.08, 1.38, .13, 3.2); box(g, '#2b3038', 9.98, 1.38, .33, .18, .04)
    bar(g, '#2b3038', .07, [10.14, 4.55], [10.14, 4.72], [9.7, 4.78], [9.4, 4.68])
    poly(g, '#2b3038', [9.16, 4.42], [9.64, 4.42], [9.5, 4.66], [9.3, 4.66]); box(g, '#fff2cf', 9.24, 4.34, .32, .1, .05); box(e, '#ffe6ad', 9.22, 4.32, .36, .12, .05)
    // 站牌
    for (const x of [11.05, 12.45]) box(g, '#3b3f46', x, 1.38, .08, 2.2)
    box(g, '#f6f2e6', 10.8, 2.5, 1.9, 1.14, .04); box(g, '#d9382c', 10.8, 2.74, 1.9, .1); box(e, '#6f6552', 10.8, 2.5, 1.9, 1.14, .04); box(e, '#7a241c', 10.8, 2.74, 1.9, .1)
    const sign = (c: string, t: string, x: number, y: number, s: number) => { words(g, c, t, x, y, s, SERIF); words(e, '#15110c', t, x, y, s, SERIF) }
    sign('#1c1c1c', '今日', 11.75, 3.24, .56); sign('#4a463d', '昨日', 11.13, 2.61, .17); sign('#4a463d', '明日', 12.37, 2.61, .17)
    // 候车亭里那盏小灯
    box(e, '#ffcf8a', 3.7, 3.5, .4, .1, .04); box(g, '#ffe9bd', 3.7, 3.5, .4, .1, .04)
    for (const x of [2.0, 4.3]) box(e, 'rgba(255,158,66,.80)', x + .04, 2.49, 1.42, .77)
  })
}
function reader(g: Pen, x: number, y: number) {
  g.save(); g.translate(x, y)
  const coat = '#33425e', dark = '#28344b', skin = '#eac7ad', hair = '#2a2022'
  // 腿和靴子
  bar(g, '#23232b', .19, [-.02, .1], [-.5, .1], [-.55, -.36]); bar(g, '#2c2c36', .19, [.06, .1], [-.38, .08], [-.4, -.38])
  box(g, '#5a3525', -.76, -.55, .32, .2, .06); box(g, '#6b4030', -.6, -.56, .32, .2, .06)
  // 大衣
  g.fillStyle = coat; g.beginPath(); g.moveTo(-.3, .0); g.bezierCurveTo(-.34, .3, -.2, .62, -.08, .74); g.bezierCurveTo(.06, .82, .24, .76, .29, .6); g.bezierCurveTo(.36, .36, .37, .1, .33, -.02); g.closePath(); g.fill()
  g.fillStyle = dark; g.beginPath(); g.moveTo(.12, .0); g.bezierCurveTo(.2, .3, .2, .55, .2, .74); g.bezierCurveTo(.33, .6, .37, .2, .33, -.02); g.fill()
  // 头
  g.fillStyle = skin; g.beginPath(); g.ellipse(-.04, 1.0, .17, .19, .12, 0, 7); g.fill()
  g.fillStyle = hair; g.beginPath(); g.moveTo(-.2, 1.08); g.bezierCurveTo(-.2, 1.3, .22, 1.34, .24, 1.02); g.bezierCurveTo(.26, .88, .2, .78, .1, .78); g.bezierCurveTo(.04, .84, .03, .96, .0, 1.04); g.bezierCurveTo(-.06, 1.1, -.14, 1.07, -.2, 1.08); g.fill()
  // 红围巾
  g.fillStyle = '#d9382c'; g.beginPath(); g.ellipse(.04, .77, .2, .095, .1, 0, 7); g.fill(); bar(g, '#c22f25', .1, [.18, .74], [.3, .5], [.27, .34])
  // 胳膊和书
  bar(g, dark, .15, [.1, .6], [.02, .34], [-.3, .38]); 
  poly(g, '#8d2b22', [-.62, .33], [-.36, .28], [-.24, .62], [-.5, .66]); poly(g, '#fdf6e4', [-.585, .36], [-.375, .32], [-.265, .6], [-.485, .635]); poly(g, '#e9dfc7', [-.375, .32], [-.2, .37], [-.1, .63], [-.265, .6])
  g.fillStyle = skin; g.beginPath(); g.ellipse(-.34, .37, .055, .045, 0, 0, 7); g.fill()
  g.restore()
}
function cat(g: Pen, x: number, y: number) {
  const fur = '#e39a4e', pale = '#fff3df'
  g.strokeStyle = fur; g.lineWidth = .075; g.beginPath(); g.moveTo(x - .1, y + .05); g.bezierCurveTo(x - .34, y + .0, x - .42, y + .12, x - .34, y + .27); g.stroke()
  g.fillStyle = fur; g.beginPath(); g.moveTo(x - .19, y - .01); g.bezierCurveTo(x - .24, y + .24, x - .1, y + .44, x + .04, y + .46); g.bezierCurveTo(x + .16, y + .4, x + .17, y + .2, x + .18, y - .01); g.fill()
  g.fillStyle = pale; g.beginPath(); g.ellipse(x + .1, y + .18, .06, .15, -.1, 0, 7); g.fill()
  g.fillStyle = fur; g.beginPath(); g.ellipse(x + .06, y + .52, .155, .13, 0, 0, 7); g.fill()
  poly(g, fur, [x - .08, y + .55], [x - .07, y + .74], [x + .04, y + .63]); poly(g, fur, [x + .2, y + .55], [x + .2, y + .74], [x + .08, y + .63])
  g.fillStyle = pale; g.beginPath(); g.ellipse(x + .11, y + .475, .07, .05, 0, 0, 7); g.fill()
}

/** 两节电车，朝左开 */
export function train() {
  const L = 14.6, gap = .5, W = L * 2 + gap + 1
  return pair(W, 4.3, (g, e) => {
    for (let n = 0; n < 2; n++) {
      const x = .4 + n * (L + gap), front = n === 0, rear = n === 1
      box(g, '#24262c', x + .5, .42, L - 1, .4)
      for (const b of [2, L - 3.2]) { box(g, '#1b1c21', x + b, .24, 2.1, .4, .1); for (const w of [.42, 1.64]) { g.fillStyle = '#3a3c43'; g.beginPath(); g.arc(x + b + w, .34, .3, 0, 7); g.fill() } }
      box(g, '#3a3d45', x + 6, .4, 2.6, .42, .05)
      // 车身
      const r: Point = [front ? .16 : .06, rear ? .16 : .06]
      g.fillStyle = '#efe6d2'; g.beginPath(); g.roundRect(x, .78, L, 2.72, [r[0], r[1], .3, .3]); g.fill()
      box(g, '#cf3b2e', x, .78, L, .92, .05); box(g, '#b02f25', x, .78, L, .16, .05); box(g, '#cf3b2e', x + .02, 2.98, L - .04, .12)
      g.fillStyle = '#8f9499'; g.beginPath(); g.roundRect(x + .12, 3.38, L - .24, .26, .12); g.fill(); box(g, '#a7acb0', x + 2.4, 3.6, 2.6, .24, .06); box(g, '#a7acb0', x + 8.8, 3.6, 2.6, .24, .06)
      // 门和窗
      const holes: [number, number, number, number][] = []
      for (const d of [1.7, 6.7, 11.7]) { box(g, '#d8cdb6', x + d, .92, 1.25, 2.02, .04); bar(g, '#8a8172', .03, [x + d + .625, .94], [x + d + .625, 2.92]); holes.push([d + .1, 1.86, .47, .92], [d + .68, 1.86, .47, .92]) }
      for (const w of [3.2, 4.35, 5.5, 8.2, 9.35, 10.5]) holes.push([w, 1.86, 1.02, .92])
      holes.push([.36, 1.86, .95, .92], [13.2, 1.86, .95, .92])
      for (const [a, b, w, h] of holes) { box(g, '#6f7a82', x + a, b, w, h, .07); box(g, '#93a3ac', x + a, b + h * .55, w, h * .4, .07); box(e, '#ffd693', x + a, b, w, h, .07); box(e, '#fff0c9', x + a, b + h * .62, w, h * .3, .05) }
      // 车里的人影
      const seat = [[3.6, .5], [4.9, .44], [8.75, .52], [10.95, .46], [9.8, .4]]
      for (const [a, h] of n ? seat.slice(1, 4) : seat) for (const [k, c] of [[g, '#3c3a40'], [e, '#5a3418']] as [Pen, string][]) { k.fillStyle = c; k.beginPath(); k.arc(x + a, 1.86 + h, .15, 0, 7); k.fill(); k.beginPath(); k.ellipse(x + a, 1.86 + h * .28, .27, h * .5, 0, 0, Math.PI, false); k.fill(); k.fillRect(x + a - .27, 1.86, .54, h * .3) }
      if (front) { box(e, '#fff6d8', x - .02, 1.12, .2, .24, .08); box(g, '#fffbe8', x - .02, 1.12, .2, .24, .08) }
      if (rear) box(e, '#c22', x + L - .14, 1.14, .16, .2, .06)
      if (n === 0) { bar(g, '#4a4d55', .06, [x + 11.4, 3.62], [x + 12.1, 4.0], [x + 11.5, 4.22]); bar(g, '#4a4d55', .06, [x + 10.9, 4.24], [x + 12.1, 4.24]) }
    }
    box(g, '#2c2e35', .4 + L - .02, .95, gap + .04, 2.3)
  })
}
