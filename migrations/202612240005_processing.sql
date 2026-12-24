-- Set once the untrusted upload and its snapshot were removed after processing finished.
ALTER TABLE upload_sessions
    ADD COLUMN sources_deleted_at DATETIME(6) NULL,
    ADD KEY ix_upload_sources (sources_deleted_at, status, expires_at, id);
