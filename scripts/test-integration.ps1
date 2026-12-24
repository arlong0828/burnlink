# Runs all tests that need MySQL, Redis and storage against disposable containers on random loopback ports.
# Needs internet access: Cloudflare verifies the Turnstile testing keys.
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$suffix = [guid]::NewGuid().ToString('N').Substring(0, 8)
$mysqlName = "securelink-test-mysql-$suffix"
$redisName = "securelink-test-redis-$suffix"
$storageName = "securelink-test-storage-$suffix"
$scannerName = "securelink-test-clamav-$suffix"
$workerName = "securelink-test-worker-$suffix"
$network = "securelink-test-$suffix"
$password = [guid]::NewGuid().ToString('N')
$storageConfig = Join-Path ([System.IO.Path]::GetTempPath()) "securelink-test-storage-$suffix.json"

function Get-HostPort([string]$Container, [string]$Port) {
    $binding = docker port $Container $Port
    if ($LASTEXITCODE -ne 0) { throw "No port for $Container." }
    return ($binding | Select-Object -First 1).Split(':')[-1]
}

try {
    docker network create $network | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Test network was not created.' }
    docker run -d --rm --network $network --name $mysqlName -p 127.0.0.1::3306 --tmpfs /var/lib/mysql:rw,size=1g -e "MYSQL_ROOT_PASSWORD=$password" mysql:8.4 --skip-log-bin --innodb-flush-log-at-trx-commit=0 --max-connections=300 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'MySQL container failed to start.' }
    docker run -d --rm --network $network --name $redisName -p 127.0.0.1::6379 redis:8-alpine | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Redis container failed to start.' }
    @{ identities = @(@{ name = 'test'; credentials = @(@{ accessKey = 'test'; secretKey = $password }); actions = @('Admin') }) } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $storageConfig -Encoding ascii
    $image = (Select-String -LiteralPath 'compose.dev.yaml' -Pattern 'image: &storage-image (\S+)').Matches[0].Groups[1].Value
    docker run -d --rm --network $network --name $storageName -p 127.0.0.1::8333 --tmpfs /data:rw,size=1g,mode=1777 -v "${storageConfig}:/s3.json:ro" $image server '-dir=/data' '-ip=127.0.0.1' '-ip.bind=127.0.0.1' '-volume.max=20' '-master.volumeSizeLimitMB=64' -filer -s3 '-s3.ip.bind=0.0.0.0' '-s3.port.iceberg=0' '-s3.port.lance=0' '-s3.config=/s3.json' | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Storage container failed to start.' }
    # Without freshclam: the signatures of the image suffice to detect the test file.
    docker run -d --rm --network $network --name $scannerName -e CLAMAV_NO_FRESHCLAMD=true -v "${PWD}/deploy/clamav/clamd.conf:/etc/clamav/clamd.conf:ro" clamav/clamav:stable | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Scanner container failed to start.' }
    docker build --quiet --file deploy/rust.Dockerfile --target worker-tools --tag securelink-worker-tools . | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Worker tool image failed to build.' }

    # The image first runs a socket-only bootstrap server; probing over TCP waits for the real one.
    $ready = $false
    foreach ($attempt in 1..60) {
        docker exec -e "MYSQL_PWD=$password" $mysqlName mysql '--host=127.0.0.1' -uroot -e 'SELECT 1' 2>&1 | Out-Null
        if ($LASTEXITCODE -eq 0) { $ready = $true; break }
        Start-Sleep -Seconds 1
    }
    if (-not $ready) { throw 'MySQL did not become ready.' }

    foreach ($bucket in 'securelink-quarantine', 'securelink-private') {
        $created = $false
        foreach ($attempt in 1..40) {
            docker exec $storageName curl -fsS -o /dev/null --max-time 10 --user "test:$password" --aws-sigv4 'aws:amz:us-east-1:s3' -X PUT "http://127.0.0.1:8333/$bucket" 2>&1 | Out-Null
            if ($LASTEXITCODE -eq 0) { $created = $true; break }
            Start-Sleep -Seconds 1
        }
        if (-not $created) { throw "Bucket $bucket was not created." }
    }

    $env:TEST_MYSQL_SERVER_URL = "mysql://root:$password@127.0.0.1:$(Get-HostPort $mysqlName '3306/tcp')"
    $env:TEST_REDIS_URL = "redis://127.0.0.1:$(Get-HostPort $redisName '6379/tcp')/"
    $env:TEST_S3_ENDPOINT = "http://127.0.0.1:$(Get-HostPort $storageName '8333/tcp')"
    $env:TEST_S3_ACCESS_KEY = 'test'
    $env:TEST_S3_SECRET_KEY = $password
    # The worker's tests follow below, inside its tool image.
    cargo test --workspace --exclude securelink-worker --locked -- --ignored
    if ($LASTEXITCODE -ne 0) { throw 'Integration tests failed.' }
    $ready = $false
    foreach ($attempt in 1..90) {
        docker exec $scannerName clamdcheck.sh 2>&1 | Out-Null
        if ($LASTEXITCODE -eq 0) { $ready = $true; break }
        Start-Sleep -Seconds 1
    }
    if (-not $ready) { throw 'Scanner did not become ready.' }
    # The decoder sandbox needs Linux, so these tests run in the worker's tool image with the
    # same restrictions as the deployed worker, apart from the build directories.
    docker run --rm --name $workerName --network $network --cap-drop ALL --security-opt no-new-privileges:true --memory 6g --cpus 6 `
        -v "${PWD}:/src:ro" -v securelink-test-target:/target -v securelink-test-cargo:/usr/local/cargo/registry --tmpfs /tmp:size=1g,mode=1777 `
        -e CARGO_TARGET_DIR=/target `
        -e "TEST_MYSQL_SERVER_URL=mysql://root:${password}@${mysqlName}:3306" -e "TEST_S3_ENDPOINT=http://${storageName}:8333" `
        -e TEST_S3_ACCESS_KEY -e TEST_S3_SECRET_KEY -e "TEST_CLAMAV_ADDRESS=${scannerName}:3310" `
        securelink-worker-tools cargo test --locked -p securelink-worker --test process -- --ignored --test-threads=4
    if ($LASTEXITCODE -ne 0) { throw 'Media processing tests failed.' }
    Write-Output 'Integration tests passed.'
} finally {
    Remove-Item Env:TEST_MYSQL_SERVER_URL, Env:TEST_REDIS_URL, Env:TEST_S3_ENDPOINT, Env:TEST_S3_ACCESS_KEY, Env:TEST_S3_SECRET_KEY -ErrorAction SilentlyContinue
    docker rm -f $workerName $mysqlName $redisName $storageName $scannerName 2>&1 | Out-Null
    docker network rm $network 2>&1 | Out-Null
    Remove-Item -LiteralPath $storageConfig -ErrorAction SilentlyContinue
}
