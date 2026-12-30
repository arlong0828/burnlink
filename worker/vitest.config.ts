import { cloudflareTest } from '@cloudflare/vitest-plugin'
import { defineConfig } from 'vitest/config'

export default defineConfig({
  plugins: [cloudflareTest({
    wrangler: { configPath: './wrangler.jsonc' },
    miniflare: {
      bindings: {
        UPLOAD_INVITE: 'test-invite', TOKEN_KEY: 'k'.repeat(43), TURNSTILE_SECRET: '1x0000000000000000000000000000000AA',
        DAILY_UPLOAD_LIMIT: 1000, UPLOADS_PER_MINUTE: 1000, SHARE_REQUESTS_PER_MINUTE: 1000, CREDENTIAL_ATTEMPTS_PER_MINUTE: 1000,
      },
    },
  })],
  test: { include: ['test/**/*.test.ts'], testTimeout: 15_000 },
})
