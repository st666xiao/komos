import { api } from './client'

export interface Library {
  id: string
  name: string
  root: string
  unavailable: boolean
  scanCbx: boolean
  scanPdf: boolean
  scanEpub: boolean
  scanOnStartup: boolean
  hashPages: boolean
}

export function createLibrary(name: string, root: string) {
  return api<Library>('/api/v1/libraries', {
    method: 'POST',
    json: { name, root },
  })
}

export function listLibraries(signal?: AbortSignal) {
  return api<Library[]>('/api/v1/libraries', { signal })
}
