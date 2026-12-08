import { api } from './client'

interface DirectoryEntry {
  type: 'directory' | 'file'
  name: string
  path: string
}

export interface DirectoryListing {
  parent?: string
  directories: DirectoryEntry[]
  files: DirectoryEntry[]
}

export function browseDirectories(path: string) {
  return api<DirectoryListing>('/api/v1/filesystem', {
    method: 'POST',
    json: { path },
  })
}
