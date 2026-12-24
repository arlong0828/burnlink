# Checks dependencies and the locally built images, and writes SBOMs to .cache/sbom.
# Needs: cargo-deny on PATH (or CARGO_DENY), Docker, and images built by compose.dev.yaml.
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$trivy = 'aquasec/trivy:0.77.0'
$failures = @()

$deny = if ($env:CARGO_DENY) { $env:CARGO_DENY } else { 'cargo-deny' }
& $deny check
if ($LASTEXITCODE -ne 0) { $failures += 'cargo-deny' }

Push-Location frontend
npm audit --audit-level=high
if ($LASTEXITCODE -ne 0) { $failures += 'npm audit' }
Pop-Location

New-Item -ItemType Directory -Path '.cache/sbom' -Force | Out-Null
$docker = @('run', '--rm', '-v', '/var/run/docker.sock:/var/run/docker.sock', '-v', 'securelink-trivy-cache:/root/.cache')
foreach ($name in 'api', 'worker', 'migrate', 'frontend', 'nginx') {
    $image = "securelink-dev-$name"
    # Findings without an available fix are listed by a scan without --ignore-unfixed.
    docker @docker $trivy image --quiet --scanners 'vuln,secret' --severity 'HIGH,CRITICAL' --ignore-unfixed --exit-code 1 $image
    if ($LASTEXITCODE -ne 0) { $failures += $image }
    docker @docker -v "${PWD}/.cache/sbom:/out" $trivy image --quiet --format cyclonedx --output "/out/$name.cdx.json" $image
    if ($LASTEXITCODE -ne 0) { $failures += "$image SBOM" }
}
if ($failures) { throw "Supply chain check failed: $($failures -join ', ')" }
Write-Output 'Supply chain check passed.'
