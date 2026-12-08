import { t, translatedError } from '../i18n'

export type CaptchaErrorReason = 'required' | 'invalid' | 'expired' | 'rate_limited'

function parseCaptchaError(raw: string | null): CaptchaErrorReason | undefined {
  if (raw === 'required' || raw === 'invalid' || raw === 'expired' || raw === 'rate_limited') {
    return raw
  }
  return undefined
}

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly serverMessage = '',
    readonly retryAfterSeconds?: number,
    readonly captchaRequired = false,
    readonly captchaError?: CaptchaErrorReason,
    readonly code?: string,
  ) {
    super(serverMessage || `HTTP ${status}`)
    this.name = 'ApiError'
  }
}

let onUnauthorized: (() => void) | undefined

export function onSessionExpired(handler: () => void) {
  onUnauthorized = handler
}

export function notifySessionExpired() {
  onUnauthorized?.()
}

interface ApiOptions extends Omit<RequestInit, 'body' | 'credentials'> {
  json?: unknown
  form?: FormData
  handleUnauthorized?: boolean
  onHeaders?: (headers: Headers) => void
}

export async function api<T>(path: string, options: ApiOptions = {}): Promise<T> {
  const { json, form, handleUnauthorized = true, onHeaders, ...init } = options
  const headers = new Headers(init.headers)
  if (!headers.has('Accept')) headers.set('Accept', 'application/json')
  if (json !== undefined) headers.set('Content-Type', 'application/json')

  let response: Response
  try {
    response = await fetch(path, {
      ...init,
      headers,
      credentials: 'same-origin',
      body: json === undefined ? form : JSON.stringify(json),
    })
  } catch {
    throw new ApiError(0)
  }

  if (!response.ok) {
    if (response.status === 401 && handleUnauthorized) onUnauthorized?.()
    const data = await response.json().catch(() => null)
    const serverMessage = typeof data?.message === 'string'
      ? data.message
      : typeof data?.detail === 'string'
        ? data.detail
        : ''
    const retryAfter = Number(response.headers.get('Retry-After') || data?.retryAfterSecs)
    const captchaRequired = response.headers.get('X-RR-Captcha-Required') === '1'
    const captchaError = parseCaptchaError(response.headers.get('X-RR-Captcha-Error'))
    throw new ApiError(
      response.status,
      serverMessage,
      retryAfter > 0 ? retryAfter : undefined,
      captchaRequired,
      captchaError,
      typeof data?.code === 'string' ? data.code : undefined,
    )
  }
  onHeaders?.(response.headers)
  if (response.status === 204) return undefined as T
  if (response.status === 202) {
    const body = await response.text()
    return body ? JSON.parse(body) : undefined as T
  }
  return response.json()
}

export function describeApiError(error: unknown) {
  if (!(error instanceof ApiError)) return t('apiUnexpected')
  const translated = translatedError(error.serverMessage)
  if (translated) return translated
  switch (error.status) {
    case 0: return t('apiNetwork')
    case 400: return t('apiInvalid')
    case 401: return t('apiUnauthorized')
    case 403: return t('apiForbidden')
    case 429: return error.retryAfterSeconds
      ? t('loginLockedHint', { seconds: error.retryAfterSeconds })
      : t('loginTryLater')
    default: return t('apiUnexpected')
  }
}
