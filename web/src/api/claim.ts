import { api } from './client'
import type { User } from './users'

export function getClaim() {
  return api<{ isClaimed: boolean }>('/api/v1/claim', { cache: 'no-store' })
}

export function claim(email: string, password: string) {
  return api<User>('/api/v1/claim', {
    method: 'POST',
    headers: { 'X-Komga-Email': email, 'X-Komga-Password': password },
  })
}
