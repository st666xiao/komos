import { api } from './client'
import { fullPage, type Book } from './books'
import type { EpubLocator } from '../lib/epub'

export interface ReaderPage {
  number: number
  fileName: string
  mediaType: string
  width: number | null
  height: number | null
  frame?: string
}

interface Link { href: string; type: string; title?: string; children?: Link[] }
interface Manifest {
  metadata: { rendition?: { layout: string } }
  readingOrder: Link[]
  toc?: Link[]
}

function path(id: string) {
  return '/api/v1/books/' + encodeURIComponent(id)
}

function publication(id: string, format: 'pdf' | 'epub', signal: AbortSignal) {
  return api<Manifest>(path(id) + '/manifest/' + format, {
    signal, headers: { Accept: 'application/webpub+json' },
  })
}

export async function loadPublication(book: Book, signal: AbortSignal) {
  const { id, media } = book
  const pdf = media.mediaType === 'application/pdf'
  const epub = media.mediaType === 'application/epub+zip'
  const manifest = pdf || epub ? await publication(id, pdf ? 'pdf' : 'epub', signal) : undefined
  if (epub && !media.epubDivinaCompatible && manifest?.metadata.rendition?.layout !== 'fixed') return null

  const frameOnly = epub && !media.epubDivinaCompatible
  const positions = epub ? (await api<{ positions: EpubLocator[] }>(path(id) + '/positions', {
    signal, headers: { Accept: 'application/vnd.readium.position-list+json' },
  })).positions : []
  const pages = frameOnly
    ? manifest!.readingOrder.map((link, index): ReaderPage => {
      const frame = new URL(link.href, location.origin).pathname
      if (!frame.startsWith(path(id) + '/resource/')) throw new Error('Invalid publication resource')
      return { number: index + 1, fileName: frame.split('/').at(-1) ?? '', mediaType: link.type, width: null, height: null, frame }
    })
    : await api<ReaderPage[]>(path(id) + '/pages', { signal })
  if (pdf && manifest!.readingOrder.length !== pages.length) throw new Error('Invalid PDF reading order')
  function chapterLinks(links: Link[]): { page: number; title: string }[] {
    return links.flatMap(link => {
      const order = manifest!.readingOrder.findIndex(item => item.href.split('#')[0] === link.href?.split('#')[0])
      const children = chapterLinks(link.children ?? [])
      return order >= 0 && link.title && order < pages.length ? [{ page: order + 1, title: link.title }, ...children] : children
    })
  }
  return { pages, positions, frameOnly, pdf, chapters: chapterLinks(manifest?.toc ?? []) }
}

export function putProgression(id: string, locator: EpubLocator, modified: string) {
  return api<void>(path(id) + '/progression', {
    method: 'PUT', keepalive: true,
    json: { modified, locator, device: { id: 'komga-rs-web', name: 'Komga 网页' } },
  })
}

export function getProgression(id: string, signal: AbortSignal) {
  return api<{ locator: EpubLocator; modified: string } | undefined>(path(id) + '/progression', { signal, cache: 'no-store' })
}

export function pageAddress(id: string, page: number, convert = false) {
  return fullPage(id, page) + '?contentNegotiation=false' + (convert ? '&convert=jpeg' : '')
}

export async function imageFile(id: string, page: ReaderPage, convert = false, originalPdf = false) {
  const response = await fetch(originalPdf ? fullPage(id, page.number) + '/raw' : pageAddress(id, page.number, convert))
  if (!response.ok) throw new Error('Page request failed')
  return new File([await response.blob()], originalPdf || convert ? page.fileName.replace(/\.[^.]+$/, '') + (originalPdf ? '.pdf' : '.jpg') : page.fileName, {
    type: response.headers.get('content-type') ?? page.mediaType,
  })
}

function sessionPath(id: string) {
  return '/api/rr/v1/books/' + encodeURIComponent(id) + '/read-sessions'
}

export function beginSession(id: string, page: number) {
  return api<{ id: string }>(sessionPath(id), { method: 'POST', json: { page } })
}

export function trackSession(id: string, session: string, page: number, end = false) {
  const path = sessionPath(id) + '/' + encodeURIComponent(session)
  return api(path + (end ? '/end' : ''), { method: end ? 'POST' : 'PATCH', json: { page }, keepalive: end })
}
