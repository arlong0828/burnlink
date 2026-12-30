// Times are milliseconds. Tokens are stored as keyed hashes only.
export const SCHEMA = `
CREATE TABLE IF NOT EXISTS sessions (
  id TEXT PRIMARY KEY, expires_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS media (
  id TEXT PRIMARY KEY,
  upload_id TEXT NOT NULL UNIQUE,
  session TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('image', 'video')),
  mime TEXT NOT NULL,
  size INTEGER NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending'
    CHECK (status IN ('pending', 'processing', 'ready', 'review', 'rejected', 'deleted')),
  version INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  upload_expires_at INTEGER NOT NULL,
  deleted_at INTEGER,
  idempotency_hash TEXT NOT NULL,
  request TEXT NOT NULL,
  credential_hash TEXT NOT NULL UNIQUE,
  upload_key TEXT NOT NULL,
  object_key TEXT,
  bytes INTEGER,
  width INTEGER,
  height INTEGER,
  -- 1 while objects may exist in the bucket
  stored INTEGER NOT NULL DEFAULT 1,
  -- 1 after the operator approved reported media, so it cannot be withdrawn again
  approved INTEGER NOT NULL DEFAULT 0,
  attempts INTEGER NOT NULL DEFAULT 0,
  retry_at INTEGER NOT NULL DEFAULT 0,
  UNIQUE (session, idempotency_hash)
);
CREATE TABLE IF NOT EXISTS links (
  id TEXT PRIMARY KEY,
  media_id TEXT NOT NULL,
  code TEXT NOT NULL UNIQUE,
  status TEXT NOT NULL DEFAULT 'ready' CHECK (status IN ('ready', 'viewing', 'burned', 'expired', 'revoked')),
  password_hash TEXT,
  expires_at INTEGER NOT NULL,
  burn_after INTEGER CHECK (burn_after IS NULL OR (burn_after IN (3, 5, 10, 15) AND max_views IS NOT NULL AND max_views = 1)),
  burn_at INTEGER,
  max_views INTEGER CHECK (max_views IS NULL OR max_views > 0),
  view_count INTEGER NOT NULL DEFAULT 0 CHECK (max_views IS NULL OR view_count <= max_views),
  -- Views and password grants carry the version they were given for, so raising it ends them.
  version INTEGER NOT NULL DEFAULT 1,
  download INTEGER NOT NULL,
  idempotency_hash TEXT NOT NULL,
  request TEXT NOT NULL,
  UNIQUE (media_id, idempotency_hash)
);
CREATE TABLE IF NOT EXISTS views (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  link_id TEXT NOT NULL,
  session TEXT NOT NULL,
  token_hash TEXT NOT NULL,
  version INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  idempotency_hash TEXT NOT NULL,
  alias TEXT NOT NULL,
  UNIQUE (link_id, session, idempotency_hash)
);
-- What the uploader sees about each view. The place is Cloudflare's estimate from the address,
-- which itself is not stored.
CREATE TABLE IF NOT EXISTS visits (
  view_id INTEGER PRIMARY KEY, opened_at INTEGER NOT NULL, country TEXT NOT NULL, city TEXT NOT NULL, device TEXT NOT NULL
);
-- Views of burning links whose content has not appeared yet, so their countdown has not started.
CREATE TABLE IF NOT EXISTS loading (view_id INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS grants (
  id TEXT PRIMARY KEY,
  media_id TEXT NOT NULL,
  -- Set for a password grant, empty for a management session
  link_id TEXT,
  session TEXT NOT NULL,
  version INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS limits (
  id TEXT PRIMARY KEY, hits INTEGER NOT NULL, resets_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS reports (
  id TEXT PRIMARY KEY,
  link_id TEXT NOT NULL,
  media_id TEXT NOT NULL,
  category TEXT NOT NULL,
  description TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
`
