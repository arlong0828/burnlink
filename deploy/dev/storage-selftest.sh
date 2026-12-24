# Piped into the storage container; expects the API identity as curl config in /tmp/api_curl.
base=http://127.0.0.1:8333
key="smoke-$$"
request() { curl -s -o /dev/null -w '%{http_code}' --max-time 10 "$@"; }
api() { request --config /tmp/api_curl --aws-sigv4 'aws:amz:us-east-1:s3' "$@"; }
expect() { [ "$2" = "$3" ] || { echo "$1: expected $2, got $3"; exit 1; }; }
expect 'api writes quarantine' 200 "$(api -X PUT --data-binary probe "$base/securelink-quarantine/$key")"
expect 'api reads quarantine' 200 "$(api "$base/securelink-quarantine/$key")"
expect 'api must not write published media' 403 "$(api -X PUT --data-binary probe "$base/securelink-private/$key")"
expect 'anonymous must not read' 403 "$(request "$base/securelink-quarantine/$key")"
expect 'anonymous must not list' 403 "$(request "$base/securelink-quarantine")"
expect 'api cleans up' 204 "$(api -X DELETE "$base/securelink-quarantine/$key")"
