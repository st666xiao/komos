import { zh } from '../i18n/zh.ts'
import type { FacetDimension, FacetValue, SeriesCondition } from '../api/series-facets'

export const shelfDimensions = {
  seriesStatus: '状态',
  publisher: '出版社',
  tag: '标签',
  genre: '类型',
  author: '作者',
  language: '语言',
  libraryId: zh.libraries,
  ageRating: '年龄分级',
  releaseYear: '发行年份',
  format: '格式',
  mediaStatus: zh.shelfMediaStatus,
  oneShot: zh.shelfOneShot,
  deleted: zh.shelfUnavailable,
  sharingLabel: '共享标签',
  complete: '只看完结且收齐',
  coverAnimation: '有 AI 封面动画',
} as const

export type ModeDimension = 'tag' | 'genre'
export const readStatuses = ['UNREAD', 'IN_PROGRESS', 'READ'] as const
export type ReadStatus = (typeof readStatuses)[number]
const isReadStatus = (value: unknown): value is ReadStatus => readStatuses.some(status => status === value)
export interface ShelfPick { dimension: FacetDimension; value: FacetValue; exclude?: boolean }
export interface ShelfFilters {
  picks: ShelfPick[]
  all: ModeDimension[]
  from: string
  to: string
  read: string | ReadStatus[]
  ai: string
  hideReadExceptFavorites?: boolean
}

export function validYear(value: unknown) {
  return typeof value === 'string' && /^[1-9][0-9]{3}$/.test(value) ? value : ''
}

function isObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value && typeof value === 'object' && !Array.isArray(value))
}

export const hasMode = (dimension: FacetDimension): dimension is ModeDimension => dimension === 'tag' || dimension === 'genre'
export const facetKey = (value: FacetValue) => typeof value === 'object' && value
  ? JSON.stringify([value.name, value.role]) : JSON.stringify(value)

export function parseShelfFilters(encoded: unknown, admin: boolean): ShelfFilters {
  let data: unknown
  try { data = typeof encoded === 'string' ? JSON.parse(encoded) : encoded } catch { data = undefined }
  const source = isObject(data) ? data : {}
  const picks: ShelfPick[] = []
  if (Array.isArray(source.picks)) {
    for (const pick of source.picks.slice(0, 100)) {
      if (!isObject(pick) || typeof pick.dimension !== 'string' || !Object.hasOwn(shelfDimensions, pick.dimension)) continue
      const dimension = pick.dimension as FacetDimension
      if (dimension === 'releaseYear' || (dimension === 'sharingLabel' && !admin)) continue
      let value: FacetValue
      if (dimension === 'author') {
        if (!isObject(pick.value) || typeof pick.value.name !== 'string' || typeof pick.value.role !== 'string') continue
        value = { name: pick.value.name, role: pick.value.role }
      } else if (dimension === 'ageRating' && pick.value === null) {
        value = null
      } else {
        if (typeof pick.value !== 'string' || !pick.value || pick.value.length > 256) continue
        if (dimension === 'ageRating' && !/^\d+$/.test(pick.value)) continue
        if (['complete', 'coverAnimation', 'deleted'].includes(dimension) && pick.value !== 'true') continue
        if (dimension === 'oneShot' && !['true', 'false'].includes(pick.value)) continue
        value = pick.value
      }
      if (picks.some(item => item.dimension === dimension && (
        dimension === 'oneShot' || facetKey(item.value) === facetKey(value)
      ))) continue
      picks.push({ dimension, value, ...(hasMode(dimension) && pick.exclude === true ? { exclude: true } : {}) })
    }
  }
  return {
    picks,
    all: (['tag', 'genre'] as const).filter(dimension => Array.isArray(source.all) && source.all.includes(dimension)),
    from: validYear(source.from),
    to: validYear(source.to),
    read: Array.isArray(source.read) ? [...new Set(source.read.filter(isReadStatus))]
      : isReadStatus(source.read) ? source.read : '',
    ai: ['only', 'exclude'].includes(String(source.ai)) ? String(source.ai) : 'all',
    ...(source.hideReadExceptFavorites === true ? { hideReadExceptFavorites: true } : {}),
  }
}

export const shelfFilterCount = (filters: ShelfFilters) =>
  filters.picks.length + Number(Boolean(filters.from || filters.to)) + Number(Boolean(filters.read))
  + Number(filters.ai !== 'all') + Number(filters.hideReadExceptFavorites === true)

export function unavailableOnly(filters: ShelfFilters) {
  return filters.picks.some(pick => pick.dimension === 'deleted' && pick.value === 'true')
}

