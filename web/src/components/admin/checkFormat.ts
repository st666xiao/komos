export function formatCheckBytes(bytes: number) {
  const units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB']
  let index = 0
  while (bytes >= 1024 && index < units.length - 1) {
    bytes /= 1024
    index++
  }
  return bytes.toLocaleString('zh-CN', { maximumFractionDigits: index ? 2 : 0 }) + ' ' + units[index]
}
