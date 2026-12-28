// 「今日站」：海上的小站，天色跟着现在的时间走。整幅画用代码画，不用图片。
// 样稿和取舍见 docs/design/today-station。
import END_F from './final.frag?raw'
import FULL_V from './full.vert?raw'
import NOISE from './noise.glsl?raw'
import PUFF_F from './puff.frag?raw'
import PUFF_V from './puff.vert?raw'
import SKY_F from './sky.frag?raw'
import { platform, train } from './sprites'

interface Program { p: WebGLProgram; u: (name: string) => WebGLUniformLocation | null }
type Puff = [x: number, y: number, r: number, z: number]
type Hump = [at: number, wide: number, high: number]

// 天色表：几点钟，天顶、半空、天边、日光、云的亮面、云的暗面
const HOURS: [number, ...string[]][] = [
  [0, '#0a1434', '#1a2c5e', '#33487c', '#ff8a5a', '#8ea4d4', '#1d2a58'],
  [4.4, '#0c1738', '#26356e', '#5a5a92', '#ff9468', '#8f9ccb', '#212c5c'],
  [5.4, '#24397a', '#7277b0', '#e6a09a', '#ff9a72', '#f0aeb0', '#49508c'],
  [6.4, '#4a78b8', '#aeb2d4', '#ffd2ae', '#ffc088', '#ffdcc4', '#7480b6'],
  [8, '#3f86cc', '#92c6e8', '#f4eedc', '#fff0d0', '#fffaf0', '#7096cc'],
  [12, '#1c6ac2', '#58aae6', '#c4e8f2', '#fffbee', '#ffffff', '#5f8ecc'],
  [15, '#2a74be', '#70b4e0', '#dcefe9', '#fff5da', '#fffdf4', '#668cc6'],
  [16.6, '#4a7cba', '#a4b8d2', '#fde4b8', '#ffe2a6', '#ffefd0', '#7d84b8'],
  [17.6, '#41599e', '#b796b8', '#ffc48e', '#ffb468', '#ffd4aa', '#6464a4'],
  [18.3, '#2e3e86', '#a0709c', '#ff9f72', '#ff7444', '#ffb094', '#4d4a8a'],
  [19.1, '#1a2860', '#5a5290', '#d88486', '#ff6a4a', '#c08aa6', '#33346e'],
  [20.3, '#0d1a42', '#213568', '#4c5c94', '#ff7a58', '#8c9ccc', '#1e2a58'],
  [24, '#0a1434', '#1a2c5e', '#33487c', '#ff8a5a', '#8ea4d4', '#1d2a58'],
]
const lin = (hex: string) => [1, 3, 5].map(i => (parseInt(hex.slice(i, i + 2), 16) / 255) ** 2.2)
const TABLE = HOURS.map(([h, ...c]) => ({ h, c: c.map(lin) }))
const mix = (a: number, b: number, k: number) => a + (b - a) * k, clamp = (v: number, a = 0, b = 1) => Math.min(b, Math.max(a, v)), step = (a: number, b: number, v: number) => { v = clamp((v - a) / (b - a)); return v * v * (3 - 2 * v) }
function tones(h: number) {
  const i = Math.max(1, TABLE.findIndex(row => row.h >= h)), a = TABLE[i - 1]!, b = TABLE[i]!, k = (h - a.h) / (b.h - a.h)
  return a.c.map((tone, j) => tone.map((v, n) => mix(v, b.c[j]![n]!, k)))
}
/** 今晚的月亮圆到几分，0 新月 1 满月 */
const moonPhase = (date: Date) => (1 - Math.cos(2 * Math.PI * ((date.getTime() - Date.UTC(2000, 0, 6, 18, 14)) / 86400000 / 29.530588853))) / 2


export interface Station {
  canvas: HTMLCanvasElement
  /** 从现在的天色开始放；still 只画一张静止的画面。 */
  start(now: Date, still: boolean): void
  /** 停下来，只留云和站台的贴图，下次马上能放。 */
  stop(): void
  drop(): void
  readonly lost: boolean
}

const pause = (ms = 0) => new Promise<void>(resolve => setTimeout(resolve, ms))

