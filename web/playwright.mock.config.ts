import { defineConfig } from '@playwright/test'

// 不依赖 Rust 服务端的浏览器测试：Vite 跑真实前端，接口由 e2e-mock/fake-api.ts 提供假数据。
// 运行：npm run test:e2e:mock（需要本机装有 Google Chrome，与 playwright.config.ts 一样用 channel: 'chrome'）。
const port = Number(process.env.KOMOS_MOCK_PORT || 5317)

export default defineConfig({
  testDir: './e2e-mock',
  timeout: 60_000,
  workers: 1,
  reporter: 'list',
  outputDir: '../target/e2e-mock-playwright',
  use: { channel: 'chrome', baseURL: `http://127.0.0.1:${port}` },
  webServer: {
    command: `npx vite --host 127.0.0.1 --port ${port} --strictPort`,
    url: `http://127.0.0.1:${port}/`,
    reuseExistingServer: false,
    timeout: 60_000,
  },
})
