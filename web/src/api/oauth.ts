import { api } from './client'

export interface OAuthProvider {
  name: string
  registrationId: string
}

export function getOAuthProviders(signal?: AbortSignal) {
  return api<OAuthProvider[]>('/api/v1/oauth2/providers', { signal })
}

export function authorizationUrl(id: string) {
  return '/oauth2/authorization/' + encodeURIComponent(id)
}