/** 编译和画云都分段做，中间让出主线程，页面不会卡住。浏览器画不了时抛错。 */
async function prepare(now: Date): Promise<Station> {
  const canvas = document.createElement('canvas')
  const context = canvas.getContext('webgl2', { alpha: false, antialias: false, powerPreference: 'high-performance' })
  if (!context) throw new Error('WebGL2 unavailable')
  const gl = context
  // 手机屏幕上云画得再细也看不出来，少占一些显存。
  const wide = Math.min(screen.width, screen.height) < 700 ? 2048 : 4096
  const shader = (type: number, src: string) => { const s = gl.createShader(type)!; gl.shaderSource(s, src.replace('//NOISE', NOISE)); gl.compileShader(s); return s }
  const program = (v: string, f: string): Program => { const p = gl.createProgram(); gl.attachShader(p, shader(gl.VERTEX_SHADER, v)); gl.attachShader(p, shader(gl.FRAGMENT_SHADER, f)); gl.linkProgram(p); const at = new Map<string, WebGLUniformLocation | null>(); return { p, u: n => { if (!at.has(n)) at.set(n, gl.getUniformLocation(p, n)); return at.get(n) ?? null } } }
  const puffs = program(PUFF_V, PUFF_F), skyP = program(FULL_V, SKY_F), endP = program(FULL_V, END_F)
  const parallel = gl.getExtension('KHR_parallel_shader_compile')
  for (const { p } of [puffs, skyP, endP]) {
    while (parallel && !gl.isContextLost() && !gl.getProgramParameter(p, parallel.COMPLETION_STATUS_KHR)) await pause(12)
    if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p) ?? 'program')
  }
  const set = (g: Program, all: Record<string, number | number[]>) => { for (const [n, v] of Object.entries(all)) { const l = g.u(n); if (l === null) continue; if (typeof v === 'number') gl.uniform1f(l, v); else if (v.length === 2) gl.uniform2fv(l, v); else if (v.length === 3) gl.uniform3fv(l, v); else gl.uniform4fv(l, v) } }
  const texture = (w: number, h: number, fmt: number, type: number, internal: number, mip = false) => { const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t); gl.texImage2D(gl.TEXTURE_2D, 0, internal, w, h, 0, fmt, type, null); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, mip ? gl.LINEAR_MIPMAP_LINEAR : gl.LINEAR); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, mip ? gl.REPEAT : gl.CLAMP_TO_EDGE); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE); return t }
  const picture = (c: HTMLCanvasElement) => { const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t); gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true); gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true); gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, c); gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false); gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false); gl.generateMipmap(gl.TEXTURE_2D); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE); return t }

  // ---- 云：一团团小球堆出来，只在打开时画一次 ----
  let seed = 7
  const rnd = () => (seed = (seed * 16807) % 2147483647) / 2147483647
  /** 大团上长小团：越往外越小，只长在朝上朝外的一面 */
  function heap(list: Puff[], x: number, y: number, r: number, z: number, depth: number) {
    list.push([x, y, r, z])
    if (!depth) return
    const n = depth === 2 ? 12 : 7
    for (let i = 0; i < n; i++) {
      const a = mix(-.25, Math.PI + .25, (i + rnd()) / n), t = mix(.45, 1.02, Math.sqrt(rnd())), s = r * mix(.30, .60, rnd() ** 1.4)
      heap(list, x + Math.cos(a) * r * t * .9, y + Math.sin(a) * r * t * .9, s, z + Math.sqrt(Math.max(0, 1 - t * t * .92)) * r * .72, depth - 1)
    }
  }
  /** 一朵积云：先定轮廓（几个鼓包叠出来的山形），再用大团填满 */
  function cumulus(list: Puff[], cx: number, base: number, wide: number, tall: number, humps: Hump[], big = 1) {
    const top = (u: number) => { let v = 0; for (const [m, w, h] of humps) v = Math.max(v, h * Math.exp(-(Math.abs((u - m) / w) ** 3.2))); return v * tall * (.94 + .12 * Math.sin(u * 17 + cx * 9)) }
    const n = Math.round(46 * big)
    for (let i = 0; i < n; i++) {
      const u = (i + rnd()) / n * 2 - 1, up = top(u); if (up < tall * .07) continue
      const r0 = Math.min(up * .5, wide * .115 / Math.sqrt(big) * mix(.7, 1.15, rnd()))
      for (let y = base + r0 * .3, k = 0; y < base + up - r0 * .55 && k < 9; k++) {
        const v = (y - base) / up, r = r0 * mix(1.1, .72, v) * mix(.85, 1.15, rnd())
        heap(list, cx + u * wide * .5 + (rnd() - .5) * r * .5, y, r, (1 - v) * .05 * tall / .4 + (rnd() - .5) * .10 * tall / .4, k > 6 ? 1 : 2)
        y += r * mix(.75, 1.1, rnd())
      }
    }
  }
  const quad = new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1])
  function bake(w: number, h: number, world: number[], base: number, fill: (list: Puff[]) => void) {
    const list: Puff[] = []; fill(list)
    const t = texture(w, h, gl.RGBA, gl.UNSIGNED_BYTE, gl.RGBA8, true), fb = gl.createFramebuffer(), rb = gl.createRenderbuffer()
    gl.bindFramebuffer(gl.FRAMEBUFFER, fb); gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0)
    gl.bindRenderbuffer(gl.RENDERBUFFER, rb); gl.renderbufferStorage(gl.RENDERBUFFER, gl.DEPTH_COMPONENT24, w, h); gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, rb)
    gl.viewport(0, 0, w, h); gl.clearColor(0, 0, 0, 0); gl.enable(gl.DEPTH_TEST); gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT); gl.useProgram(puffs.p)
    const data = new Float32Array(list.flatMap(p => [...p, rnd() * 50])), vao = gl.createVertexArray(); gl.bindVertexArray(vao)
    const at = (n: string, size: number, buf: WebGLBuffer, stride: number, off: number, div: number) => { const l = gl.getAttribLocation(puffs.p, n); gl.bindBuffer(gl.ARRAY_BUFFER, buf); gl.enableVertexAttribArray(l); gl.vertexAttribPointer(l, size, gl.FLOAT, false, stride, off); gl.vertexAttribDivisor(l, div) }
    const upload = (d: Float32Array<ArrayBuffer>) => { const b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b); gl.bufferData(gl.ARRAY_BUFFER, d, gl.STATIC_DRAW); return b }, b0 = upload(quad), b1 = upload(data)
    at('corner', 2, b0, 0, 0, 0); at('puff', 4, b1, 20, 0, 1); at('seed', 1, b1, 20, 16, 1)
    for (const shift of [-1, 0, 1]) { set(puffs, { world, shift, base }); gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, list.length) }
    gl.bindVertexArray(null); gl.disable(gl.DEPTH_TEST); gl.bindTexture(gl.TEXTURE_2D, t); gl.generateMipmap(gl.TEXTURE_2D); gl.deleteRenderbuffer(rb); gl.deleteFramebuffer(fb); gl.deleteBuffer(b0); gl.deleteBuffer(b1)
    return t
  }
  const c0 = bake(wide, wide / 4, [3.2, .8], .03, l => { cumulus(l, 1.66, .03, 1.22, .53, [[.10, .20, 1], [-.06, .20, .86], [-.27, .18, .62], [.33, .19, .74], [.52, .17, .46], [-.48, .20, .36], [.74, .2, .24], [-.75, .22, .17]], 1.25) })
  await pause()
  const c1 = bake(wide, wide / 4, [3.2, .8], .03, l => {
    cumulus(l, .45, .03, .70, .21, [[-.1, .3, 1], [.4, .3, .6], [-.6, .3, .45]], .8); cumulus(l, 1.35, .03, .5, .10, [[0, .4, 1], [.6, .3, .6]], .6)
    cumulus(l, 2.15, .03, .62, .17, [[.2, .3, 1], [-.35, .35, .7]], .8); cumulus(l, 2.85, .03, .4, .11, [[0, .4, 1]], .6) })
  await pause()
  const c2 = bake(wide / 2, wide / 16, [2.6, .325], .022, l => { for (let i = 0; i < 12; i++) cumulus(l, i * .215 + rnd() * .12, .022, mix(.12, .26, rnd()), mix(.028, .075, rnd()), [[-.2, .4, 1], [.4, .35, .7]], .35) })

  await pause()
  const none = gl.createVertexArray()
  const month = now.getMonth() + 1, winter = month === 12 || month <= 2
  const plat = platform(winter), car = train(), pa = picture(plat.a), pe = picture(plat.e), ca = picture(car.a), ce = picture(car.e)


  let W = 0, H = 0, unit = 0, aspect = 1, skyT: WebGLTexture | undefined, skyB: WebGLFramebuffer | null = null, sw = 0, sh = 0, scale = 1
  const HOR = .345
  function resize() {
    const d = Math.min(devicePixelRatio || 1, 2) * scale, w = Math.round((canvas.clientWidth || innerWidth) * d), h = Math.round((canvas.clientHeight || innerHeight) * d)
    if (w === W && h === H) return
    W = canvas.width = w; H = canvas.height = h; aspect = w / h; unit = h
    const fine = Math.min(.8, 1150 / h)   // 天空本来就软，不必和屏幕一样细
    sw = Math.round(w * fine); sh = Math.round(h * fine * (1 - HOR))
    if (skyT) { gl.deleteTexture(skyT); gl.deleteFramebuffer(skyB) }
    const hdr = gl.getExtension('EXT_color_buffer_float') || gl.getExtension('EXT_color_buffer_half_float')
    skyT = hdr ? texture(sw, sh, gl.RGBA, gl.HALF_FLOAT, gl.RGBA16F) : texture(sw, sh, gl.RGBA, gl.UNSIGNED_BYTE, gl.RGBA8)
    skyB = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, skyB); gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, skyT, 0)
  }

  let shown = now, want = 0, hour = 0, time = 12, last = 0, trainAt = 0, trainOn = 0, asked = 0, frames = 0, slow = .016
  const rings = new Float32Array(20)
  const bind = (n: number, t: WebGLTexture, u: WebGLUniformLocation | null) => { gl.activeTexture(gl.TEXTURE0 + n); gl.bindTexture(gl.TEXTURE_2D, t); gl.uniform1i(u, n) }

  function draw() {
    resize()
    const h = ((hour % 24) + 24) % 24, [zen, mid, low, sunc, lit, shade] = tones(h) as [number[], number[], number[], number[], number[], number[]]
    const tallScreen = aspect < 1, half = aspect / 2
    // 太阳从右边升起，走到左边落下；月亮跟在后面
    const day = (h - 6) / 12.45, sun = [mix(half * .78, -half * .30, clamp(day, -.2, 1.2)), HOR + Math.sin(clamp(day, -.2, 1.2) * Math.PI) * .74]
    const n = clamp(((h - 18.2 + 30) % 24 - 6) / 11.6, -.1, 1.1), moon = [tallScreen ? mix(half * .62, -half * .30, n) : mix(half * .12, -half * .74, n), HOR + Math.sin(n * Math.PI) * (tallScreen ? .47 : .42) - .02]
    const moonW = 1 - step(4.4, 5.3, h) * (1 - step(19, 20, h)), big = tallScreen ? .66 : 1
    const stars = 1 - step(4.4, 5.7, h) * (1 - step(18.7, 20.1, h)), lamp = 1 - step(6, 7.2, h) * (1 - step(16.9, 18.3, h))
    const front = step(7, 11, h) * (1 - step(14.5, 17.4, h)), s = tallScreen ? .036 : .043
    const px = tallScreen ? half * .97 - 13.1 * s : Math.max(-half * .86, -.80), P = [px, .205, plat.w * s, plat.h * s], cs = s * .56, C = [0, .278, car.w * cs, car.h * cs]
    const common = { aspect, time, hor: HOR, stars, moonLit: moonPhase(shown), sun, moon, zen, mid, low, sunc, lit, shade, moonW }
    gl.bindVertexArray(none)
    gl.bindFramebuffer(gl.FRAMEBUFFER, skyB); gl.viewport(0, 0, sw, sh); gl.useProgram(skyP.p)
    set(skyP, { ...common, big, frontal: mix(.16, .30, front), drift: [time * .0016, (tallScreen ? -1.66 * big + half * .52 : -1.30) - time * .0004] })
    bind(0, c0, skyP.u('c0')); bind(1, c1, skyP.u('c1')); bind(2, c2, skyP.u('c2')); gl.drawArrays(gl.TRIANGLES, 0, 3)
    gl.bindFramebuffer(gl.FRAMEBUFFER, null); gl.viewport(0, 0, W, H); gl.useProgram(endP.p)
    set(endP, { ...common, lamp, front, snow: winter ? .9 * lamp : 0, trainX: trainAt, trainOn, unit, look: [0, 0], plat: P, car: C, lampAt: [P[0] + 9.4 * s, P[1] + 4.36 * s] })
    gl.uniform4fv(endP.u('rings'), rings)
    bind(0, skyT!, endP.u('skyT')); bind(1, pa, endP.u('platA')); bind(2, pe, endP.u('platE')); bind(3, ca, endP.u('carA')); bind(4, ce, endP.u('carE')); gl.drawArrays(gl.TRIANGLES, 0, 3)
  }

  function frame(t: number) {
    const dt = last ? Math.min(.1, (t - last) / 1000) : .016; last = t; time += dt
    hour += (want - hour) * (1 - Math.exp(-dt * 1.5))
    const width = car.w * (aspect < 1 ? .036 : .043) * .56
    if (!trainOn) { trainOn = 1; trainAt = aspect / 2 - width * .1 }
    trainAt -= dt * .12
    draw()
    // 画不动就把画面缩小一点，保住流畅
    if (++frames > 40) { slow = mix(slow, dt, .06); if (slow > .024 && scale > .5) { scale *= .85; frames = 0; slow = .016 } }
    asked = requestAnimationFrame(frame)
  }
  const redraw = () => draw()
  /** 天色从两个多小时前走到现在；still 时直接停在现在。 */
  function cue(at: Date, still: boolean) {
    shown = at; want = at.getHours() + at.getMinutes() / 60; hour = still ? want : want - 2.6
    time = 12; last = trainOn = frames = 0; slow = .016
  }
  function stop() {
    cancelAnimationFrame(asked); asked = 0
    removeEventListener('resize', redraw)
    // 画布和天空的缓冲最占显存，收起时先还回去。
    if (skyT) { gl.deleteTexture(skyT); gl.deleteFramebuffer(skyB); skyT = undefined }
    W = H = canvas.width = canvas.height = 1
  }
  // 先在后台画好第一帧，等显卡真的画完再交出去，盖上来时才不会顿一下。
  cue(now, false); draw()
  const fence = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0)
  gl.flush()
  while (fence && !gl.isContextLost() && gl.clientWaitSync(fence, 0, 0) === gl.TIMEOUT_EXPIRED) await pause(12)
  if (gl.isContextLost()) throw new Error('WebGL context lost')
  return {
    canvas,
    start(at, still) {
      cue(at, still)
      if (still) { draw(); addEventListener('resize', redraw) } else frame(performance.now())
    },
    stop,
    drop() { stop(); gl.getExtension('WEBGL_lose_context')?.loseContext() },
    get lost() { return gl.isContextLost() },
  }
}

