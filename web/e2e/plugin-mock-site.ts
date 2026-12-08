import { createCipheriv, createHash, createHmac, generateKeyPairSync, sign } from 'node:crypto'
import { readFile } from 'node:fs/promises'
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http'
import { join } from 'node:path'
import { repo } from './server'

export const pluginName = '合成假站（TS）'
export const repoName = '合成插件仓库'
export const pluginWasm = join(repo, 'plugins/fixtures/fake-ts.wasm')
export const pluginManifest = join(repo, 'plugins/fixtures/fake-ts.json')
export const loginQuery = '需要登录的搜索'
export const emptyQuery = '没有匹配的作品'
export const forbiddenQuery = '站点拒绝的搜索'
export const sourceLogin = { user: 'fixture user', password: 'fixture&=密' }

const bands = Buffer.from(
  '89504e470d0a1a0a0000000d49484452000000100000001408020000000b002a20' +
  '0000004a49444154789c95d0311180401004c1b3810d6c60636d60031b242be26db' +
  'c130a095d356927333ba586c14a29076f4a397852cac19d520e92520eae947270a' +
  '6948323a51cccbf5652f001b417eab04edb41070000000049454e44ae426082', 'hex',
)
const tiles = Array.from({ length: 10 }, (_, band) => [0, (9 - band) * 2, 0, band * 2, 16, 2])

function pages() {
  const cipher = createCipheriv('aes-128-cbc', 'fake-aes-key--16', 'fake-aes-iv---16')
  const ciphertext = Buffer.concat([cipher.update(JSON.stringify({
    pages: [
      { u: '/img/0.png', t: tiles },
      { u: '/img/1.png', t: [] },
      { u: '/img/2.png', t: [] },
      { u: '/img/3.png', t: [] },
    ],
  })), cipher.final()])
  return { md5: createHash('md5').update(ciphertext).digest('hex'), data: ciphertext.toString('base64') }
}

function htmlText(value: string) {
  return value.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')
}

function cards(label: string, page: number, hasMore: boolean) {
  const title = htmlText(label)
  return `<ul>
    <li class="card"><a class="t" href="/book/b${page}-0">${title} ${page}-0</a>
      <img class="c" src="/img/0.png"><small>副标题</small></li>
    <li class="card"><a class="t" href="/book/b${page}-1">${title} ${page}-1</a></li>
  </ul>${hasMore ? `<a class="next" href="?page=${page + 1}">下一页</a>` : ''}`
}

function send(response: ServerResponse, status: number, body: string | Buffer = '', contentType = 'text/plain; charset=utf-8') {
  response.writeHead(status, { 'Content-Type': contentType }).end(body)
}

function json(response: ServerResponse, data: unknown) {
  send(response, 200, JSON.stringify(data), 'application/json')
}

function signedChapters(request: IncomingMessage, path: string) {
  const time = request.headers['x-time']
  if (typeof time !== 'string' || !/^\d+$/.test(time)) return false
  const signature = createHmac('sha256', 'fake-site-hmac-key').update(`${path}|${time}`).digest('hex')
  return request.headers['x-sign'] === signature
}

