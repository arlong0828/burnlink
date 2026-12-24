-- Least privilege per service. Applied after every migration by the migration account.
-- New tables are inaccessible to the services until listed here.

GRANT SELECT, INSERT, UPDATE ON securelink.media_files TO 'securelink_api'@'%';
GRANT SELECT ON securelink.media_variants TO 'securelink_api'@'%';
GRANT SELECT, INSERT, UPDATE ON securelink.anonymous_sessions TO 'securelink_api'@'%';
GRANT SELECT, INSERT, UPDATE ON securelink.upload_sessions TO 'securelink_api'@'%';
GRANT SELECT, INSERT, UPDATE ON securelink.quota_reservations TO 'securelink_api'@'%';
-- UPDATE is required for SELECT ... FOR UPDATE.
GRANT SELECT, UPDATE ON securelink.quota_gate TO 'securelink_api'@'%';
GRANT SELECT, INSERT, UPDATE ON securelink.management_tokens TO 'securelink_api'@'%';
GRANT SELECT, INSERT, UPDATE ON securelink.share_links TO 'securelink_api'@'%';
GRANT SELECT, INSERT, UPDATE ON securelink.view_sessions TO 'securelink_api'@'%';
GRANT SELECT, INSERT, UPDATE ON securelink.auth_sessions TO 'securelink_api'@'%';
GRANT SELECT, INSERT, UPDATE ON securelink.reports TO 'securelink_api'@'%';
GRANT SELECT, INSERT, UPDATE ON securelink.legal_holds TO 'securelink_api'@'%';
GRANT SELECT, INSERT ON securelink.media_jobs TO 'securelink_api'@'%';
GRANT SELECT, INSERT ON securelink.audit_logs TO 'securelink_api'@'%';
GRANT SELECT, INSERT ON securelink.security_events TO 'securelink_api'@'%';
-- Write-only: the API records deletions but cannot read or change the ledger.
GRANT INSERT ON securelink.deletion_tombstones TO 'securelink_api'@'%';
-- Administrators are provisioned out of band, never through the public API account.
GRANT SELECT ON securelink.admin_users TO 'securelink_api'@'%';

GRANT SELECT, UPDATE ON securelink.media_files TO 'securelink_worker'@'%';
GRANT SELECT, INSERT, DELETE ON securelink.media_variants TO 'securelink_worker'@'%';
GRANT SELECT, UPDATE ON securelink.upload_sessions TO 'securelink_worker'@'%';
GRANT SELECT, UPDATE ON securelink.quota_reservations TO 'securelink_worker'@'%';
GRANT SELECT, UPDATE ON securelink.share_links TO 'securelink_worker'@'%';
GRANT SELECT, UPDATE ON securelink.view_sessions TO 'securelink_worker'@'%';
GRANT SELECT, UPDATE ON securelink.management_tokens TO 'securelink_worker'@'%';
GRANT SELECT, UPDATE ON securelink.auth_sessions TO 'securelink_worker'@'%';
GRANT SELECT, INSERT, UPDATE ON securelink.media_jobs TO 'securelink_worker'@'%';
GRANT SELECT ON securelink.legal_holds TO 'securelink_worker'@'%';
GRANT SELECT, INSERT, UPDATE ON securelink.deletion_tombstones TO 'securelink_worker'@'%';
GRANT INSERT ON securelink.security_events TO 'securelink_worker'@'%';
