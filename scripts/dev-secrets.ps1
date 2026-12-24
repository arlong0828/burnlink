# Generates development-only secrets. Existing files are kept, because the MySQL volume
# stores the passwords it was initialized with.
$ErrorActionPreference = 'Stop'
$directory = Join-Path (Split-Path -Parent $PSScriptRoot) 'deploy/dev/secrets'
New-Item -ItemType Directory -Path $directory -Force | Out-Null

function New-RandomHex {
    $bytes = [byte[]]::new(32)
    $generator = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    try { $generator.GetBytes($bytes) } finally { $generator.Dispose() }
    return -join ($bytes | ForEach-Object { $_.ToString('x2') })
}
function Set-Secret([string]$Name, [string]$Value) {
    $path = Join-Path $directory $Name
    if (-not (Test-Path -LiteralPath $path)) { [System.IO.File]::WriteAllText($path, $Value) }
}
function Get-Secret([string]$Name) {
    Set-Secret $Name (New-RandomHex)
    return [System.IO.File]::ReadAllText((Join-Path $directory $Name))
}

foreach ($name in 'mysql_root_password', 'token_hash_key', 'ip_hash_key', 'upload_invite') { Get-Secret $name | Out-Null }
foreach ($role in 'migrate', 'api', 'worker') {
    $password = Get-Secret "mysql_${role}_password"
    Set-Secret "${role}_database_url" "mysql://securelink_${role}:$password@mysql:3306/securelink?ssl-mode=REQUIRED"
}

$redisPassword = Get-Secret 'redis_password'
Set-Secret 'redis_acl' "user default off`nuser securelink on >$redisPassword ~securelink:* &securelink:* +@all -@admin -@dangerous`n"
Set-Secret 'redis_url' "redis://securelink:$redisPassword@redis:6379/"

$roles = [ordered]@{
    admin  = @('Admin')
    # The API seals uploads and reads published media; only the worker writes published media.
    api    = @('Read:securelink-quarantine', 'Write:securelink-quarantine', 'Read:securelink-private')
    worker = @('Read:securelink-quarantine', 'Write:securelink-quarantine', 'Read:securelink-private', 'Write:securelink-private')
}
$identities = foreach ($role in $roles.Keys) {
    $key = "securelink-$role"
    $secret = Get-Secret "storage_${role}_secret"
    Set-Secret "storage_${role}_curl" "user = `"${key}:$secret`"`n"
    @{ name = $role; credentials = @(@{ accessKey = $key; secretKey = $secret }); actions = @($roles[$role]) }
}
Set-Secret 'storage_identities.json' (@{ identities = @($identities) } | ConvertTo-Json -Depth 6)
Write-Output "Development secrets are in $directory (ignored by git)."
