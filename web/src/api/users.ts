import { api } from './client'

export interface User {
  id: string
  email: string
  roles: string[]
  sharedAllLibraries: boolean
  sharedLibrariesIds: string[]
  labelsAllow: string[]
  labelsExclude: string[]
  ageRestriction?: { age: number; restriction: 'ALLOW_ONLY' | 'EXCLUDE' }
}

export function getMe() {
  return api<User>('/api/v2/users/me', { handleUnauthorized: false, cache: 'no-store' })
}

export interface LoginCaptcha {
  id: string
  image: string
  expiresInSecs: number
}

export function fetchLoginCaptcha() {
  return api<LoginCaptcha>('/api/rr/v1/login-captcha', {
    method: 'POST',
    handleUnauthorized: false,
    cache: 'no-store',
  })
}

export function signIn(
  email: string,
  password: string,
  remember: boolean,
  captcha?: { id: string; code: string },
) {
  const bytes = new TextEncoder().encode(`${email}:${password}`)
  const basic = btoa(Array.from(bytes, byte => String.fromCharCode(byte)).join(''))
  const headers: Record<string, string> = {
    Authorization: `Basic ${basic}`,
    'X-RR-Web-Login': '1',
  }
  if (captcha) {
    headers['X-RR-Captcha'] = `${captcha.id}:${captcha.code}`
  }
  return api<User>(`/api/v2/users/me?remember-me=${remember}`, {
    headers,
    handleUnauthorized: false,
    cache: 'no-store',
  })
}

export function signOut() {
  return api<void>('/api/logout', { method: 'POST', handleUnauthorized: false })
}

export function canStream(user: User | null) {
  return Boolean(user?.roles.includes('PAGE_STREAMING'))
}

export function canDownload(user: User | null) {
  return Boolean(user?.roles.includes('FILE_DOWNLOAD'))
}
