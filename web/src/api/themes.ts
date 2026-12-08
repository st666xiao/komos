import { ApiError, notifySessionExpired } from './client'
import type { ButtonPreset, DensityPreset, HeadingFont, ThemeColorKey, ThemeScheme } from '../lib/appearance'

export interface ThemeValidationIssue {
  path: string
  expected: string
  actual: string
}

export class ThemeApiError extends ApiError {
  constructor(
    status: number,
    serverMessage = '',
    readonly code?: string,
    readonly issues: ThemeValidationIssue[] = [],
    readonly currentVersion?: string | null,
  ) {
    super(status, serverMessage)
    this.name = 'ThemeApiError'
  }
}

export interface AvailableThemeItem {
  spec: 1
  id: string
  available: true
  name: string
  version: string
  author?: string
  description?: string
  light: ThemeScheme & { backgroundUrl?: string; backgroundHash?: string }
  dark: ThemeScheme & { backgroundUrl?: string; backgroundHash?: string }
  headingFont: HeadingFont
  posterRadius: number
  button?: ButtonPreset
  density?: DensityPreset
  sizeBytes?: number
  usedByCount?: number
}

export interface UnavailableThemeItem {
  id: string
  available: false
  unavailableReason: string
  name?: string
  version?: string
  usedByCount?: number
}

export type InstalledThemeItem = AvailableThemeItem | UnavailableThemeItem

export interface ThemesListResponse {
  themes: InstalledThemeItem[]
  maxInstalled: number
  userBackgroundUrl: string | null
  siteBackgroundUrl: string | null
}

export interface SiteThemeSchemePayload {
  colors: Record<ThemeColorKey, string>
  lineAlpha: number
  grid: boolean
  shadow: 'hard' | 'hard-sm' | 'none'
}

export interface SiteThemePayload {
  spec: 1
  id: string
  light: SiteThemeSchemePayload
  dark: SiteThemeSchemePayload
  headingFont: HeadingFont
  posterRadius: number
  button?: ButtonPreset
  density?: DensityPreset
}

export interface ThemeCheckImageSummary {
  path: string
  modes: Array<'light' | 'dark'>
  sourceMediaType: string
  sourceWidth: number
  sourceHeight: number
  width: number
  height: number
  sizeBytes: number
  hash: string
}

export interface ThemeCheckResult {
  action: 'install' | 'replace' | 'reinstall' | 'downgrade'
  existingVersion: string | null
  ignoredFields: string[]
  images: ThemeCheckImageSummary[]
  theme: AvailableThemeItem
}

export interface ThemeInstallResult {
  action: 'install' | 'replace' | 'reinstall' | 'downgrade'
  previousVersion: string | null
  ignoredFields: string[]
  theme: AvailableThemeItem
}

export interface ThemeDeleteResult {
  id: string
  affectedUsers: number
  wasSiteDefault: boolean
}

export interface BackgroundUploadResult {
  hash: string
  url: string
  width: number
  height: number
  sizeBytes: number
}

function parseIssues(raw: unknown): ThemeValidationIssue[] {
  if (!Array.isArray(raw)) return []
  const out: ThemeValidationIssue[] = []
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue
    const obj = item as Record<string, unknown>
    out.push({
      path: typeof obj.path === 'string' ? obj.path : '',
      expected: typeof obj.expected === 'string' ? obj.expected : '',
      actual: typeof obj.actual === 'string' ? obj.actual : '',
    })
  }
  return out
}

async function themeFetch<T>(path: string, init: RequestInit = {}): Promise<T> {
  const headers = new Headers(init.headers)
  if (!headers.has('Accept')) headers.set('Accept', 'application/json')

  let response: Response
  try {
    response = await fetch(path, {
      ...init,
      headers,
      credentials: 'same-origin',
    })
  } catch {
    throw new ThemeApiError(0)
  }

  if (!response.ok) {
    if (response.status === 401) notifySessionExpired()
    const data = await response.json().catch(() => null) as Record<string, unknown> | null
    const message = typeof data?.message === 'string'
      ? data.message
      : typeof data?.detail === 'string'
        ? data.detail
        : ''
    const code = typeof data?.code === 'string' ? data.code : undefined
    const issues = parseIssues(data?.issues)
    const currentVersion = typeof data?.currentVersion === 'string'
      ? data.currentVersion
      : data?.currentVersion === null
        ? null
        : undefined
    throw new ThemeApiError(response.status, message, code, issues, currentVersion)
  }

  if (response.status === 204) return undefined as T
  return response.json() as Promise<T>
}

export function listThemes(signal?: AbortSignal) {
  return themeFetch<ThemesListResponse>('/api/rr/v1/themes', { signal, cache: 'no-store' })
}

export async function getSiteTheme(signal?: AbortSignal): Promise<SiteThemePayload | null> {
  const result = await themeFetch<SiteThemePayload | undefined>('/api/rr/v1/themes/site', {
    signal,
    cache: 'no-store',
  })
  return result ?? null
}

export function checkThemePack(file: File, signal?: AbortSignal) {
  const form = new FormData()
  form.append('file', file)
  return themeFetch<ThemeCheckResult>('/api/rr/v1/themes/check', {
    method: 'POST',
    body: form,
    signal,
  })
}

export function installThemePack(file: File, expectedVersion: string, signal?: AbortSignal) {
  const form = new FormData()
  form.append('file', file)
  form.append('expectedVersion', expectedVersion)
  return themeFetch<ThemeInstallResult>('/api/rr/v1/themes', {
    method: 'POST',
    body: form,
    signal,
  })
}

export function deleteThemePack(id: string) {
  return themeFetch<ThemeDeleteResult>(`/api/rr/v1/themes/${encodeURIComponent(id)}`, {
    method: 'DELETE',
  })
}

export function uploadBackground(scope: 'me' | 'site', file: File, signal?: AbortSignal) {
  const form = new FormData()
  form.append('file', file)
  const path = scope === 'site' ? '/api/rr/v1/appearance/site-background' : '/api/rr/v1/appearance/background'
  return themeFetch<BackgroundUploadResult>(path, {
    method: 'PUT',
    body: form,
    signal,
  })
}

export function deleteBackground(scope: 'me' | 'site') {
  const path = scope === 'site' ? '/api/rr/v1/appearance/site-background' : '/api/rr/v1/appearance/background'
  return themeFetch<void>(path, {
    method: 'DELETE',
  })
}
