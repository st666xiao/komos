import { fileURLToPath } from 'node:url'
import vue from '@vitejs/plugin-vue'
import { defineConfig } from 'vite'

// 手机预览的构建配置：真实阅读器代码 + 假接口，产物是一组可以放在任意路径下的静态文件。
export default defineConfig({
  root: fileURLToPath(new URL('.', import.meta.url)),
  base: './',
  plugins: [vue()],
  build: {
    outDir: fileURLToPath(new URL('../../../target/reader-pinch-preview', import.meta.url)),
    emptyOutDir: true,
  },
})
