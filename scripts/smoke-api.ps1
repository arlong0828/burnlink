$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
New-Item -ItemType Directory -Path "$PWD/.cache" -Force | Out-Null
cargo build -p securelink-api --locked --offline
if ($LASTEXITCODE -ne 0) { throw 'API build failed.' }
$portProbe = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
$portProbe.Start()
$testPort = $portProbe.LocalEndpoint.Port
$portProbe.Stop()
$previousPort = $env:SECURELINK_PORT
$env:SECURELINK_PORT = [string]$testPort
# Closed loopback ports stand in for unavailable dependencies.
$settings = [ordered]@{
    DATABASE_URL = 'mysql://user:unused@127.0.0.1:1/securelink'
    REDIS_URL = 'redis://127.0.0.1:1/'
    APP_ENV = 'development'
    PUBLIC_BASE_URL = 'http://localhost'
    UPLOAD_ENABLED = 'false'
    UPLOAD_INVITE = 'unused'
    TOKEN_HASH_KEY = 'a' * 64
    IP_HASH_KEY = 'b' * 64
    TURNSTILE_SITE_KEY = 'unused'
    TURNSTILE_SECRET = 'unused'
    TURNSTILE_ALLOWED_HOSTNAMES = 'localhost'
    TURNSTILE_EXPECTED_ACTION = 'upload'
    S3_ENDPOINT = 'http://127.0.0.1:1'
    S3_REGION = 'auto'
    # Virtual-host addressing is impossible with an IP address.
    S3_FORCE_PATH_STYLE = 'true'
    S3_ACCESS_KEY_ID = 'unused'
    S3_SECRET_ACCESS_KEY = 'unused'
    S3_QUARANTINE_BUCKET = 'quarantine'
    S3_PRIVATE_BUCKET = 'private'
    GLOBAL_STORAGE_LIMIT_BYTES = '1'
}
foreach ($name in $settings.Keys) { Set-Item "Env:$name" $settings[$name] }
$apiProcess = Start-Process -FilePath "$PWD/target/debug/securelink-api.exe" -PassThru -WindowStyle Hidden -RedirectStandardOutput "$PWD/.cache/api-smoke.stdout.log" -RedirectStandardError "$PWD/.cache/api-smoke.stderr.log"
try {
    Start-Sleep -Seconds 2
    $apiProcess.Refresh()
    if ($apiProcess.HasExited) { throw 'API exited before smoke check; inspect stderr.' }
    $health = Invoke-WebRequest -Uri "http://127.0.0.1:$testPort/health" -UseBasicParsing
    if ($health.StatusCode -ne 200) { throw 'Health status invalid.' }
    if (($health.Content | ConvertFrom-Json).status -ne 'ok') { throw 'Health payload invalid.' }
    # PowerShell/.NET versions can split or reorder comma-separated directives.
    $cacheValue = @($health.Headers['Cache-Control']) -join ','
    $cacheDirectives = @($cacheValue -split ',' | ForEach-Object { $_.Trim().ToLowerInvariant() })
    if ($cacheDirectives -notcontains 'private' -or $cacheDirectives -notcontains 'no-store' -or $cacheDirectives -contains 'public') {
        throw "Cache protection invalid: $cacheValue"
    }
    $referrerValue = (@($health.Headers['Referrer-Policy']) -join ',').Trim()
    if ($referrerValue -ne 'no-referrer') { throw "Referrer protection invalid: $referrerValue" }
    if (-not $health.Headers['X-Request-ID']) { throw 'Request correlation missing.' }
    $readyCode = 0
    try { $readyCode = (Invoke-WebRequest -Uri "http://127.0.0.1:$testPort/ready" -UseBasicParsing).StatusCode }
    catch { if ($_.Exception.Response) { $readyCode = [int]$_.Exception.Response.StatusCode } else { throw } }
    if ($readyCode -ne 503) { throw 'Service without dependencies must not report ready.' }
    Write-Output 'API smoke passed: health, headers, request ID, readiness fail-closed.'
} finally {
    $env:SECURELINK_PORT = $previousPort
    Remove-Item ($settings.Keys | ForEach-Object { "Env:$_" }) -ErrorAction SilentlyContinue
    if (-not $apiProcess.HasExited) { Stop-Process -Id $apiProcess.Id }
}
