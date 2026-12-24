-- A single row serializes quota decisions, so concurrent reservations cannot exceed the limits.
CREATE TABLE quota_gate (
    id TINYINT UNSIGNED NOT NULL PRIMARY KEY,
    CONSTRAINT ck_quota_gate_single CHECK (id = 1)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

INSERT INTO quota_gate (id) VALUES (1);

ALTER TABLE quota_reservations ADD KEY ix_quota_usage (status, bytes);
