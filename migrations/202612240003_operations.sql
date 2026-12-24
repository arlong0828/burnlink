-- Durable jobs, reports, audit trail, legal holds and deletion ledger.

CREATE TABLE media_jobs (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    media_id BIGINT UNSIGNED NOT NULL,
    kind ENUM('process','delete','reconcile') NOT NULL,
    status ENUM('queued','running','retry','done','dead') NOT NULL DEFAULT 'queued',
    dedupe_key VARCHAR(128) CHARACTER SET ascii COLLATE ascii_bin NOT NULL,
    attempts INT UNSIGNED NOT NULL DEFAULT 0,
    available_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    lease_until DATETIME(6) NULL,
    fence BIGINT UNSIGNED NOT NULL DEFAULT 0,
    owner VARCHAR(64) CHARACTER SET ascii COLLATE ascii_bin NULL,
    error_code VARCHAR(64) CHARACTER SET ascii NULL,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    updated_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_job_dedupe (dedupe_key),
    -- Workers claim per kind; leading with kind lets LIMIT 1 lock a single row.
    KEY ix_job_claim (kind, status, available_at, id),
    KEY ix_job_lease (status, lease_until, id),
    CONSTRAINT fk_job_media FOREIGN KEY (media_id) REFERENCES media_files (id) ON DELETE RESTRICT,
    CONSTRAINT ck_job_lease CHECK ((status = 'running') = (lease_until IS NOT NULL AND owner IS NOT NULL))
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE reports (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    resource_id BINARY(16) NOT NULL,
    link_id BIGINT UNSIGNED NULL,
    media_id BIGINT UNSIGNED NULL,
    category ENUM('illegal','nonconsensual','child_safety','malware','copyright','other') NOT NULL,
    description VARCHAR(2000) NOT NULL,
    status ENUM('new','triaged','actioned','dismissed') NOT NULL DEFAULT 'new',
    assigned_admin_id BIGINT UNSIGNED NULL,
    resolved_at DATETIME(6) NULL,
    version BIGINT UNSIGNED NOT NULL DEFAULT 1,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    updated_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_report_resource (resource_id),
    KEY ix_report_queue (status, created_at, id),
    CONSTRAINT fk_report_link FOREIGN KEY (link_id) REFERENCES share_links (id) ON DELETE RESTRICT,
    CONSTRAINT fk_report_media FOREIGN KEY (media_id) REFERENCES media_files (id) ON DELETE RESTRICT,
    CONSTRAINT fk_report_admin FOREIGN KEY (assigned_admin_id) REFERENCES admin_users (id) ON DELETE RESTRICT,
    CONSTRAINT ck_report_resolved CHECK ((status IN ('actioned','dismissed')) = (resolved_at IS NOT NULL))
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE security_events (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    event_type VARCHAR(64) CHARACTER SET ascii NOT NULL,
    request_id CHAR(36) CHARACTER SET ascii NULL,
    subject_hash BINARY(32) NULL,
    severity ENUM('info','warning','critical') NOT NULL,
    safe_details JSON NOT NULL,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    KEY ix_event_time (created_at, id),
    KEY ix_event_type (event_type, created_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

-- Append-only: application accounts are granted INSERT and SELECT only.
CREATE TABLE audit_logs (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    admin_id BIGINT UNSIGNED NULL,
    action VARCHAR(64) CHARACTER SET ascii NOT NULL,
    target_resource_id BINARY(16) NULL,
    request_id CHAR(36) CHARACTER SET ascii NULL,
    reason VARCHAR(500) NOT NULL,
    safe_diff JSON NOT NULL,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    KEY ix_audit_time (created_at, id),
    KEY ix_audit_target (target_resource_id, created_at),
    CONSTRAINT fk_audit_admin FOREIGN KEY (admin_id) REFERENCES admin_users (id) ON DELETE RESTRICT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

-- A hold only blocks physical deletion. It never restores public access.
CREATE TABLE legal_holds (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    resource_id BINARY(16) NOT NULL,
    media_id BIGINT UNSIGNED NOT NULL,
    case_id VARCHAR(128) NOT NULL,
    status ENUM('active','released') NOT NULL DEFAULT 'active',
    authority_reference VARCHAR(255) NOT NULL,
    legal_basis VARCHAR(500) NOT NULL,
    scope VARCHAR(500) NOT NULL,
    reason VARCHAR(500) NOT NULL,
    starts_at DATETIME(6) NOT NULL,
    review_at DATETIME(6) NOT NULL,
    retain_until DATETIME(6) NOT NULL,
    created_by BIGINT UNSIGNED NOT NULL,
    released_by BIGINT UNSIGNED NULL,
    released_at DATETIME(6) NULL,
    version BIGINT UNSIGNED NOT NULL DEFAULT 1,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    updated_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_hold_resource (resource_id),
    UNIQUE KEY uq_hold_case (media_id, case_id),
    KEY ix_hold_media (media_id, status),
    KEY ix_hold_review (status, review_at, id),
    CONSTRAINT fk_hold_media FOREIGN KEY (media_id) REFERENCES media_files (id) ON DELETE RESTRICT,
    CONSTRAINT fk_hold_creator FOREIGN KEY (created_by) REFERENCES admin_users (id) ON DELETE RESTRICT,
    CONSTRAINT fk_hold_releaser FOREIGN KEY (released_by) REFERENCES admin_users (id) ON DELETE RESTRICT,
    CONSTRAINT ck_hold_period CHECK (retain_until > starts_at),
    CONSTRAINT ck_hold_released CHECK ((status = 'released') = (released_by IS NOT NULL AND released_at IS NOT NULL))
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

-- No foreign key: the ledger must outlive the media row and be replayable after a restore.
CREATE TABLE deletion_tombstones (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    resource_id BINARY(16) NOT NULL,
    deleted_at DATETIME(6) NOT NULL,
    reason VARCHAR(64) CHARACTER SET ascii NOT NULL,
    exported_at DATETIME(6) NULL,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_tombstone_resource (resource_id),
    KEY ix_tombstone_export (exported_at, id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
