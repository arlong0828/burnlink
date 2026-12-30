import type { Vault } from './vault'

export interface Env {
  VAULT: DurableObjectNamespace<Vault>
  MEDIA: R2Bucket
  UPLOAD_INVITE?: string
  TOKEN_KEY?: string
  TURNSTILE_SECRET?: string
  SHARE_SUBDOMAIN: string
  TURNSTILE_SITE_KEY: string
  // Numbers arrive as text when they are overridden in .dev.vars.
  IMAGE_MAX_BYTES: number | string
  VIDEO_MAX_BYTES: number | string
  MAX_RETENTION_SECONDS: number | string
  STORAGE_LIMIT_BYTES: number | string
  DAILY_UPLOAD_LIMIT: number | string
  UPLOADS_PER_MINUTE: number | string
  SHARE_REQUESTS_PER_MINUTE: number | string
  CREDENTIAL_ATTEMPTS_PER_MINUTE: number | string
}