export function toggleShelfPick(picks: ShelfPick[], next: ShelfPick) {
  const previous = picks.find(pick => pick.dimension === next.dimension && facetKey(pick.value) === facetKey(next.value))
  const remaining = picks.filter(pick => pick !== previous && !(next.dimension === 'oneShot' && pick.dimension === 'oneShot'))
  if (!previous) remaining.push(next)
  else if (hasMode(next.dimension) && !previous.exclude) remaining.push({ ...next, exclude: true })
  return remaining
}

export function shelfCondition(filters: ShelfFilters, linkedTag: string, hideRead: boolean): SeriesCondition {
  const clauses: SeriesCondition[] = [{ deleted: { operator: unavailableOnly(filters) ? 'isTrue' : 'isFalse' } }]
  const oneShot = filters.picks.find(pick => pick.dimension === 'oneShot')
  if (oneShot) clauses.push({ oneShot: { operator: oneShot.value === 'true' ? 'isTrue' : 'isFalse' } })
  for (const dimension of Object.keys(shelfDimensions) as FacetDimension[]) {
    if (dimension === 'deleted' || dimension === 'oneShot') continue
    const group = filters.picks.filter(pick => pick.dimension === dimension)
    const positive = group.filter(pick => !pick.exclude).map(pick => ({
      [dimension]: dimension === 'complete' || dimension === 'coverAnimation'
        ? { operator: 'isTrue' } : { operator: 'is', value: pick.value },
    }))
    if (positive.length) clauses.push({
      [hasMode(dimension) && filters.all.includes(dimension) ? 'allOf' : 'anyOf']: positive,
    })
    clauses.push(...group.filter(pick => pick.exclude).map(pick => ({
      [dimension]: { operator: 'isNot', value: pick.value },
    })))
  }
  if (linkedTag) clauses.push({ tag: { operator: 'is', value: linkedTag } })
  if (filters.from) clauses.push({ releaseYear: { operator: 'atLeast', value: filters.from } })
  if (filters.to) clauses.push({ releaseYear: { operator: 'atMost', value: filters.to } })
  if (Array.isArray(filters.read)) {
    if (filters.read.length) {
      clauses.push({ anyOf: filters.read.map(value => ({ readStatus: { operator: 'is', value } })) })
    } else {
      clauses.push(...readStatuses.map(value => ({ readStatus: { operator: 'isNot', value } })))
    }
  } else if (filters.read) clauses.push({ readStatus: { operator: 'is', value: filters.read } })
  else if (hideRead) clauses.push({ readStatus: { operator: 'isNot', value: 'READ' } })
  if (filters.ai !== 'all') clauses.push({ aiGenerated: { operator: filters.ai === 'only' ? 'isTrue' : 'isFalse' } })
  return { allOf: clauses }
}

const roles: Record<string, string> = {
  writer: zh.editRoleWriter, penciller: zh.editRolePenciller, inker: zh.editRoleInker,
  colorist: zh.editRoleColorist, letterer: zh.editRoleLetterer, cover: zh.editRoleCover,
  editor: zh.editRoleEditor, translator: zh.editRoleTranslator,
}
export function authorRoleName(role: string) {
  return roles[role.toLowerCase()]?.split(' ')[0] ?? role
}

const displayValues: Record<string, string> = {
  UNKNOWN: zh.shelfNotAnalyzed, OUTDATED: zh.shelfNeedsAnalysis, READY: zh.shelfAnalyzed,
  ERROR: zh.adminAnalysisError, UNSUPPORTED: zh.shelfUnsupported,
  ENDED: '完结', ONGOING: '连载中', ABANDONED: '停刊', HIATUS: '休刊',
  zh: '中文', 'zh-CN': '简体中文', 'zh-TW': '繁体中文', ja: '日文', en: '英文',
}
export function facetLabel(dimension: FacetDimension, value: FacetValue): string {
  if (value === null) return '未标'
  if (typeof value === 'object') return value.role ? `${value.name} · ${roles[value.role.toLowerCase()] ?? value.role}` : value.name
  if (dimension === 'oneShot' && value === 'false') return zh.shelfNotOneShot
  if (dimension === 'oneShot' || dimension === 'deleted') return shelfDimensions[dimension]
  if (dimension === 'ageRating') return value === '0' ? '全年龄' : value + '+'
  if (dimension === 'complete' || dimension === 'coverAnimation') return shelfDimensions[dimension]
  if (dimension === 'language' || dimension === 'seriesStatus' || dimension === 'mediaStatus') return displayValues[value] ?? value
  return value
}
