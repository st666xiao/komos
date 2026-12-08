import { api } from './client'

interface CatalogCounts {
  bookCount: number
  seriesCount: number
  pageCount: number
  totalFileSizeBytes: number
}

interface LibraryStats extends CatalogCounts {
  id: string
  name: string
  root: string
  unavailable: boolean
  lastScanAt: string | null
  lastScanStatus: 'SUCCESS' | 'INCOMPLETE' | 'FAILED' | null
}

interface VolumeStats {
  path: string
  libraryIds: string[]
  totalBytes: number
  availableBytes: number
  freeBytes: number
  usedBytes: number
}

export interface AdminStats {
  totals: CatalogCounts
  libraries: LibraryStats[]
  formats: { mediaType: string; bookCount: number; totalFileSizeBytes: number }[]
  cache: { sizeBytes: number; hits: number; misses: number }
  volumes: VolumeStats[]
  process: {
    rssBytes: number | null
    uptimeSeconds: number
    version: string
    commit?: string
    buildTime?: string
  }
}

export interface ActuatorInfo {
  git?: { branch?: string; commit?: { id?: string; time?: string } }
  build?: { version?: string }
}

export function getAdminStats(signal: AbortSignal, refresh: boolean) {
  return api<AdminStats>(`/api/rr/v1/admin/stats?refresh=${refresh}`, { signal, cache: 'no-store' })
}

export function getActuatorInfo(signal?: AbortSignal) {
  return api<ActuatorInfo>('/actuator/info', { signal, cache: 'no-store' })
}