/** 收起后留五分钟，回首页时马上能放；再久就还显存。 */
const KEEP_MS = 5 * 60 * 1000
let ready: Promise<Station> | undefined
let release: ReturnType<typeof setTimeout> | undefined

export async function warmStation(): Promise<Station> {
  clearTimeout(release)
  ready ??= prepare(new Date())
  try {
    const station = await ready
    if (!station.lost) return station
    ready = undefined
    return await (ready = prepare(new Date()))
  } catch (cause) {
    ready = undefined
    throw cause
  }
}

export function parkStation(station: Station) {
  station.stop()
  clearTimeout(release)
  release = setTimeout(() => { ready = undefined; station.drop() }, KEEP_MS)
}

const DIGITS = '〇一二三四五六七八九'
const inWords = (n: number) => n < 11 ? n === 10 ? '十' : DIGITS[n]! : n < 20 ? '十' + (n % 10 ? DIGITS[n % 10] : '') : DIGITS[Math.floor(n / 10)] + '十' + (n % 10 ? DIGITS[n % 10] : '')

/** 十二月二十三日　星期三 */
export function stationDate(date: Date) {
  return `${inWords(date.getMonth() + 1)}月${inWords(date.getDate())}日　星期${'日一二三四五六'[date.getDay()]}`
}
