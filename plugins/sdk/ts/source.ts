// Template source plugin, same behaviour as ../rust. Read ../../README.md for the traps.
import { fetchText } from 'rr:source/host-http@0.1.0';
import { Document } from 'rr:source/host-html@0.1.0';
import { md5, hmacSha256, aesDecrypt } from 'rr:source/host-crypto@0.1.0';
import { base64Decode, decodeText, encodeText, hexEncode, urlEncode } from 'rr:source/host-encoding@0.1.0';
import { now } from 'rr:source/host-env@0.1.0';
import * as storage from 'rr:source/host-storage@0.1.0';
import * as secrets from 'rr:source/host-secrets@0.1.0';

const BASE = 'http://site.test';
type Header = [string, string];

// An error must be thrown as `{ payload: { tag, val } }`, the shape host errors arrive in.
const fail = (tag: string, val: string): never => {
  throw Object.assign(new Error(val), { payload: { tag, val } });
};
const utf8 = (text: string): Uint8Array => encodeText(text, 'utf-8');

function check(status: number) {
  if (status === 401) fail('login-required', 'sign in first');
  if (status === 404) fail('not-found', '404');
  if (status !== 200) fail('network', `status ${status}`);
}

function text(url: string, headers: Header[] = []): string {
  const response = fetchText({ method: 'GET', url, headers, body: undefined });
  check(response.status);
  return response.text;
}

// Documents live outside the sandbox and only four may be open, so always release them.
function withDocument<T>(html: string, use: (document: any) => T): T {
  const document = Document.parse(html);
  try {
    return use(document);
  } finally {
    document[Symbol.dispose]?.();
  }
}

const cards = (html: string) =>
  withDocument(html, (document) => ({
    items: document
      .rows('li.card', [
        { css: 'a.t', attr: undefined },
        { css: 'a.t', attr: 'href' },
        { css: 'img.c', attr: 'src' },
        { css: 'small', attr: undefined },
      ])
      .filter((row: any[]) => row[0] != null && row[1]?.startsWith('/book/'))
      .map(([title, href, cover, subtitle]: any[]) => ({
        id: href.slice('/book/'.length),
        title,
        subtitle,
        cover: cover == null ? undefined : BASE + cover,
      })),
    hasMore: document.texts('a.next').length > 0,
  }));

export const source = {
  sections: () => [
    { id: 'latest', title: '最近更新' },
    { id: 'popular', title: '热门' },
  ],
  browse: (section: string, page: number) => cards(text(`${BASE}/list/${urlEncode(section)}?page=${page}`)),
  search(query: string, page: number) {
    try {
      storage.set('last-query', query);
    } catch {
      // Not worth failing a search for.
    }
    return cards(text(`${BASE}/search?page=${page}&q=${urlEncode(query)}`));
  },
  getDetail: (item: string) =>
    withDocument(text(`${BASE}/book/${urlEncode(item)}`), (document) => {
      const first = (css: string) => document.texts(css)[0] ?? fail('parse', css);
      const cover = document.attrs('img.c', 'src')[0];
      return {
        item: { id: item, title: first('h1'), subtitle: undefined, cover: cover == null ? undefined : BASE + cover },
        summary: first('p.sum'),
        authors: document.texts('a.au'),
        tags: document.texts('i.tag'),
        status: document.texts('b.status')[0],
        direction: 'right-to-left',
      };
    }),
  getChapters(item: string) {
    const path = `/api/chapters/${urlEncode(item)}`;
    const time = String(now() / 1000n);
    const signature = hexEncode(hmacSha256(utf8('fake-site-hmac-key'), utf8(`${path}|${time}`)));
    const body = text(BASE + path, [
      ['x-time', time],
      ['x-sign', signature],
    ]);
    return JSON.parse(body).list.map((row: any) => ({
      id: row.id,
      title: row.title,
      group: row.group ?? undefined,
      published: row.at == null ? undefined : BigInt(row.at),
    }));
  },
  getPages(_item: string, chapter: string) {
    const sealed = JSON.parse(text(`${BASE}/api/pages/${urlEncode(chapter)}`));
    const data = base64Decode(sealed.data);
    if (hexEncode(md5(data)) !== sealed.md5) fail('parse', 'md5');
    const plain = aesDecrypt('cbc', utf8('fake-aes-key--16'), utf8('fake-aes-iv---16'), data);
    return JSON.parse(decodeText(plain, 'utf-8')).pages.map((page: any) => ({
      url: BASE + page.u,
      headers: [['referer', `${BASE}/`]],
      tiles: page.t.map((t: number[]) => ({ srcX: t[0], srcY: t[1], dstX: t[2], dstY: t[3], w: t[4], h: t[5] })),
    }));
  },
  login(fields: Header[]) {
    const response = fetchText({
      method: 'POST',
      url: `${BASE}/login`,
      headers: [['content-type', 'application/x-www-form-urlencoded']],
      body: utf8(fields.map(([name, value]) => `${name}=${urlEncode(value)}`).join('&')),
    });
    check(response.status);
    secrets.set('token', response.text);
  },
};
