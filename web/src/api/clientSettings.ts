import { api } from './client'

// 上游 Komga webui 的客户端设置键（komga-clientsettings.ts），保持同名同格式，方便上游前端共用。
export const CLIENT_SETTING = {
  oauth2HideLogin: 'webui.oauth2.hide_login',
  oauth2AutoLogin: 'webui.oauth2.auto_login',
  posterStretch: 'webui.poster.stretch',
  posterBlurUnread: 'webui.poster.blur_unread',
  libraries: 'webui.libraries',
  seriesGroups: 'webui.series_groups',
  // komga-rs 自己的键：每个书库「先看哪一页」与今日刊栏目开关。上游不认识，会原样忽略。
  libraryLanding: 'rr.libraries.landing',
  homeShowFollowing: 'rr.home.show_following',
  homeShowFinished: 'rr.home.show_finished',
  appearance: 'rr.appearance',
} as const

export interface ClientSettingValue { value: string; allowUnauthorized?: boolean }
export type ClientSettings = Record<string, ClientSettingValue>

export function readGlobalClientSettings(signal?: AbortSignal) {
  return api<ClientSettings>('/api/v1/client-settings/global/list', { signal, cache: 'no-store' })
}

export function readUserClientSettings(signal?: AbortSignal) {
  return api<ClientSettings>('/api/v1/client-settings/user/list', { signal, cache: 'no-store' })
}

export function saveGlobalClientSettings(settings: Record<string, { value: string; allowUnauthorized: boolean }>) {
  return api<void>('/api/v1/client-settings/global', { method: 'PATCH', json: settings })
}

export function saveUserClientSettings(settings: Record<string, string>) {
  return api<void>('/api/v1/client-settings/user', {
    method: 'PATCH',
    json: Object.fromEntries(Object.entries(settings).map(([key, value]) => [key, { value }])),
  })
}

export function deleteGlobalClientSettings(keys: string[]) {
  return api<void>('/api/v1/client-settings/global', { method: 'DELETE', json: keys })
}

export function deleteUserClientSettings(keys: string[]) {
  return api<void>('/api/v1/client-settings/user', { method: 'DELETE', json: keys })
}

/** 'true' / 'false' 以外的值一律当作没设。 */
export function settingFlag(settings: ClientSettings | undefined, key: string): boolean | undefined {
  const value = settings?.[key]?.value
  return value === 'true' ? true : value === 'false' ? false : undefined
}
