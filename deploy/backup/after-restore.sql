-- Applied to a freshly restored database before any service may connect.
SET SESSION time_zone = '+00:00';
START TRANSACTION;

INSERT IGNORE INTO deletion_tombstones (resource_id, deleted_at, reason)
SELECT resource_id, deleted_at, reason FROM restore_tombstones;

-- Everything deleted or taken down since the backup is deleted again.
UPDATE media_files m JOIN deletion_tombstones t ON t.resource_id = m.resource_id
SET m.deletion_status = 'delete_pending', m.version = m.version + 1
WHERE m.deletion_status = 'active';

-- Holds created or released since the backup. Rows with unknown references stay behind and
-- stop the restore.
UPDATE legal_holds l JOIN restore_holds h ON h.resource_id = l.resource_id
LEFT JOIN admin_users a ON a.id = h.released_by
SET l.status = h.status, l.released_by = h.released_by, l.released_at = h.released_at,
    l.review_at = h.review_at, l.retain_until = h.retain_until, l.reason = h.reason, l.version = h.version
WHERE h.version > l.version AND (h.released_by IS NULL OR a.id IS NOT NULL);
INSERT INTO legal_holds (resource_id, media_id, case_id, status, authority_reference, legal_basis, scope,
    reason, starts_at, review_at, retain_until, created_by, released_by, released_at, version, created_at)
SELECT h.resource_id, h.media_id, h.case_id, h.status, h.authority_reference, h.legal_basis, h.scope,
    h.reason, h.starts_at, h.review_at, h.retain_until, h.created_by, h.released_by, h.released_at, h.version, h.created_at
FROM restore_holds h JOIN media_files m ON m.id = h.media_id JOIN admin_users a ON a.id = h.created_by
LEFT JOIN admin_users r ON r.id = h.released_by LEFT JOIN legal_holds l ON l.resource_id = h.resource_id
WHERE l.id IS NULL AND (h.released_by IS NULL OR r.id IS NOT NULL);

-- The backup may predate a burn, a used view, a password change or a revocation, so no link
-- in it can be trusted. Owners can create new links with their management credential.
UPDATE share_links SET status = 'revoked', authorization_version = authorization_version + 1
WHERE status IN ('ready', 'claimed', 'viewing');
UPDATE view_sessions SET revoked_at = NOW(6) WHERE revoked_at IS NULL;
UPDATE auth_sessions SET revoked_at = NOW(6) WHERE revoked_at IS NULL;
UPDATE anonymous_sessions SET expires_at = NOW(6) WHERE expires_at > NOW(6);
UPDATE upload_sessions SET expires_at = NOW(6) WHERE status IN ('created', 'uploaded') AND expires_at > NOW(6);

COMMIT;
