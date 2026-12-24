-- Upload, sharing and authorization. Token columns hold keyed hashes, never raw values.

-- Separate from status: scan/processing result, policy decision and deletion are independent.
ALTER TABLE media_files
    ADD COLUMN moderation_status ENUM('pending','eligible','review_required','rejected','error') NOT NULL DEFAULT 'pending' AFTER status,
    ADD COLUMN policy_version VARCHAR(32) NULL AFTER moderation_status,
    ADD COLUMN decision_reason VARCHAR(500) NULL AFTER policy_version,
    ADD CONSTRAINT ck_media_ready_requires_eligible CHECK (status <> 'ready' OR moderation_status = 'eligible'),
    ADD CONSTRAINT ck_media_deleted_at CHECK (deletion_status <> 'deleted' OR deleted_at IS NOT NULL);

CREATE TABLE media_variants (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    media_id BIGINT UNSIGNED NOT NULL,
    kind ENUM('processed','thumbnail') NOT NULL,
    object_key VARCHAR(255) CHARACTER SET ascii COLLATE ascii_bin NOT NULL,
    mime VARCHAR(64) CHARACTER SET ascii NOT NULL,
    bytes BIGINT UNSIGNED NOT NULL,
    width INT UNSIGNED NOT NULL,
    height INT UNSIGNED NOT NULL,
    duration_ms BIGINT UNSIGNED NULL,
    checksum BINARY(32) NOT NULL,
    generation BIGINT UNSIGNED NOT NULL,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_variant_object (object_key),
    UNIQUE KEY uq_variant_generation (media_id, kind, generation),
    CONSTRAINT fk_variant_media FOREIGN KEY (media_id) REFERENCES media_files (id) ON DELETE RESTRICT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE anonymous_sessions (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    token_hash BINARY(32) NOT NULL,
    key_version INT UNSIGNED NOT NULL,
    expires_at DATETIME(6) NOT NULL,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_anonymous_token (token_hash),
    KEY ix_anonymous_expiry (expires_at, id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE upload_sessions (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    resource_id BINARY(16) NOT NULL,
    media_id BIGINT UNSIGNED NOT NULL,
    anonymous_session_id BIGINT UNSIGNED NOT NULL,
    status ENUM('created','uploaded','sealed','queued','failed','expired') NOT NULL DEFAULT 'created',
    expected_bytes BIGINT UNSIGNED NOT NULL,
    declared_mime VARCHAR(64) CHARACTER SET ascii NOT NULL,
    quarantine_key VARCHAR(255) CHARACTER SET ascii COLLATE ascii_bin NOT NULL,
    snapshot_key VARCHAR(255) CHARACTER SET ascii COLLATE ascii_bin NULL,
    etag VARCHAR(128) CHARACTER SET ascii COLLATE ascii_bin NULL,
    expires_at DATETIME(6) NOT NULL,
    idempotency_hash BINARY(32) NOT NULL,
    request_hash BINARY(32) NOT NULL,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    updated_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_upload_resource (resource_id),
    UNIQUE KEY uq_upload_idempotency (anonymous_session_id, idempotency_hash),
    UNIQUE KEY uq_upload_quarantine (quarantine_key),
    UNIQUE KEY uq_upload_snapshot (snapshot_key),
    KEY ix_upload_expiry (status, expires_at, id),
    CONSTRAINT fk_upload_media FOREIGN KEY (media_id) REFERENCES media_files (id) ON DELETE RESTRICT,
    CONSTRAINT fk_upload_anonymous FOREIGN KEY (anonymous_session_id) REFERENCES anonymous_sessions (id) ON DELETE RESTRICT,
    CONSTRAINT ck_upload_bytes CHECK (expected_bytes > 0),
    CONSTRAINT ck_upload_sealed CHECK (status NOT IN ('sealed','queued') OR snapshot_key IS NOT NULL)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE quota_reservations (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    upload_id BIGINT UNSIGNED NOT NULL,
    bytes BIGINT UNSIGNED NOT NULL,
    status ENUM('reserved','committed','released') NOT NULL DEFAULT 'reserved',
    day DATE NOT NULL,
    subject_hash BINARY(32) NOT NULL,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    updated_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_quota_upload (upload_id),
    KEY ix_quota_subject (subject_hash, day),
    CONSTRAINT fk_quota_upload FOREIGN KEY (upload_id) REFERENCES upload_sessions (id) ON DELETE RESTRICT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE management_tokens (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    media_id BIGINT UNSIGNED NOT NULL,
    token_hash BINARY(32) NOT NULL,
    key_version INT UNSIGNED NOT NULL,
    scope ENUM('manage') NOT NULL DEFAULT 'manage',
    expires_at DATETIME(6) NOT NULL,
    revoked_at DATETIME(6) NULL,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_management_token (token_hash),
    KEY ix_management_media (media_id, revoked_at),
    CONSTRAINT fk_management_media FOREIGN KEY (media_id) REFERENCES media_files (id) ON DELETE RESTRICT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE share_links (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    resource_id BINARY(16) NOT NULL,
    media_id BIGINT UNSIGNED NOT NULL,
    short_code CHAR(22) CHARACTER SET ascii COLLATE ascii_bin NOT NULL,
    status ENUM('ready','claimed','viewing','burned','expired','revoked') NOT NULL DEFAULT 'ready',
    password_hash VARCHAR(255) CHARACTER SET ascii COLLATE ascii_bin NULL,
    expires_at DATETIME(6) NOT NULL,
    first_viewed_at DATETIME(6) NULL,
    burn_at DATETIME(6) NULL,
    burn_after_seconds TINYINT UNSIGNED NULL,
    max_views BIGINT UNSIGNED NULL,
    view_count BIGINT UNSIGNED NOT NULL DEFAULT 0,
    authorization_version BIGINT UNSIGNED NOT NULL DEFAULT 1,
    download_assistance BOOLEAN NOT NULL DEFAULT FALSE,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    updated_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_link_resource (resource_id),
    UNIQUE KEY uq_link_code (short_code),
    KEY ix_link_media (media_id, status, expires_at),
    KEY ix_link_burn (status, burn_at, id),
    KEY ix_link_expiry (status, expires_at, id),
    CONSTRAINT fk_link_media FOREIGN KEY (media_id) REFERENCES media_files (id) ON DELETE RESTRICT,
    CONSTRAINT ck_link_max_views CHECK (max_views IS NULL OR max_views > 0),
    CONSTRAINT ck_link_view_count CHECK (max_views IS NULL OR view_count <= max_views),
    -- A CHECK that evaluates to NULL passes, hence the explicit IS NOT NULL.
    CONSTRAINT ck_link_burn_policy CHECK (burn_after_seconds IS NULL
        OR (burn_after_seconds IN (3, 5, 10, 15) AND max_views IS NOT NULL AND max_views = 1)),
    CONSTRAINT ck_link_burn_started CHECK (burn_at IS NULL
        OR (burn_after_seconds IS NOT NULL AND first_viewed_at IS NOT NULL AND burn_at > first_viewed_at)),
    CONSTRAINT ck_link_burn_viewed CHECK (burn_after_seconds IS NULL OR view_count = 0 OR burn_at IS NOT NULL)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE view_sessions (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    resource_id BINARY(16) NOT NULL,
    link_id BIGINT UNSIGNED NOT NULL,
    anonymous_session_id BIGINT UNSIGNED NOT NULL,
    token_hash BINARY(32) NOT NULL,
    key_version INT UNSIGNED NOT NULL,
    authorization_version BIGINT UNSIGNED NOT NULL,
    expires_at DATETIME(6) NOT NULL,
    revoked_at DATETIME(6) NULL,
    idempotency_hash BINARY(32) NOT NULL,
    request_hash BINARY(32) NOT NULL,
    viewer_alias VARCHAR(64) CHARACTER SET ascii NOT NULL,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_view_resource (resource_id),
    UNIQUE KEY uq_view_token (token_hash),
    UNIQUE KEY uq_view_idempotency (link_id, anonymous_session_id, idempotency_hash),
    KEY ix_view_expiry (link_id, expires_at),
    CONSTRAINT fk_view_link FOREIGN KEY (link_id) REFERENCES share_links (id) ON DELETE RESTRICT,
    CONSTRAINT fk_view_anonymous FOREIGN KEY (anonymous_session_id) REFERENCES anonymous_sessions (id) ON DELETE RESTRICT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE admin_users (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    issuer VARCHAR(255) CHARACTER SET ascii COLLATE ascii_bin NOT NULL,
    subject VARCHAR(255) CHARACTER SET ascii COLLATE ascii_bin NOT NULL,
    role ENUM('reviewer','administrator') NOT NULL,
    disabled_at DATETIME(6) NULL,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    updated_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_admin_identity (issuer, subject)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE auth_sessions (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    token_hash BINARY(32) NOT NULL,
    key_version INT UNSIGNED NOT NULL,
    kind ENUM('management','admin','password_grant') NOT NULL,
    media_id BIGINT UNSIGNED NULL,
    link_id BIGINT UNSIGNED NULL,
    admin_id BIGINT UNSIGNED NULL,
    anonymous_session_id BIGINT UNSIGNED NULL,
    authorization_version BIGINT UNSIGNED NOT NULL,
    expires_at DATETIME(6) NOT NULL,
    revoked_at DATETIME(6) NULL,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_auth_token (token_hash),
    KEY ix_auth_expiry (expires_at, id),
    CONSTRAINT fk_auth_media FOREIGN KEY (media_id) REFERENCES media_files (id) ON DELETE RESTRICT,
    CONSTRAINT fk_auth_link FOREIGN KEY (link_id) REFERENCES share_links (id) ON DELETE RESTRICT,
    CONSTRAINT fk_auth_admin FOREIGN KEY (admin_id) REFERENCES admin_users (id) ON DELETE RESTRICT,
    CONSTRAINT fk_auth_anonymous FOREIGN KEY (anonymous_session_id) REFERENCES anonymous_sessions (id) ON DELETE RESTRICT,
    -- Exactly the one scope that belongs to the kind; a session can never span scopes.
    CONSTRAINT ck_auth_scope CHECK (
        (kind = 'management' AND media_id IS NOT NULL AND link_id IS NULL AND admin_id IS NULL)
        OR (kind = 'admin' AND admin_id IS NOT NULL AND media_id IS NULL AND link_id IS NULL)
        OR (kind = 'password_grant' AND link_id IS NOT NULL AND anonymous_session_id IS NOT NULL
            AND media_id IS NULL AND admin_id IS NULL))
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
