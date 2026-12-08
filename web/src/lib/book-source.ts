export function bookSourcePath(value: unknown) {
  if (typeof value !== 'string') return undefined
  const [path] = value.split(/[?#]/, 1)
  if (path === '/search' || path === '/rank') return value
}
