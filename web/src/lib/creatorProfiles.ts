import type { CreatorKind, CreatorLink, CreatorProfile, ProfileCandidate } from '../api/creators'

export interface FormattedCreatorLink {
  site: string
  handle: string
  href: string
}

export function creatorInitial(name: string): string {
  const trimmed = name.trim()
  if (!trimmed) return '?'
  const [first] = Array.from(trimmed)
  return first ? first.toUpperCase() : '?'
}

function stripWww(host: string): string {
  return host.toLowerCase().replace(/^www\./, '')
}

function trimPath(pathname: string): string {
  return pathname.replace(/^\/+|\/+$/g, '')
}

export function formatCreatorLink(link: CreatorLink): FormattedCreatorLink | null {
  let parsed: URL
  try {
    parsed = new URL(link.url.trim())
  } catch {
    return null
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    return null
  }

  const host = stripWww(parsed.hostname)
  const path = trimPath(parsed.pathname)
  const segments = path ? path.split('/').filter(Boolean) : []
  const href = parsed.toString()

  if (host === 'x.com' || host === 'twitter.com' || host === 'mobile.twitter.com') {
    const user = segments[0]?.replace(/^@/, '')
    return {
      site: 'X',
      handle: user ? `@${user}` : host,
      href,
    }
  }

  if (host === 'pixiv.me') {
    return {
      site: 'Pixiv',
      handle: segments[0] || host,
      href,
    }
  }

  if (host === 'pixiv.net' || host.endsWith('.pixiv.net')) {
    const usersIdx = segments.indexOf('users')
    if (usersIdx >= 0 && segments[usersIdx + 1]) {
      return { site: 'Pixiv', handle: `users/${segments[usersIdx + 1]}`, href }
    }
    const idParam = parsed.searchParams.get('id')
    if (parsed.pathname === '/member.php' && idParam) {
      return { site: 'Pixiv', handle: `users/${idParam}`, href }
    }
    return { site: 'Pixiv', handle: path || host, href }
  }

  if (host === 'fanbox.cc' || host.endsWith('.fanbox.cc')) {
    const sub = host.endsWith('.fanbox.cc') ? host.slice(0, -'.fanbox.cc'.length) : ''
    const handle = sub && sub !== 'www'
      ? sub
      : segments[0] || host
    return { site: 'Fanbox', handle, href }
  }

  if (host === 'skeb.jp') {
    const handle = segments[0]
      ? (segments[0].startsWith('@') ? segments[0] : `@${segments[0]}`)
      : host
    return { site: 'Skeb', handle, href }
  }

  if (host === 'dlsite.com' || host.endsWith('.dlsite.com')) {
    const makerMatch = parsed.pathname.match(/maker_id\/(RG\d+)/i)
    const idMatch = makerMatch || parsed.pathname.match(/(RG\d+|RJ\d+)/i)
    return { site: 'DLsite', handle: idMatch ? idMatch[1].toUpperCase() : (path || host), href }
  }

  if (host === 'melonbooks.co.jp' || host.endsWith('.melonbooks.co.jp')) {
    const circleId = parsed.searchParams.get('circle_id')
    if (circleId) {
      return { site: 'Melonbooks', handle: `circle ${circleId}`, href }
    }
    return { site: 'Melonbooks', handle: path || host, href }
  }

  if (host === 'fantia.jp') {
    return { site: 'Fantia', handle: path || host, href }
  }

  if (host === 'booth.pm' || host.endsWith('.booth.pm')) {
    const sub = host.endsWith('.booth.pm') ? host.slice(0, -'.booth.pm'.length) : ''
    return { site: 'BOOTH', handle: sub || path || host, href }
  }

  if (host === 'ec.toranoana.jp' || host === 'toranoana.jp' || host.endsWith('.toranoana.jp')) {
    return { site: '虎之穴', handle: path || host, href }
  }

  if (host === 'ci-en.dlsite.com') {
    return { site: 'Ci-en', handle: path || host, href }
  }

  if (host === 'patreon.com') {
    return { site: 'Patreon', handle: segments[0] || host, href }
  }

  if (host === 'bsky.app') {
    return { site: 'Bluesky', handle: segments[1] || path || host, href }
  }

  const label = link.label.trim()
  const site = label && label.toLowerCase() !== 'link' ? label : host
  const shortPath = segments.slice(0, 2).join('/')
  return {
    site,
    handle: shortPath || host,
    href,
  }
}

