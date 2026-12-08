import { api } from './client'
import type { EpubPosition, RawWebPubManifest } from '../lib/epub'

function bookPath(id: string) {
  return '/api/v1/books/' + encodeURIComponent(id)
}

export function getEpubManifest(id: string, signal?: AbortSignal) {
  return api<RawWebPubManifest>(bookPath(id) + '/manifest/epub', {
    signal,
    headers: { Accept: 'application/webpub+json' },
  })
}

export async function getEpubPositions(id: string, signal?: AbortSignal): Promise<EpubPosition[]> {
  const data = await api<{ total: number; positions: EpubPosition[] }>(bookPath(id) + '/positions', {
    signal,
    headers: { Accept: 'application/vnd.readium.position-list+json' },
  })
  return data.positions ?? []
}

export function getFontFamilies(signal?: AbortSignal) {
  return api<string[]>('/api/v1/fonts/families', { signal })
}

export function fontCssUrl(family: string, origin = location.origin) {
  return `${origin.replace(/\/$/, '')}/api/v1/fonts/resource/${encodeURIComponent(family)}/css`
}

export async function fetchEpubResourceText(id: string, relativeHref: string, signal?: AbortSignal): Promise<string> {
  const clean = relativeHref.split('#')[0]
  const encodedPath = clean.split('/').map(part => encodeURIComponent(decodeURIComponentSafe(part))).join('/')
  const response = await fetch(`${bookPath(id)}/resource/${encodedPath}`, {
    signal,
    credentials: 'same-origin',
  })
  if (!response.ok) throw new Error(`HTTP ${response.status}`)
  return response.text()
}

function decodeURIComponentSafe(value: string): string {
  try {
    return decodeURIComponent(value)
  } catch {
    return value
  }
}

