# Sourced by the other scripts, which run in the MySQL image.
set -euo pipefail
umask 077

: "${MYSQL_HOST:?}" "${MYSQL_USER:?}" "${MYSQL_PASSWORD_FILE:?}" "${BACKUP_DIR:?}"
DATABASE=${MYSQL_DATABASE:-securelink}
MYSQL_PWD=$(cat "$MYSQL_PASSWORD_FILE")
export MYSQL_PWD
connection=(--host="$MYSQL_HOST" --user="$MYSQL_USER" --ssl-mode=REQUIRED)

# Authenticated encryption to a certificate: the backup host cannot read its own backups.
# A file gets its final name only when it is complete.
encrypt() {
    gzip | openssl cms -encrypt -binary -stream -aes-256-gcm -outform DER \
        -recip "${BACKUP_CERTIFICATE_FILE:?}" -out "$1.partial"
    mv "$1.partial" "$1"
}

# Writes to a file, because data must not be used before its authentication was checked.
decrypt() {
    openssl cms -decrypt -binary -inform DER -in "$1" -inkey "${BACKUP_PRIVATE_KEY_FILE:?}" -out "$2.gz"
    gunzip -c "$2.gz" > "$2"
    rm "$2.gz"
}
