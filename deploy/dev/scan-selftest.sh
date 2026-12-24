# Piped into the scanner container. The harmless EICAR test string is assembled at
# runtime so host antivirus software does not quarantine this file.
printf 'clean text' | clamdscan --stream --no-summary - >/dev/null || { echo 'clean input was rejected'; exit 1; }
result=$(printf '%s%s' 'X5O!P%@AP[4\PZX54(P^)7CC)7}$' 'EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*' | clamdscan --stream --no-summary -)
case "$result" in
    *FOUND*) exit 0 ;;
    *) echo 'test signature was not detected'; exit 1 ;;
esac
