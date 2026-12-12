#!/usr/bin/env bash
set -euo pipefail

: "${SURE_DATABASE_URL:?set to a disposable synthetic WS-02 PostgreSQL 18 source}"
: "${RSURE_DATABASE_URL:?set to a disposable synthetic WS-02 target}"
: "${WS02_UNRELATED_DATABASE_URL:?set to a separate disposable nonempty target}"
SURE_COPY_BIN=${SURE_COPY_BIN:-sure-copy}

# Refuse to run against databases not explicitly named for this isolated test.
for url in "$SURE_DATABASE_URL" "$RSURE_DATABASE_URL" "$WS02_UNRELATED_DATABASE_URL"; do
  database=${url##*/}
  database=${database%%\?*}
  case "$database" in
    ws02_*|*_ws02|*_unrelated) ;;
    *) printf 'Refusing database not named for the isolated WS-02 test: %s\n' "$database" >&2; exit 2 ;;
  esac
done
source_db=${SURE_DATABASE_URL##*/}; source_db=${source_db%%\?*}
target_db=${RSURE_DATABASE_URL##*/}; target_db=${target_db%%\?*}
unrelated_db=${WS02_UNRELATED_DATABASE_URL##*/}; unrelated_db=${unrelated_db%%\?*}
[[ "$source_db" != "$target_db" && "$source_db" != "$unrelated_db" && "$target_db" != "$unrelated_db" ]] || {
  echo 'source, copy target and unrelated target must be separate databases' >&2
  exit 2
}
for url in "$SURE_DATABASE_URL" "$RSURE_DATABASE_URL" "$WS02_UNRELATED_DATABASE_URL"; do
  version=$(psql "$url" --no-psqlrc --no-password -Atqc 'SHOW server_version_num')
  (( version >= 180000 )) || { echo "requires PostgreSQL 18, found $version" >&2; exit 2; }
done

# Establish a valid sure-copy marker on the isolated target for rollback testing.
"$SURE_COPY_BIN" --replace-target "$target_db"

# Same database, even under a different URL, must be refused without mutation.
before=$(psql "$RSURE_DATABASE_URL" --no-psqlrc --no-password -Atqc \
  "SELECT coalesce(shobj_description(oid, 'pg_database'), '') FROM pg_database WHERE datname=current_database()")
if [[ "$RSURE_DATABASE_URL" == *\?* ]]; then
  alias_url="${RSURE_DATABASE_URL}&application_name=ws02_alias"
else
  alias_url="${RSURE_DATABASE_URL}?application_name=ws02_alias"
fi
if output=$(SURE_DATABASE_URL="$alias_url" RSURE_DATABASE_URL="$RSURE_DATABASE_URL" \
    "$SURE_COPY_BIN" --replace-target "$target_db" 2>&1); then
  echo 'same-database alias unexpectedly succeeded' >&2
  exit 1
fi
grep -q 'The target is the source database' <<<"$output" || {
  echo "same-database alias did not reach the database identity guard: $output" >&2
  exit 1
}
after=$(psql "$RSURE_DATABASE_URL" --no-psqlrc --no-password -Atqc \
  "SELECT coalesce(shobj_description(oid, 'pg_database'), '') FROM pg_database WHERE datname=current_database()")
[[ "$before" == "$after" ]] || { echo 'same-database refusal changed target' >&2; exit 1; }

# An unrelated nonempty database must be rejected, with its sentinel preserved.
unrelated_sentinel="ws02_safety_sentinel_${RANDOM}_${RANDOM}_$$"
psql "$WS02_UNRELATED_DATABASE_URL" --no-psqlrc --no-password --set=ON_ERROR_STOP=1 \
  -c "CREATE TABLE $unrelated_sentinel (value text NOT NULL)" \
  -c "INSERT INTO $unrelated_sentinel VALUES ('preserve me')"
if output=$(RSURE_DATABASE_URL="$WS02_UNRELATED_DATABASE_URL" \
    "$SURE_COPY_BIN" --replace-target "$unrelated_db" 2>&1); then
  echo 'unrelated nonempty target unexpectedly succeeded' >&2
  exit 1
fi
grep -q 'Refusing to replace a nonempty target' <<<"$output" || {
  echo "unrelated target did not reach the nonempty-target guard: $output" >&2
  exit 1
}
sentinel=$(psql "$WS02_UNRELATED_DATABASE_URL" --no-psqlrc --no-password -Atqc \
  "SELECT string_agg(value, ',' ORDER BY value) FROM $unrelated_sentinel")
[[ "$sentinel" == 'preserve me' ]] || { echo 'unrelated target sentinel changed' >&2; exit 1; }

# Add a target-only sentinel so rollback proves restored DDL was undone.
psql "$RSURE_DATABASE_URL" --no-psqlrc --no-password --set=ON_ERROR_STOP=1 \
  -c 'CREATE TABLE IF NOT EXISTS ws02_rollback_sentinel (value text NOT NULL)' \
  -c 'TRUNCATE ws02_rollback_sentinel' \
  -c "INSERT INTO ws02_rollback_sentinel VALUES ('retain across rollback')"

# Make pg_restore emit a SQL error after valid restore SQL. The enclosing psql
# transaction must roll back, leaving the previously committed copy intact.
wrapper=$(mktemp -d)
trap 'rm -rf "$wrapper"' EXIT
real_pg_restore=$(command -v pg_restore)
cat > "$wrapper/pg_restore" <<'WRAPPER'
#!/usr/bin/env bash
if [[ "${1:-}" == --version ]]; then exec "$WS02_REAL_PG_RESTORE" "$@"; fi
"$WS02_REAL_PG_RESTORE" "$@"
status=$?
if (( status == 0 )); then
  : > "$WS02_RESTORE_WRAPPER_RAN"
  printf '\nSELECT 1 / 0;\n'
fi
exit "$status"
WRAPPER
chmod +x "$wrapper/pg_restore"
before=$(psql "$RSURE_DATABASE_URL" --no-psqlrc --no-password -Atqc \
  "SELECT coalesce(shobj_description(oid, 'pg_database'), '') || ':' || (SELECT count(*) FROM public.schema_migrations) FROM pg_database WHERE datname=current_database()")
if failure=$(PATH="$wrapper:$PATH" WS02_REAL_PG_RESTORE="$real_pg_restore" \
    WS02_RESTORE_WRAPPER_RAN="$wrapper/ran" \
    "$SURE_COPY_BIN" --replace-target "$target_db" 2>&1); then
  echo 'injected restore failure unexpectedly succeeded' >&2
  exit 1
fi
[[ -f "$wrapper/ran" ]] || { echo 'restore failure injection was not reached' >&2; exit 1; }
grep -q 'target restore failed' <<<"$failure" || {
  echo "restore did not reach the injected SQL failure: $failure" >&2
  exit 1
}
after=$(psql "$RSURE_DATABASE_URL" --no-psqlrc --no-password -Atqc \
  "SELECT coalesce(shobj_description(oid, 'pg_database'), '') || ':' || (SELECT count(*) FROM public.schema_migrations) FROM pg_database WHERE datname=current_database()")
[[ "$before" == "$after" ]] || { echo 'failed restore did not roll back' >&2; exit 1; }
rollback_sentinel=$(psql "$RSURE_DATABASE_URL" --no-psqlrc --no-password -Atqc \
  'SELECT value FROM ws02_rollback_sentinel')
[[ "$rollback_sentinel" == 'retain across rollback' ]] || {
  echo 'failed restore removed target-only sentinel' >&2
  exit 1
}
echo 'WS-02 restore safety regression checks passed.'
