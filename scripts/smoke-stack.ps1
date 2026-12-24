# Verifies the running development stack, including dependency failure and recovery.
# Start it first: docker compose -f compose.dev.yaml up -d --build --wait
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$port = if ($env:SECURELINK_HTTP_PORT) { $env:SECURELINK_HTTP_PORT } else { '8088' }
$base = "http://127.0.0.1:$port"
$compose = @('compose', '-f', 'compose.dev.yaml')
$secrets = Join-Path $PWD 'deploy/dev/secrets'

function Assert([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw "FAILED: $Message" }
    Write-Output "ok   $Message"
}
function Get-Page([string]$Path) {
    try { return Invoke-WebRequest -Uri "$base$Path" -UseBasicParsing -TimeoutSec 10 }
    catch { if ($_.Exception.Response) { return $_.Exception.Response } else { throw } }
}
# PowerShell appends CRLF to piped text; the trailing comment absorbs it.
function Read-ShellScript([string]$Path) { return [System.IO.File]::ReadAllText("$PWD/$Path") + "#" }
function Get-ReadyStatus {
    # /ready is internal, so ask from inside the edge network.
    $output = docker @compose exec -T nginx wget -S -O /dev/null -T 6 http://api:3000/ready 2>&1 | Out-String
    if ($output -match 'HTTP/1\.1 (\d{3})') { return [int]$Matches[1] }
    return 0
}
function Wait-Ready([int]$Expected, [int]$Seconds) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    do {
        if ((Get-ReadyStatus) -eq $Expected) { return $true }
        Start-Sleep -Milliseconds 500
    } while ((Get-Date) -lt $deadline)
    return $false
}
function Invoke-Sql([string]$Role, [string]$Sql) {
    $script:sqlOutput = "$Sql" | docker @compose exec -T mysql sh -c "MYSQL_PWD=`$(cat /run/secrets/mysql_${Role}_password) mysql --host=127.0.0.1 --user=securelink_$Role --ssl-mode=REQUIRED -N securelink" 2>&1 | Out-String
    return $LASTEXITCODE -eq 0
}

# Published surface
$page = Get-Page '/'
Assert ($page.StatusCode -eq 200) 'frontend is served'
Assert ("$($page.Headers['Content-Security-Policy'])" -match "default-src 'none'") 'frontend sends a strict CSP'
Assert ((Get-Page '/health').StatusCode -eq 200) 'API is reachable through the proxy'
Assert ([int](Get-Page '/ready').StatusCode -eq 404) 'readiness is not public'
Assert ([int](Get-Page '/metrics').StatusCode -eq 404) 'metrics are not public'

# Container hardening
$ids = @(docker @compose ps -q)
$containers = (docker inspect $ids | Out-String) | ConvertFrom-Json
$published = @($containers | Where-Object { @($_.HostConfig.PortBindings.PSObject.Properties).Count -gt 0 })
Assert ($published.Count -eq 1 -and $published[0].Config.Labels.'com.docker.compose.service' -eq 'nginx') 'only nginx publishes a port'
$weak = @($containers | Where-Object {
        -not $_.HostConfig.ReadonlyRootfs -or $_.Config.User -in '', 'root', '0' -or
        $_.HostConfig.CapDrop -notcontains 'ALL' -or $_.HostConfig.Memory -le 0 -or
        $_.HostConfig.PidsLimit -le 0 -or $_.HostConfig.NanoCpus -le 0 -or $_.State.Health.Status -ne 'healthy' })
Assert ($containers.Count -eq 8 -and $weak.Count -eq 0) 'all 8 services are healthy, non-root, read-only and limited'
$apiPassword = [System.IO.File]::ReadAllText((Join-Path $secrets 'mysql_api_password'))
Assert (-not (docker inspect $ids | Out-String).Contains($apiPassword)) 'secrets are not in container metadata'

# Network isolation
docker @compose exec -T nginx nc -z -w 2 mysql 3306 2>&1 | Out-Null
Assert ($LASTEXITCODE -ne 0) 'proxy cannot reach the database'
docker @compose exec -T mysql timeout 3 bash -c 'exec 3<>/dev/tcp/1.1.1.1/443' 2>&1 | Out-Null
Assert ($LASTEXITCODE -ne 0) 'data network has no internet access'

# Database privileges
Assert (Invoke-Sql 'api' 'SELECT COUNT(*) FROM media_files;') 'API account can read media'
foreach ($sql in 'DELETE FROM media_files;', "UPDATE audit_logs SET reason = 'x';", 'DROP TABLE reports;', 'SELECT * FROM deletion_tombstones;', "INSERT INTO admin_users (issuer, subject, role) VALUES ('i', 's', 'administrator');") {
    Assert (-not (Invoke-Sql 'api' $sql) -and $sqlOutput -match 'denied') "API account is denied: $sql"
}

