import vue from '@vitejs/plugin-vue'
import tailwindcss from '@tailwindcss/vite'
import { defineConfig } from 'vitest/config'

// https://vite.dev/config/
export default defineConfig(({ mode }) => ({
  plugins: [vue(), tailwindcss()],
  // The admin page is a separate entry; the web server serves it on its own origin only.
  // The Cloudflare version has no administration.
  build: { rolldownOptions: { input: mode === 'worker' ? ['index.html'] : ['index.html', 'admin.html'] } },
  test: { include: ['src/**/*.test.ts'] },
}))
