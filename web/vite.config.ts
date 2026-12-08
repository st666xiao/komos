import { defineConfig } from "vite";
import vue from "@vitejs/plugin-vue";

export default defineConfig({
  plugins: [vue()],
  build: {
    outDir: "dist",
    emptyOutDir: true,
    assetsDir: "assets",
  },
  server: {
    proxy: {
      "/api": "http://127.0.0.1:25620",
      "/opds": "http://127.0.0.1:25620",
      "/sse": "http://127.0.0.1:25620",
      "/oauth2": "http://127.0.0.1:25620",
      "/login/oauth2": "http://127.0.0.1:25620",
    },
  },
});