# The deployed worker recovers a lease left behind by a crashed one.
$setup = @'
INSERT INTO media_files (resource_id, kind, size, expires_at) VALUES (UNHEX(REPLACE(UUID(), '-', '')), 'image', 1, '2099-01-01');
INSERT INTO media_jobs (media_id, kind, status, dedupe_key, attempts, lease_until, owner) VALUES (LAST_INSERT_ID(), 'reconcile', 'running', 'smoke-lease', 1, NOW(6), 'crashed');
'@
$cleanup = "SELECT media_id INTO @media FROM media_jobs WHERE dedupe_key = 'smoke-lease'; DELETE FROM media_jobs WHERE dedupe_key = 'smoke-lease'; DELETE FROM media_files WHERE id = @media;"
Assert (Invoke-Sql 'migrate' $setup) 'expired lease created'
try {
    $recovered = $false
    foreach ($attempt in 1..20) {
        Invoke-Sql 'migrate' "SELECT status, error_code FROM media_jobs WHERE dedupe_key = 'smoke-lease';" | Out-Null
        if ($sqlOutput -match 'retry\s+lease_expired') { $recovered = $true; break }
        Start-Sleep -Milliseconds 500
    }
    Assert $recovered 'worker recovered the expired lease'
} finally { Invoke-Sql 'migrate' $cleanup | Out-Null }

# The deployed worker deletes expired media, including the attempt to delete absent objects.
$setup = @'
INSERT INTO media_files (resource_id, kind, size, expires_at) VALUES (UNHEX(REPLACE(UUID(), '-', '')), 'image', 1, NOW(6));
SET @media = LAST_INSERT_ID();
INSERT INTO anonymous_sessions (token_hash, key_version, expires_at) VALUES (RANDOM_BYTES(32), 1, NOW(6));
INSERT INTO upload_sessions (resource_id, media_id, anonymous_session_id, expected_bytes, declared_mime, quarantine_key, expires_at, idempotency_hash, request_hash)
VALUES (UNHEX(REPLACE(UUID(), '-', '')), @media, LAST_INSERT_ID(), 1, 'image/png', CONCAT('uploads/smoke-', UUID()), NOW(6), RANDOM_BYTES(32), RANDOM_BYTES(32));
SELECT @media;
'@
Assert (Invoke-Sql 'migrate' $setup) 'expired media created'
$media = [regex]::Match($sqlOutput, '(?m)^\d+').Value
$deleted = $false
foreach ($attempt in 1..40) {
    Invoke-Sql 'migrate' "SELECT m.deletion_status, COUNT(t.resource_id) FROM media_files m LEFT JOIN deletion_tombstones t ON t.resource_id = m.resource_id WHERE m.id = $media GROUP BY m.id;" | Out-Null
    if ($sqlOutput -match 'deleted\s+1') { $deleted = $true; break }
    Start-Sleep -Milliseconds 500
}
Assert $deleted 'worker deleted the expired media and recorded it'

# Storage and scanner
$apiCurl = [System.IO.File]::ReadAllText((Join-Path $secrets 'storage_api_curl'))
$apiCurl | docker @compose exec -T storage sh -c 'umask 077; cat > /tmp/api_curl' | Out-Null
try {
    $output = Read-ShellScript 'deploy/dev/storage-selftest.sh' | docker @compose exec -T storage sh 2>&1 | Out-String
    Assert ($LASTEXITCODE -eq 0) "storage enforces identities $output"
} finally { docker @compose exec -T storage rm -f /tmp/api_curl | Out-Null }
$output = Read-ShellScript 'deploy/dev/scan-selftest.sh' | docker @compose exec -T clamav sh 2>&1 | Out-String
Assert ($LASTEXITCODE -eq 0) "scanner detects the test signature $output"

# Readiness follows real dependency state without restarting the API.
Assert (Wait-Ready 200 10) 'ready while dependencies are up'
foreach ($service in 'redis', 'mysql') {
    # Pausing leaves connections open but silent, the harder case compared to a refused connection.
    docker @compose pause $service 2>&1 | Out-Null
    try {
        Assert (Wait-Ready 503 15) "not ready while $service hangs"
        Assert ((Get-Page '/health').StatusCode -eq 200) "still alive while $service hangs"
    } finally { docker @compose unpause $service 2>&1 | Out-Null }
    Assert (Wait-Ready 200 30) "ready again after $service recovers"
}
docker @compose stop redis 2>&1 | Out-Null
try { Assert (Wait-Ready 503 15) 'not ready while redis is stopped' }
finally { docker @compose start redis 2>&1 | Out-Null }
Assert (Wait-Ready 200 30) 'ready again after redis restarts'

# Share codes in paths must not reach any log.
# Presigned URLs are credentials. Storage is included because it receives them.
$logs = docker @compose logs --no-color nginx frontend api worker storage 2>&1 | Out-String
Assert (-not ($logs -match 'X-Amz-Signature|X-Amz-Credential')) 'presigned URLs are not logged'
$canary = 'canary' + [guid]::NewGuid().ToString('N')
Get-Page "/s/$canary" | Out-Null
Get-Page "/api/v1/share/$canary" | Out-Null
Start-Sleep -Seconds 1
Assert (-not (docker @compose logs --no-color nginx frontend api 2>&1 | Out-String).Contains($canary)) 'share paths are not logged'

Write-Output 'Stack smoke passed. This does not cover product features or production readiness.'
