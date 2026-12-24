#!/bin/bash
# Restores into an EMPTY database that no service can reach yet, then removes every
# authorization the backup cannot vouch for. Usage: restore.sh <metadata file> <ledger file>
. "$(dirname "$0")/common.sh"
metadata=${1:?metadata file} ledger=${2:?ledger file}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
sql() { mysql "${connection[@]}" --default-character-set=utf8mb4 --batch --skip-column-names "$@"; }

# File names carry UTC timestamps. An older ledger would miss deletions made after it.
time_of() { basename "$1" | sed -E 's/^[a-z]+-([0-9TZ]+)\..*/\1/'; }
[[ "$(time_of "$ledger")" > "$(time_of "$metadata")" ]] || { echo "The ledger must be newer than the backup" >&2; exit 1; }
tables=$(sql -e "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = '$DATABASE'")
[ "$tables" = 0 ] || { echo "The target database is not empty" >&2; exit 1; }

decrypt "$metadata" "$work/metadata.sql"
decrypt "$ledger" "$work/ledger.sql"
sql "$DATABASE" < "$work/metadata.sql"

# Loaded next to the restored tables first: holds may reference media the backup does not have.
sql "$DATABASE" -e "CREATE TABLE restore_tombstones LIKE deletion_tombstones; CREATE TABLE restore_holds LIKE legal_holds;"
sed -E 's/^INSERT INTO `deletion_tombstones`/INSERT INTO `restore_tombstones`/; s/^INSERT INTO `legal_holds`/INSERT INTO `restore_holds`/' \
    "$work/ledger.sql" | grep '^INSERT INTO `restore_' > "$work/rows.sql" || true
sql "$DATABASE" < "$work/rows.sql"
sql "$DATABASE" < "$(dirname "$0")/after-restore.sql"

unresolved=$(sql "$DATABASE" -e "SELECT COUNT(*) FROM restore_holds h LEFT JOIN legal_holds l ON l.resource_id = h.resource_id AND l.version = h.version AND l.status = h.status WHERE l.id IS NULL")
if [ "$unresolved" != 0 ]; then
    echo "$unresolved legal holds have no matching restored record. Keep the service stopped and" >&2
    echo "resolve the rows in restore_holds before any cleanup runs." >&2
    exit 2
fi
sql "$DATABASE" -e "DROP TABLE restore_tombstones, restore_holds"
echo "Restore complete. All share links and sessions are revoked."
