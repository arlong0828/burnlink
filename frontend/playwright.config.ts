import { defineConfig, devices } from '@playwright/test'

// Runs against the development stack: docker compose -f compose.dev.yaml up -d --build --wait
export default defineConfig({
  testDir: './e2e',
  timeout: 45_000,
  reporter: process.env.CI ? [['list'], ['github']] : 'list',
  // Traces and videos would contain credentials.
  use: { baseURL: process.env.E2E_BASE_URL ?? 'http://localhost:8088', trace: 'off', video: 'off' },
  projects: [
    { name: 'desktop', use: { ...devices['Desktop Chrome'] } },
    { name: 'mobile', use: { ...devices['Pixel 7'] } },
  ],
})
