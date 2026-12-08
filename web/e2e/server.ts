import { test as base } from '@playwright/test'
import { execFileSync, spawn } from 'node:child_process'
import { chmod, mkdtemp, rm } from 'node:fs/promises'
import { createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { env } from 'node:process'
import { fileURLToPath } from 'node:url'

if (!env.KOMGA_RS_PDFIUM_LIBRARY?.trim()) {
  throw new Error('Playwright 验收缺少 KOMGA_RS_PDFIUM_LIBRARY。请将它设为本机的 PDFium 动态库路径后再启动测试。')
}

export const repo = fileURLToPath(new URL('../../', import.meta.url))

async function localPort() {
  const reservation = createServer()
  await new Promise<void>((resolve, reject) => {
    reservation.once('error', reject).listen(0, '127.0.0.1', resolve)
  })
  const address = reservation.address()
  if (!address || typeof address === 'string') throw new Error('No TCP address')
  await new Promise<void>((resolve, reject) => {
    reservation.close(error => error ? reject(error) : resolve())
  })
  return address.port
}

export const test = base.extend<{
  server: { url: string; shelf: string; dbPath: string; dataDir: string }
  fileWrites: boolean
  serverEnv: Record<string, string>
}>({
  fileWrites: [false, { option: true }],
  serverEnv: [{}, { option: true }],
  server: async ({ fileWrites, serverEnv }, use) => {
    const temp = await mkdtemp(join(tmpdir(), 'komga-m6-0-'))
    try {
      const fixtures = join(temp, 'fixtures')
      execFileSync('python3', [join(repo, 'tests/fixtures/generate.py'), fixtures])
      const bind = `127.0.0.1:${await localPort()}`
      const url = `http://${bind}`
      const dbPath = join(temp, 'komga.sqlite')
      const dataDir = join(temp, 'data')
      const process = spawn(join(repo, 'target/debug/komga-server'), {
        cwd: repo,
        env: {
          ...env,
          KOMGA_RS_BIND_ADDR: bind,
          KOMGA_RS_ALLOW_FILE_WRITES: String(fileWrites),
          KOMGA_RS_DB_PATH: dbPath,
          KOMGA_RS_CACHE_DIR: join(temp, 'cache'),
          KOMGA_RS_DATA_DIR: dataDir,
          KOMGA_RS_WEB_DIST_DIR: join(repo, 'web/dist'),
          ...serverEnv,
        },
      })
      let output = ''
      process.stdout.on('data', data => { output = (output + data).slice(-8000) })
      process.stderr.on('data', data => { output = (output + data).slice(-8000) })
      const closed = new Promise<void>(resolve => process.once('close', () => resolve()))
      let launchError: Error | undefined
      process.on('error', error => { launchError = error })
      try {
        const deadline = Date.now() + 10_000
        while (true) {
          if (launchError || process.exitCode !== null || Date.now() > deadline) {
            throw new Error(`Komga 启动失败：${launchError ?? ''}\n${output}`)
          }
          const healthy = await fetch(url + '/api/health', { signal: AbortSignal.timeout(500) })
            .then(response => response.ok, () => false)
          if (healthy) break
          await new Promise(resolve => setTimeout(resolve, 100))
        }
        await use({ url, shelf: join(fixtures, 'root'), dbPath, dataDir })
      } finally {
        process.kill('SIGTERM')
        const forceStop = setTimeout(() => process.kill('SIGKILL'), 5_000)
        await closed
        clearTimeout(forceStop)
      }
    } finally {
      await chmod(join(temp, 'fixtures/root/Series_Locked'), 0o700).catch(error => {
        if (error.code !== 'ENOENT') throw error
      })
      await rm(temp, { recursive: true, force: true })
    }
  },
})
