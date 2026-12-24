#!/bin/sh
# Idempotent bucket creation with the administrative identity.
set -eu
for bucket in securelink-quarantine securelink-private; do
    status=$(curl -s -o /dev/null -w '%{http_code}' --max-time 20 \
        --config /run/secrets/storage_admin_curl --aws-sigv4 'aws:amz:us-east-1:s3' \
        -X PUT "http://storage:8333/$bucket")
    case "$status" in
        200 | 409) echo "$bucket ready" ;;
        *) echo "$bucket failed with status $status" >&2; exit 1 ;;
    esac
done
