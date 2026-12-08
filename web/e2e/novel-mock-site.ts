import { createServer, type IncomingMessage, type ServerResponse } from 'node:http'

const PNG_1X1 = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==',
  'base64',
)

export interface MockNovelSite {
  baseUrl: string
  extraChaptersA: number
  lastSearchRequests: string[]
  setExtraChaptersA: (n: number) => void
  close: () => Promise<void>
  buildPrimarySources: () => Record<string, unknown>[]
  buildFakeTocSource: () => Record<string, unknown>
  buildShortFakeTocSource: () => Record<string, unknown>
  buildImportTestBundle: () => Record<string, unknown>[]
}

function readBody(req: IncomingMessage): Promise<string> {
  return new Promise(resolve => {
    const chunks: Buffer[] = []
    req.on('data', chunk => chunks.push(Buffer.from(chunk)))
    req.on('end', () => resolve(Buffer.concat(chunks).toString('utf8')))
  })
}

function sendHtml(res: ServerResponse, html: string, status = 200) {
  res.writeHead(status, { 'Content-Type': 'text/html; charset=utf-8' })
  res.end(html)
}

export async function startMockNovelSite(): Promise<MockNovelSite> {
  let extraChaptersA = 0
  const lastSearchRequests: string[] = []

  const server = createServer(async (req, res) => {
    const reqUrl = new URL(req.url ?? '/', 'http://127.0.0.1')
    const path = reqUrl.pathname

    if (path === '/captcha.png') {
      res.writeHead(200, { 'Content-Type': 'image/png' })
      res.end(PNG_1X1)
      return
    }

    if (path === '/login' && req.method === 'POST') {
      const body = await readBody(req)
      if (body.includes('user=reader2026') && body.includes('pass=secret123') && body.includes('captcha=K7Q4')) {
        res.writeHead(200, {
          'Content-Type': 'text/plain; charset=utf-8',
          'Set-Cookie': 'session=novel_ok_token; Path=/',
        })
        res.end('ok')
      } else {
        res.writeHead(401, { 'Content-Type': 'text/plain; charset=utf-8' })
        res.end('invalid login')
      }
      return
    }

    if (path === '/search') {
      const site = reqUrl.searchParams.get('site') ?? 'a'
      const q = reqUrl.searchParams.get('q') ?? ''
      lastSearchRequests.push(`${site}:${q}`)

      if (site === 'fail') {
        sendHtml(res, '<div class="err">upstream 500</div>', 500)
        return
      }

      if (site === 'slow') {
        await new Promise(resolve => setTimeout(resolve, 4500))
      } else if (site === 'b') {
        const delayMs = Number(reqUrl.searchParams.get('delayMs') ?? '80')
        if (delayMs > 0) {
          await new Promise(resolve => setTimeout(resolve, delayMs))
        }
      }

      if (site === 'login') {
        const cookie = req.headers.cookie ?? ''
        if (!cookie.includes('session=novel_ok_token')) {
          sendHtml(res, '<div class="empty">请先登录</div>', 401)
          return
        }
      }

      if (site === 'captcha') {
        const code = reqUrl.searchParams.get('code') ?? ''
        if (code !== 'K7Q4') {
          sendHtml(res, '<div class="empty">验证码错误</div>', 403)
          return
        }
      }

      const latestNum = site === 'a' ? 120 + extraChaptersA : 121
      const latestText = `第 ${latestNum} 章`
      const hitAuthor = site === 'fake' || site === 'fake_short' ? (q || '蛊真人') : '蛊真人'
      const extraBook = site === 'a'
        ? `<div class="book">
            <a class="name" href="/book/2?site=${site}">${q}同人外传</a>
            <span class="author">同人作者</span>
            <span class="latest">第 18 章</span>
            <span class="intro">同人测试条目，用于验证只看书名完全一样筛选。</span>
          </div>`
        : ''

      sendHtml(
        res,
        `<div class="list">
          <div class="book">
            <a class="name" href="/book/1?site=${site}">${q || '蛊真人'}</a>
            <span class="author">${hitAuthor}</span>
            <span class="latest">${latestText}</span>
            <span class="intro">重生、蛊虫与修行的长篇故事。</span>
          </div>
          ${extraBook}
        </div>`,
      )
      return
    }

    if (path === '/explore/xuanhuan' || path === '/explore/xianxia') {
      const kind = path.endsWith('xianxia') ? '仙侠' : '玄幻'
      const page = Number(reqUrl.searchParams.get('page') ?? '1')
      const sort = reqUrl.searchParams.get('sort') ?? '人气'
      if (page > 2) {
        sendHtml(res, '<div class="list"></div>')
        return
      }
      const start = (page - 1) * 4 + 1
      const rows = Array.from({ length: 4 }, (_, i) => {
        const idx = start + i
        return `<div class="book">
          <a class="name" href="/book/${idx}?site=a">${kind}作品${idx}</a>
          <span class="author">作者${idx}</span>
          <span class="latest">第 ${idx * 10} 章 · ${sort}</span>
          <span class="intro">来自发现分页 ${page} 的测试简介。</span>
        </div>`
      }).join('')
      sendHtml(res, `<div class="list">${rows}</div>`)
      return
    }

    if (path.startsWith('/book/') && !path.endsWith('/toc')) {
      const site = reqUrl.searchParams.get('site') ?? 'a'
      const id = path.split('/')[2] ?? '1'
      const title = id === '1' ? '蛊真人' : `发现书目${id}`
      sendHtml(
        res,
        `<html>
          <h1 class="title">${title}</h1>
          <div class="author">蛊真人</div>
          <div class="kind">玄幻,东方玄幻</div>
          <img class="cover" src="/captcha.png" />
          <div class="intro">一个关于重生、蛊虫与修行的长篇故事。</div>
          <a class="toc" href="/book/${id}/toc?site=${site}">目录</a>
        </html>`,
      )
      return
    }

    if (path.endsWith('/toc')) {
      const site = reqUrl.searchParams.get('site') ?? 'a'
      if (site === 'fake') {
        const fakeParts = Array.from({ length: 120 }, (_, idx) => {
          const n = idx + 1
          return `<li><a href="/ch/${site}/${n}">第 ${n} 章</a></li>`
        })
        sendHtml(res, `<ul id="toc">${fakeParts.join('')}</ul>`)
        return
      }
      if (site === 'fake_short') {
        const fakeParts = Array.from({ length: 3 }, (_, idx) => {
          const n = idx + 1
          return `<li><a href="/ch/${site}/${n}">高清壁纸图集${n}</a></li>`
        })
        sendHtml(res, `<ul id="toc">${fakeParts.join('')}</ul>`)
        return
      }
      const total = site === 'a' ? 120 + extraChaptersA : 120
      const parts: string[] = []
      if (site === 'b') {
        parts.push(`<li><a href="/ch/${site}/0">楔子 序幕</a></li>`)
      }
      parts.push('<li class="vol">第一卷 山谷起步</li>')
      for (let i = 1; i <= 60; i++) {
        parts.push(`<li><a href="/ch/${site}/${i}">第 ${i} 章 初入山谷${i}</a></li>`)
      }
      parts.push('<li class="vol">第二卷 青云之上</li>')
      for (let i = 61; i <= total; i++) {
        parts.push(`<li><a href="/ch/${site}/${i}">第 ${i} 章 风云再起${i}</a></li>`)
      }
      sendHtml(res, `<ul id="toc">${parts.join('')}</ul>`)
      return
    }

    if (path.startsWith('/ch/')) {
      const [, , site, idx] = path.split('/')
      const baseParas = [
        `这是来自${site}的第${idx}章正文内容。`,
        `山谷里的雾到了午后才散。他沿着石阶往上走，数着台阶，数到一百零八级的时候停下来，回头看了一眼来路。请记住本站域名测试广告尾巴。`,
        '来路上没有人。这让他松了一口气，又隐隐有些失望——他原本以为，总会有人追上来问一句为什么。',
        '石阶尽头是一座废弃的药庐，门楣上的字已经看不清了。他推门进去，屋里很干净，像是有人每天都来打扫，只是从不在这里过夜。',
        '桌上摆着一只陶碗，碗里的水还是温的。窗外的风换了方向，带进来一股淡淡的苦味，那是山后那片药田在午后才会散出来的味道。',
        '他想起很多年前，也是这样一个午后，有人对他说过一句话。那句话他当时没听懂，后来懂了，却已经没有人可以回答了。',
        '檐角挂着半截风铃，被山风吹得轻轻晃动，却没有发出半点声响，像是铜舌早已被人摘走，只余下空荡荡的铜壳在日影里发暗。',
        '他在墙角翻出一本残破的册子，纸页发黄变脆，边角被虫蛀出了几个小洞。翻到第三页时，夹在里面的半片干枯草叶掉了下来，落在青砖地面上几乎没有声音。',
        '册子上记着些零散的方子，墨迹深浅不一，显然不是同一天写下的。靠后几行字迹尤为潦草，像是写字的人当时正赶着出门，连墨都来不及研匀。',
        '他将草叶夹回原处，把册子收进袖中，又走回门边向外看。山下的林梢已经被夕照染成了暗红，远处炊烟细细地升起来，很快又被晚风吹散。',
        '林间小径拐弯的地方立着一块半人高的界碑，碑面上的刻字早就风化平了，只剩一道浅浅的槽痕。几只归巢的雀鸟停在碑顶，歪着头打量这久无人迹的山坳。',
        '天色暗下来以后，药庐里反倒显得安静得有些过分。他把门闩轻轻合上，在木榻边坐定，听着屋后泉水顺着石槽往下滴落，一声接一声，像是替谁数着时间。',
      ]
      const extraParas = Array.from({ length: 16 }, (_, n) =>
        `夜风掠过第${n + 1}重檐角，山谷深处的松涛起起伏伏，石阶上的青苔在月色里泛出微凉的光，远处的灯火映着半山云气迟迟未散。`,
      )
      const tailPara = '夜里起了露水，瓦檐上很快聚起细密的水珠，偶尔滴落到阶前青石上，发出极轻的一声响。请记住本站域名测试广告尾巴。'
      sendHtml(
        res,
        `<div id="content">${[...baseParas, ...extraParas, tailPara].join('\n')}</div>`,
      )
      return
    }

    res.writeHead(404)
    res.end('not found')
  })

  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve))
  const addr = server.address()
  if (!addr || typeof addr === 'string') throw new Error('failed to bind mock novel server')
  const baseUrl = `http://127.0.0.1:${addr.port}`

  function makeBaseSource(name: string, tag: string, overrides: Record<string, unknown> = {}) {
    const sourceUrl = `${baseUrl}#${tag}`
    return {
      bookSourceName: name,
      bookSourceUrl: sourceUrl,
      bookSourceGroup: '假站测试',
      concurrentRate: '0',
      enabled: true,
      enabledExplore: true,
      lastUpdateTime: 1730000000000,
      searchUrl: `${baseUrl}/search?site=${tag}&q={{key}}`,
      exploreUrl: JSON.stringify([
        { title: '玄幻', url: `${baseUrl}/explore/xuanhuan?page={{page}}` },
        { title: '仙侠', url: `${baseUrl}/explore/xianxia?page={{page}}` },
        { title: '排序', type: 'select', chars: ['人气', '最新'], default: '人气' },
        { title: '换一批', type: 'button', action: 'refresh' },
      ]),
      ruleSearch: {
        bookList: 'div.book',
        name: 'a.name@text',
        author: 'span.author@text',
        lastChapter: 'span.latest@text',
        intro: 'span.intro@text',
        bookUrl: 'a.name@href',
      },
      ruleExplore: {
        bookList: 'div.book',
        name: 'a.name@text',
        author: 'span.author@text',
        lastChapter: 'span.latest@text',
        intro: 'span.intro@text',
        bookUrl: 'a.name@href',
      },
      ruleBookInfo: {
        name: 'h1.title@text',
        author: 'div.author@text',
        kind: 'div.kind@text',
        coverUrl: 'img.cover@src',
        intro: 'div.intro@text',
        tocUrl: 'a.toc@href',
      },
      ruleToc: {
        chapterList: '#toc li',
        chapterName: 'text',
        chapterUrl: 'a@href',
        isVolume: "@js:result.indexOf('第一卷') >= 0 || result.indexOf('第二卷') >= 0",
      },
      ruleContent: {
        content: '#content@text',
      },
      ...overrides,
    }
  }

  return {
    baseUrl,
    get extraChaptersA() {
      return extraChaptersA
    },
    lastSearchRequests,
    setExtraChaptersA(n: number) {
      extraChaptersA = n
    },
    async close() {
      server.closeAllConnections?.()
      await new Promise<void>((resolve, reject) => server.close(err => (err ? reject(err) : resolve())))
    },
    buildPrimarySources() {
      return [
        makeBaseSource('青灯阁', 'a', { customOrder: 0 }),
        makeBaseSource('长街书屋', 'b', { customOrder: 1, exploreUrl: '' }),
        makeBaseSource('松间小说', 'login', {
          customOrder: 2,
          exploreUrl: '',
          loginUrl: `${baseUrl}/login,{"method":"POST","body":"user={{source.getLoginInfoMap().账号}}&pass={{source.getLoginInfoMap().密码}}&captcha={{source.getLoginInfoMap().验证码}}"}`,
          loginUi: [
            { name: '账号', type: 'text' },
            { name: '密码', type: 'password' },
            { name: '验证码', type: 'text' },
          ],
        }),
        makeBaseSource('慢蜗牛书站', 'slow', { customOrder: 3, exploreUrl: '' }),
        makeBaseSource('验证码书站', 'captcha', {
          customOrder: 4,
          exploreUrl: '',
          searchUrl: `${baseUrl}/search?site=captcha&code={{java.getVerificationCode('${baseUrl}/captcha.png')}}&q={{key}}`,
        }),
        makeBaseSource('失效书站', 'fail', { customOrder: 5, exploreUrl: '' }),
      ]
    },
    buildFakeTocSource() {
      return makeBaseSource('假目录图搜', 'fake', {
        customOrder: 0,
        exploreUrl: '',
        ruleToc: {
          chapterList: '#toc li',
          chapterName: 'text',
          chapterUrl: 'a@href',
          isVolume: null,
        },
      })
    },
    buildShortFakeTocSource() {
      return makeBaseSource('百度图搜假源', 'fake_short', {
        customOrder: 0,
        exploreUrl: '',
        ruleToc: {
          chapterList: '#toc li',
          chapterName: 'text',
          chapterUrl: 'a@href',
          isVolume: null,
        },
      })
    },
    buildImportTestBundle() {
      return [
        makeBaseSource('被改名的青灯阁', 'a', { lastUpdateTime: 1730000999000 }),
        makeBaseSource('旧港书局', 'browser', {
          searchUrl: `${baseUrl}/search?site=a&q={{key}},{"webView":true}`,
          exploreUrl: '',
        }),
        {
          bookSourceName: '格式错误源',
          bookSourceUrl: `${baseUrl}#broken`,
          ruleSearch: ['invalid-array'],
        },
      ]
    },
  }
}
