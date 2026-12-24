-- Lets a repeated request find the link it already created.
ALTER TABLE share_links
    ADD COLUMN idempotency_hash BINARY(32) NULL,
    ADD COLUMN request_hash BINARY(32) NULL,
    ADD UNIQUE KEY uq_link_idempotency (media_id, idempotency_hash),
    ADD CONSTRAINT ck_link_idempotency CHECK ((idempotency_hash IS NULL) = (request_hash IS NULL));

-- Finds the current session of a viewer.
ALTER TABLE view_sessions ADD KEY ix_view_viewer (link_id, anonymous_session_id, id);
