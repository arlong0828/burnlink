#!/bin/bash
# Runs once, when the data volume is empty. Table privileges follow after migration (grants.sql).
# Self-contained, because the image executes or sources it depending on the file mode.
# The subshell keeps these options away from the entrypoint when the file is sourced.
(
set -euo pipefail

secret() { cat "/run/secrets/$1"; }

MYSQL_PWD="$(secret mysql_root_password)" mysql --user=root <<SQL
CREATE USER 'securelink_migrate'@'%' IDENTIFIED BY '$(secret mysql_migrate_password)' REQUIRE SSL;
CREATE USER 'securelink_api'@'%' IDENTIFIED BY '$(secret mysql_api_password)' REQUIRE SSL;
CREATE USER 'securelink_worker'@'%' IDENTIFIED BY '$(secret mysql_worker_password)' REQUIRE SSL;
GRANT ALL PRIVILEGES ON securelink.* TO 'securelink_migrate'@'%' WITH GRANT OPTION;
SQL
)
