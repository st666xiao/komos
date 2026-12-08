import { defineConfig } from '@playwright/test'

export default defineConfig({
  testDir: './e2e',
  timeout: 60_000,
  workers: 1,
  reporter: 'list',
  outputDir: '../target/m6-0-playwright',
  use: { channel: 'chrome' },
  projects: [
    { width: 1440, height: 900 },
    { width: 1024, height: 768 },
    { width: 390, height: 844 },
    { width: 360, height: 640 },
  ].flatMap(viewport => (['light', 'dark'] as const).map(colorScheme => ({
    name: `${viewport.width}x${viewport.height}-${colorScheme}`,
    use: { viewport, colorScheme, hasTouch: viewport.width < 700 },
  }))),
})