function sourceBaseLabel(source: string | null): string {
  if (source === 'user') return '我的资料库'
  if (source === 'pixiv') return 'Pixiv'
  if (source === 'ehtag') return 'EhTag 词库'
  return source || '未知来源'
}

function sourceFullLabel(source: string | null, detail: string | null): string {
  const base = sourceBaseLabel(source)
  if (source === 'user' && detail && detail !== 'api' && detail !== 'manual') {
    return `${base}（${detail}）`
  }
  return base
}

function extractDateOnly(raw: string | null | undefined): string {
  if (!raw) return ''
  const match = raw.match(/^(\d{4}-\d{2}-\d{2})/)
  return match ? match[1] : ''
}

export function formatProfileAttribution(profile: CreatorProfile | null | undefined): string {
  if (!profile || !profile.hasProfile) return ''

  const entries: {
    field: string
    source: string
    detail: string | null
    date: string
  }[] = []

  if (profile.bio && profile.bioSource) {
    entries.push({
      field: '简介',
      source: profile.bioSource,
      detail: profile.bioSourceDetail,
      date: extractDateOnly(profile.bioUpdatedAt),
    })
  }
  if (profile.links.length > 0 && profile.linksSource) {
    entries.push({
      field: '链接',
      source: profile.linksSource,
      detail: profile.linksSourceDetail,
      date: extractDateOnly(profile.linksUpdatedAt),
    })
  }
  if (profile.avatarUrl && profile.avatarSource) {
    entries.push({
      field: '头像',
      source: profile.avatarSource,
      detail: profile.avatarSourceDetail,
      date: extractDateOnly(profile.avatarUpdatedAt),
    })
  }

  if (!entries.length) return ''

  const latestDate = entries
    .map(e => e.date)
    .filter(Boolean)
    .sort()
    .at(-1) ?? ''

  const first = entries[0]
  const allSame = entries.every(
    e => e.source === first.source && (e.detail ?? '') === (first.detail ?? ''),
  )

  const body = allSame
    ? sourceFullLabel(first.source, first.detail)
    : entries.map(e => `${e.field}：${sourceBaseLabel(e.source)}`).join(' · ')

  return latestDate ? `资料来源：${body} · ${latestDate}` : `资料来源：${body}`
}

export function formatCandidateReasons(candidate: ProfileCandidate, kind: CreatorKind): string {
  const parts: string[] = []
  if (candidate.reasons.includes('exact_name')) {
    parts.push('名字完全一致')
  } else if (candidate.reasons.includes('similar_name')) {
    parts.push('名字相近')
  }

  const sites: string[] = []
  if (candidate.hasPixiv) sites.push('Pixiv')
  if (candidate.hasX) sites.push('X')
  if (sites.length) {
    parts.push(`有 ${sites.join('、')}`)
  }

  if (kind === 'author') {
    if (candidate.sharedCircles.length) {
      parts.push(`词库含社团「${candidate.sharedCircles[0]}」`)
    } else if (!candidate.reasons.includes('exact_name')) {
      parts.push('没有共同社团')
    }
  }

  return parts.join(' · ')
}

export function formatProfileDateTime(iso: string | null | undefined): string {
  if (!iso) return '—'
  const match = iso.match(/^(\d{4}-\d{2}-\d{2})[T ](\d{2}:\d{2})/)
  return match ? `${match[1]} ${match[2]}` : iso
}