async function serveSource(request: IncomingMessage, response: ServerResponse, url: URL) {
  const path = url.pathname
  const host = request.headers.host
  if (host === 'cdn.img.test' && path === '/img/1.png') {
    return send(response, 200, bands, 'image/png')
  }
  if (host !== 'site.test') return send(response, 404)
  const loggedIn = request.headers.cookie?.split(';').some(cookie => cookie.trim() === 'session=fixture')
  if (request.method === 'POST' && path === '/login') {
    const parts: Buffer[] = []
    for await (const part of request) parts.push(part)
    const fields = new URLSearchParams(Buffer.concat(parts).toString())
    if (fields.get('user') !== sourceLogin.user || fields.get('password') !== sourceLogin.password) {
      return send(response, 401)
    }
    response.setHeader('Set-Cookie', 'session=fixture; Path=/; HttpOnly')
    return send(response, 200, 'fixture-token')
  }
  if (request.method !== 'GET') return send(response, 405)

  const page = Number(url.searchParams.get('page'))
  if (path === '/list/latest' || path === '/list/popular') {
    return send(response, 200, cards(path.slice('/list/'.length), page, page === 1), 'text/html; charset=utf-8')
  }
  if (path === '/search') {
    const query = url.searchParams.get('q') ?? ''
    if (query === forbiddenQuery) return send(response, 403)
    if (query === loginQuery && !loggedIn) return send(response, 401)
    return send(response, 200, query === emptyQuery ? '<ul></ul>' : cards(query, page, page === 1), 'text/html; charset=utf-8')
  }
  if (path.startsWith('/book/')) {
    const id = decodeURIComponent(path.slice('/book/'.length))
    if (id === 'missing') return send(response, 404)
    if (id === 'locked' && !loggedIn) return send(response, 401)
    return send(response, 200, `<h1>合成作品 ${htmlText(id)}</h1><img class="c" src="/img/0.png">
      <p class="sum">合成简介</p><a class="au">作者甲</a><a class="au">作者乙</a>
      <i class="tag">冒险</i><i class="tag">测试</i><b class="status">连载中</b>`, 'text/html; charset=utf-8')
  }
  if (path.startsWith('/api/chapters/')) {
    if (!signedChapters(request, path)) return send(response, 403)
    return json(response, { list: [
      { id: 'c1', title: '第 1 话', group: '卷一', at: 1_700_000_000 },
      { id: 'c2', title: '第 2 话', group: '卷一', at: 1_700_086_400 },
    ] })
  }
  if (path.startsWith('/api/pages/')) return json(response, pages())
  if (path === '/img/1.png') {
    return response.writeHead(302, { Location: 'http://cdn.img.test/img/1.png' }).end()
  }
  if (/^\/img\/[023]\.png$/.test(path)) return send(response, 200, bands, 'image/png')
  send(response, 404)
}

export async function startPluginMockSite() {
  const manifest = JSON.parse(await readFile(pluginManifest, 'utf8'))
  const wasm = await readFile(pluginWasm)
  const { publicKey, privateKey } = generateKeyPairSync('ed25519')
  const keyBytes = publicKey.export({ type: 'spki', format: 'der' }).subarray(-32)
  let index: Buffer
  let signature: string

  function publish(serial: number, version: string, extraDomains: string[] = []) {
    index = Buffer.from(JSON.stringify({
      schema: 1, serial, plugins: [{
        manifest: {
          ...manifest, version,
          permissions: { ...manifest.permissions, domains: [...manifest.permissions.domains, ...extraDomains] },
        },
        wasm: 'source.wasm',
      }],
    }))
    signature = sign(null, index, privateKey).toString('base64')
  }

  publish(1, manifest.version)
  const site = createServer((request, response) => {
    const url = new URL(request.url ?? '/', 'http://site.test')
    if (request.headers.host === 'repo.test' && request.method === 'GET') {
      switch (url.pathname) {
        case '/repo.json': return json(response, { schema: 1, name: repoName, publicKey: keyBytes.toString('base64') })
        case '/index.json': return send(response, 200, index, 'application/json')
        case '/index.json.sig': return send(response, 200, signature)
        case '/source.wasm': return send(response, 200, wasm, 'application/wasm')
        default: return send(response, 404)
      }
    }
    void serveSource(request, response, url).catch(() => send(response, 500))
  })
  await new Promise<void>((resolve, reject) => {
    site.once('error', reject)
    site.listen(0, '127.0.0.1', resolve)
  })
  const address = site.address()
  if (!address || typeof address === 'string') throw new Error('假站缺少 TCP 监听地址')
  return {
    hosts: ['site.test', 'cdn.img.test', 'repo.test'].map(host => `${host}=127.0.0.1:${address.port}`).join(','),
    repoUrl: 'http://repo.test/',
    publish,
    close: () => new Promise<void>((resolve, reject) => site.close(error => error ? reject(error) : resolve())),
  }
}
