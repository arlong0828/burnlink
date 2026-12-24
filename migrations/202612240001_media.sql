CREATE TABLE media_files (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    resource_id BINARY(16) NOT NULL,
    kind ENUM('image','video') NOT NULL,
    status ENUM('pending','processing','review','ready','rejected') NOT NULL DEFAULT 'pending',
    deletion_status ENUM('active','delete_pending','deleting','deleted') NOT NULL DEFAULT 'active',
    size BIGINT UNSIGNED NOT NULL,
    expires_at DATETIME(6) NOT NULL,
    deleted_at DATETIME(6) NULL,
    version BIGINT UNSIGNED NOT NULL DEFAULT 1,
    created_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    updated_at DATETIME(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6) ON UPDATE CURRENT_TIMESTAMP(6),
    UNIQUE KEY uq_media_resource (resource_id),
    KEY ix_media_cleanup (deletion_status, expires_at, id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
