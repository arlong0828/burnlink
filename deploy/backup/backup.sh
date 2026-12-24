#!/bin/bash
# Writes an encrypted metadata backup, or with "ledger" only the deletion and legal hold ledger.
# Run "ledger" often: a restore needs one that is newer than every deletion it must respect.
# The account needs SELECT on the database only.
. "$(dirname "$0")/common.sh"
dump=(mysqldump "${connection[@]}" --single-transaction --no-tablespaces --set-gtid-purged=OFF
    --default-character-set=utf8mb4 --hex-blob --skip-triggers --tz-utc)
stamp=$(date -u +%Y%m%dT%H%M%SZ)
case "${1:?backup or ledger}" in
    backup) "${dump[@]}" "$DATABASE" | encrypt "$BACKUP_DIR/metadata-$stamp.sql.gz.cms" ;;
    ledger) "${dump[@]}" --no-create-info --complete-insert "$DATABASE" deletion_tombstones legal_holds \
        | encrypt "$BACKUP_DIR/ledger-$stamp.sql.gz.cms" ;;
    *) echo "Unknown mode" >&2; exit 1 ;;
esac
echo "$1 $stamp complete"
