# Restore drill on disposable MySQL servers: nothing deleted, burned or revoked after the
# backup may come back. Needs the migrate image built by compose.dev.yaml.
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$id = [guid]::NewGuid().ToString('N').Substring(0, 8)
$network = "securelink-drill-$id"
$volume = "securelink-drill-$id"
$password = [guid]::NewGuid().ToString('N')
$image = 'mysql:8.4'

function Assert([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw "FAILED: $Message" }
    Write-Output "ok   $Message"
}
function Invoke-Sql([string]$Server, [string]$Sql) {
    # The trailing comment absorbs the line ending PowerShell appends.
    $output = "$Sql -- " | docker exec -i -e "MYSQL_PWD=$password" "$network-$Server" mysql '--host=127.0.0.1' -uroot -N securelink 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) { throw "SQL failed: $output" }
    return $output.Trim()
}
function Invoke-Tool([string]$Server, [string]$User, [string[]]$Arguments) {
    $script:toolOutput = docker run --rm --network $network -v "${volume}:/backup" -v "${PWD}/deploy/backup:/scripts:ro" `
        -e "MYSQL_HOST=$network-$Server" -e "MYSQL_USER=$User" -e MYSQL_PASSWORD_FILE=/backup/password -e BACKUP_DIR=/backup `
        -e BACKUP_CERTIFICATE_FILE=/backup/cert.pem -e BACKUP_PRIVATE_KEY_FILE=/backup/key.pem `
        --entrypoint bash $image @Arguments 2>&1 | Out-String
    return $LASTEXITCODE -eq 0
}
function Get-Newest([string]$Kind) {
    return (docker run --rm -v "${volume}:/backup" --entrypoint bash $image -c "ls /backup/$Kind-*.cms | tail -1").Trim()
}

try {
    docker network create $network | Out-Null
    docker volume create $volume | Out-Null
    docker run --rm -v "${volume}:/backup" --entrypoint bash $image -c "printf %s $password > /backup/password && openssl req -x509 -newkey rsa:3072 -nodes -subj /CN=drill -days 2 -keyout /backup/key.pem -out /backup/cert.pem 2>/dev/null"
    foreach ($server in 'old', 'new') {
        docker run -d --rm --name "$network-$server" --network $network --tmpfs '/var/lib/mysql:rw,size=1g' -e "MYSQL_ROOT_PASSWORD=$password" -e MYSQL_DATABASE=securelink $image --skip-log-bin --innodb-flush-log-at-trx-commit=0 | Out-Null
    }
    foreach ($server in 'old', 'new') {
        $ready = $false
        foreach ($attempt in 1..60) {
            docker exec -e "MYSQL_PWD=$password" "$network-$server" mysql '--host=127.0.0.1' -uroot -e 'SELECT 1' 2>&1 | Out-Null
            if ($LASTEXITCODE -eq 0) { $ready = $true; break }
            Start-Sleep -Seconds 1
        }
        if (-not $ready) { throw "MySQL $server did not become ready." }
    }
    docker run --rm --network $network -e "DATABASE_URL=mysql://root:$password@$network-old:3306/securelink?ssl-mode=REQUIRED" securelink-dev-migrate | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Migration failed.' }
    Invoke-Sql 'old' "CREATE USER 'reader'@'%' IDENTIFIED BY '$password'; GRANT SELECT ON securelink.* TO 'reader'@'%';" | Out-Null

    # Media 1 untouched, 2 deleted later, 3 burned later, 4 taken down under a new hold,
    # 5 has a hold that is released later.
    Invoke-Sql 'old' @'
INSERT INTO admin_users (id, issuer, subject, role) VALUES (1, 'drill', 'drill', 'administrator');
INSERT INTO anonymous_sessions (id, token_hash, key_version, expires_at) VALUES (1, RANDOM_BYTES(32), 1, '2099-01-01');
INSERT INTO media_files (id, resource_id, kind, status, moderation_status, size, expires_at)
SELECT n, UNHEX(LPAD(n, 32, '0')), 'image', 'ready', 'eligible', 1, '2099-01-01' FROM (SELECT 1 n UNION SELECT 2 UNION SELECT 3 UNION SELECT 4 UNION SELECT 5) x;
INSERT INTO share_links (id, resource_id, media_id, short_code, expires_at, burn_after_seconds, max_views)
SELECT id, resource_id, id, LPAD(id, 22, 'a'), '2099-01-01', IF(id = 3, 5, NULL), IF(id = 3, 1, NULL) FROM media_files;
INSERT INTO management_tokens (media_id, token_hash, key_version, expires_at) SELECT id, RANDOM_BYTES(32), 1, '2099-01-01' FROM media_files;
INSERT INTO auth_sessions (token_hash, key_version, kind, media_id, authorization_version, expires_at) VALUES (RANDOM_BYTES(32), 1, 'management', 1, 1, '2099-01-01');
INSERT INTO legal_holds (id, resource_id, media_id, case_id, authority_reference, legal_basis, scope, reason, starts_at, review_at, retain_until, created_by)
VALUES (1, RANDOM_BYTES(16), 5, 'old-case', 'r', 'b', 's', CONVERT(UNHEX('E4B8ADE69687') USING utf8mb4), NOW(6), '2099-01-01', '2099-01-01', 1);
'@ | Out-Null
    Assert (Invoke-Tool 'old' 'reader' @('/scripts/backup.sh', 'backup')) 'backup needs read access only'
    $metadata = Get-Newest 'metadata'
    Assert (Invoke-Tool 'old' 'reader' @('/scripts/backup.sh', 'ledger')) 'ledger exported'

    Invoke-Sql 'old' @'
INSERT INTO deletion_tombstones (resource_id, deleted_at, reason) SELECT resource_id, NOW(6), 'revoked' FROM media_files WHERE id IN (2, 4);
UPDATE media_files SET deletion_status = 'delete_pending' WHERE id IN (2, 4);
UPDATE share_links SET status = 'burned', view_count = 1, first_viewed_at = NOW(6), burn_at = NOW(6) + INTERVAL 5 SECOND WHERE id = 3;
UPDATE legal_holds SET status = 'released', released_by = 1, released_at = NOW(6), version = 2 WHERE id = 1;
INSERT INTO legal_holds (id, resource_id, media_id, case_id, authority_reference, legal_basis, scope, reason, starts_at, review_at, retain_until, created_by)
VALUES (2, RANDOM_BYTES(16), 4, 'new-case', 'r', 'b', 's', 'r', NOW(6), '2099-01-01', '2099-01-01', 1);
'@ | Out-Null
    Start-Sleep -Seconds 1
    Assert (Invoke-Tool 'old' 'reader' @('/scripts/backup.sh', 'ledger')) 'newer ledger exported'
    $ledger = Get-Newest 'ledger'

    # Refusals come first, because each must leave the target empty.
    Assert (-not (Invoke-Tool 'new' 'root' @('/scripts/restore.sh', $ledger, $metadata))) 'restore refuses a ledger older than the backup'
    docker run --rm -v "${volume}:/backup" --entrypoint bash $image -c "cp $metadata /backup/metadata-00000000T000000Z.sql.gz.cms && printf X | dd of=/backup/metadata-00000000T000000Z.sql.gz.cms bs=1 seek=1500 conv=notrunc 2>/dev/null"
    Assert (-not (Invoke-Tool 'new' 'root' @('/scripts/restore.sh', '/backup/metadata-00000000T000000Z.sql.gz.cms', $ledger))) 'restore refuses a modified backup'
    Assert ((Invoke-Sql 'new' 'SHOW TABLES;') -eq '') 'refused restores change nothing'

    Assert (Invoke-Tool 'new' 'root' @('/scripts/restore.sh', $metadata, $ledger)) "restore succeeds $toolOutput"
    Assert ((Invoke-Sql 'new' 'SELECT GROUP_CONCAT(deletion_status ORDER BY id) FROM media_files;') -eq 'active,delete_pending,active,delete_pending,active') 'deleted and taken down media stay deleted'
    Assert ((Invoke-Sql 'new' "SELECT COUNT(*) FROM share_links WHERE status <> 'revoked';") -eq '0') 'no link comes back, including the burned one'
    Assert ((Invoke-Sql 'new' 'SELECT (SELECT COUNT(*) FROM auth_sessions WHERE revoked_at IS NULL) + (SELECT COUNT(*) FROM anonymous_sessions WHERE expires_at > UTC_TIMESTAMP(6));') -eq '0') 'all sessions are revoked'
    Assert ((Invoke-Sql 'new' 'SELECT COUNT(*) FROM management_tokens WHERE revoked_at IS NULL;') -eq '5') 'owners keep their management credentials'
    Assert ((Invoke-Sql 'new' 'SELECT GROUP_CONCAT(CONCAT(case_id, status) ORDER BY id) FROM legal_holds;') -eq 'old-casereleased,new-caseactive') 'legal holds match the ledger'
    Assert ((Invoke-Sql 'new' "SELECT COUNT(*) FROM legal_holds WHERE HEX(reason) = 'E4B8ADE69687';") -eq '1') 'text survives unchanged'
    Assert (-not (Invoke-Tool 'new' 'root' @('/scripts/restore.sh', $metadata, $ledger))) 'restore refuses a database that is not empty'

    # A hold on media newer than the backup must stop the restore instead of vanishing.
    Invoke-Sql 'old' "INSERT INTO media_files (id, resource_id, kind, size, expires_at) VALUES (6, UNHEX(LPAD(6, 32, '0')), 'image', 1, '2099-01-01'); INSERT INTO legal_holds (resource_id, media_id, case_id, authority_reference, legal_basis, scope, reason, starts_at, review_at, retain_until, created_by) VALUES (RANDOM_BYTES(16), 6, 'late', 'r', 'b', 's', 'r', NOW(6), '2099-01-01', '2099-01-01', 1);" | Out-Null
    Start-Sleep -Seconds 1
    Invoke-Tool 'old' 'reader' @('/scripts/backup.sh', 'ledger') | Out-Null
    Invoke-Sql 'new' 'DROP DATABASE securelink; CREATE DATABASE securelink;' | Out-Null
    Assert (-not (Invoke-Tool 'new' 'root' @('/scripts/restore.sh', $metadata, (Get-Newest 'ledger'))) -and $toolOutput -match '1 legal holds') 'an unknown legal hold stops the restore'
    Write-Output 'Restore drill passed. It covers database metadata, not stored objects.'
} finally {
    docker rm -f "$network-old" "$network-new" 2>&1 | Out-Null
    docker volume rm $volume 2>&1 | Out-Null
    docker network rm $network 2>&1 | Out-Null
}
