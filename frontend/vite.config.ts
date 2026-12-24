import vue from '@vitejs/plugin-vue'
import tailwindcss from '@tailwindcss/vite'
import { defineConfig } from 'vitest/config'

// https://vite.dev/config/
export default defineConfig({
  plugins: [vue(), tailwindcss()],
  // The admin page is a separate entry; the web server serves it on its own origin only.
  build: { rolldownOptions: { input: ['index.html', 'admin.html'] } },
  test: { include: ['src/**/*.test.ts'] },
})
