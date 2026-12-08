import { ApiError } from '../api/client'
import { t } from '../i18n'
import { classifySourceResult, type SourceFailure } from './plugins'

export function sourceFailure(error: unknown): SourceFailure {
  if (error instanceof ApiError) {
    return classifySourceResult({
      status: error.status, code: error.code ?? '', retryAfter: error.retryAfterSeconds?.toString(),
    }) ?? { kind: 'other' }
  }
  return { kind: 'other' }
}

export function pluginErrorText(code: string | null | undefined) {
  switch (code) {
    case 'login-required': return t('sourceLoginNeeded')
    case 'network':
    case 'repository-unavailable':
    case 'denied': return t('sourceNetwork')
    case 'timeout': return t('sourceTimeout')
    case 'busy': return t('sourceBusy')
    case 'not-found':
    case 'source-not-found': return t('sourceUnavailable')
    case 'already-saved': return t('sourceAlreadySaved')
    case 'not-writable':
    case 'library-not-found': return t('sourceNoWritable')
    case 'queue-full': return t('sourceQueueFull')
    case 'disk-full': return t('sourceDiskFull')
    case 'bad-signature': return t('pluginBadSignature')
    case 'key-changed': return t('pluginKeyChanged')
    case 'consent-required': return t('pluginConsentChanged')
    case 'wasm-integrity': return t('pluginFileMismatch')
    case 'upload-limit': return t('pluginUploadLimit')
    case 'repository-exists': return t('pluginRepoExists')
    case 'different-origin': return t('pluginOriginMismatch')
    case 'version-conflict': return t('pluginVersionConflict')
    case 'downgrade': return t('pluginDowngrade')
    case 'invalid-upload':
    case 'invalid-manifest':
    case 'invalid-input': return t('apiInvalid')
    case 'forbidden': return t('apiForbidden')
    case 'invalid-result':
    case 'parse': return t('sourceInvalidResult')
    case 'import-failed': return t('sourceSaveImport')
    case 'shutdown': return t('sourceSaveShutdown')
    case 'database':
    case 'io': return t('sourceSaveIo')
    case 'limit': return t('sourceLimit')
    default: return t('apiUnexpected')
  }
}

export function pluginRequestError(error: unknown) {
  if (error instanceof ApiError) {
    if (error.code) return pluginErrorText(error.code)
    if (!error.status) return t('apiNetwork')
    if (error.status === 400) return t('apiInvalid')
    if (error.status === 403) return t('apiForbidden')
  }
  return t('apiUnexpected')
}

export function sourceItemLocation(id: string, key: string) {
  return { name: 'source-item', params: { id }, query: { key } }
}

export function sourceReadLocation(id: string, key: string, chapter: string, page?: number) {
  return { name: 'source-reader', params: { id }, query: { key, chapter, page: page?.toString() } }
}
