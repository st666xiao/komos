import { api } from './client'

export function listTags(signal?: AbortSignal) {
  return api<string[]>('/api/v1/tags', { signal })
}

export async function seriesHasAiBooks(seriesId: string, signal?: AbortSignal) {
  const query = new URLSearchParams({ seriesId, aiGenerated: 'true', size: '1' })
  const result = await api<{ totalElements: number }>(`/api/rr/v1/search?${query}`, { signal })
  return result.totalElements > 0
}
