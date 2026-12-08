import type { Book } from '../api/books'
import type { HomeArtItem } from '../api/home'
import type { PinnedPage } from '../api/personal'

export interface HomeLeadView {
  sourceType: 'pin' | 'art' | 'cover'
  src: string
  page?: number
  isCover: boolean
  width: number
  height: number
}

export interface LeadUrlBuilders {
  bookThumbnail: (id: string) => string
  pageThumbnail: (id: string, page: number) => string
  fullPage: (id: string, page: number) => string
}

const defaultUrls: LeadUrlBuilders = {
  bookThumbnail: id => `/api/v1/books/${encodeURIComponent(id)}/thumbnail`,
  pageThumbnail: (id, page) => `/api/v1/books/${encodeURIComponent(id)}/pages/${page}/thumbnail`,
  fullPage: (id, page) => `/api/v1/books/${encodeURIComponent(id)}/pages/${page}`,
}

export function formatLocalDay(date: Date): string {
  const y = date.getFullYear()
  const m = String(date.getMonth() + 1).padStart(2, '0')
  const d = String(date.getDate()).padStart(2, '0')
  return `${y}-${m}-${d}`
}

export function resolveHomeLead(input: {
  featuredPin?: PinnedPage
  artLead?: HomeArtItem | null
  leadBook?: Book
  canStreamPage: boolean
  urls?: LeadUrlBuilders
}): HomeLeadView | null {
  const { featuredPin, artLead, leadBook, canStreamPage, urls = defaultUrls } = input
  if (featuredPin && leadBook) {
    return {
      sourceType: 'pin',
      src: urls.pageThumbnail(featuredPin.bookId, featuredPin.page),
      page: featuredPin.page,
      isCover: false,
      width: featuredPin.width || 960,
      height: featuredPin.height || 640,
    }
  }
  if (artLead && leadBook) {
    const src = artLead.kind === 'wide' && canStreamPage
      ? `${urls.fullPage(artLead.bookId, artLead.page)}?contentNegotiation=false`
      : urls.pageThumbnail(artLead.bookId, artLead.page)
    return {
      sourceType: 'art',
      src,
      page: artLead.page,
      isCover: false,
      width: artLead.width || 960,
      height: artLead.height || 640,
    }
  }
  if (leadBook) {
    return {
      sourceType: 'cover',
      src: urls.bookThumbnail(leadBook.id),
      page: undefined,
      isCover: true,
      width: 960,
      height: 640,
    }
  }
  return null
}

export function selectArtPoolItems(
  pool: readonly HomeArtItem[],
  shownPins: readonly Pick<PinnedPage, 'bookId' | 'page'>[],
  max = 4,
): HomeArtItem[] {
  const pinKeys = new Set(shownPins.map(pin => `${pin.bookId}:${pin.page}`))
  return pool.filter(item => !pinKeys.has(`${item.bookId}:${item.page}`)).slice(0, max)
}

export function artBadgeKey(
  item: Pick<HomeArtItem, 'kind' | 'isColor'>,
): 'artWideColor' | 'artColorPage' | 'artWidePage' | 'artPage' {
  if (item.kind === 'wide' && item.isColor) return 'artWideColor'
  if (item.isColor) return 'artColorPage'
  if (item.kind === 'wide') return 'artWidePage'
  return 'artPage'
}
