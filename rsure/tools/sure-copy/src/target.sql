BEGIN;
SET LOCAL search_path = pg_catalog, public;
SET LOCAL lock_timeout = '5s';
SELECT set_config('rsure.expected_target', :'expected_target', true);
SELECT set_config('rsure.copy_marker', :'copy_marker', true);
SELECT set_config('rsure.copy_lock', :'copy_lock', true);

DO $guard$
DECLARE
    database_oid oid;
    database_owner name;
    marker text;
    item record;
BEGIN
    IF current_database() <> current_setting('rsure.expected_target') THEN
        RAISE EXCEPTION 'The target connection points to a different database than --replace-target';
    END IF;
    IF NOT pg_try_advisory_xact_lock(current_setting('rsure.copy_lock')::bigint) THEN
        RAISE EXCEPTION 'The target is the source database or another copy operation is in progress';
    END IF;
    IF current_setting('server_version_num')::integer < 180000 THEN
        RAISE EXCEPTION 'RSure requires a PostgreSQL 18 or newer target';
    END IF;
    SELECT oid, pg_get_userbyid(datdba), shobj_description(oid, 'pg_database')
      INTO database_oid, database_owner, marker
      FROM pg_database WHERE datname = current_database();
    IF database_owner <> current_user THEN
        RAISE EXCEPTION 'Connect to the target as its database owner';
    END IF;
    IF EXISTS (
        SELECT FROM pg_stat_activity
         WHERE datid = database_oid AND pid <> pg_backend_pid() AND backend_type = 'client backend'
    ) THEN
        RAISE EXCEPTION 'Disconnect other clients from the target before replacing it';
    END IF;
    IF marker IS DISTINCT FROM current_setting('rsure.copy_marker') AND (
        marker IS NOT NULL
        OR EXISTS (
            SELECT FROM pg_namespace
             WHERE nspname NOT IN ('pg_catalog', 'information_schema', 'public')
               AND nspname !~ '^pg_(toast|temp)'
        )
        OR EXISTS (
            SELECT FROM pg_depend
             WHERE refclassid = 'pg_namespace'::regclass
               AND refobjid = 'public'::regnamespace
        )
        OR EXISTS (SELECT FROM pg_largeobject_metadata)
        OR EXISTS (SELECT FROM pg_extension WHERE extname <> 'plpgsql')
        OR EXISTS (SELECT FROM pg_publication)
        OR EXISTS (SELECT FROM pg_event_trigger)
        OR EXISTS (SELECT FROM pg_foreign_data_wrapper)
        OR EXISTS (SELECT FROM pg_foreign_server)
        OR EXISTS (SELECT FROM pg_subscription WHERE subdbid = database_oid)
    ) THEN
        RAISE EXCEPTION 'Refusing to replace a nonempty target that was not created by sure-copy';
    END IF;
    -- A remote replication slot can make DROP SUBSCRIPTION nontransactional.
    IF EXISTS (SELECT FROM pg_subscription WHERE subdbid = database_oid) THEN
        RAISE EXCEPTION 'A target with logical subscriptions cannot be replaced';
    END IF;
    FOR item IN SELECT evtname FROM pg_event_trigger LOOP
        EXECUTE format('DROP EVENT TRIGGER %I', item.evtname);
    END LOOP;
    FOR item IN SELECT pubname FROM pg_publication LOOP
        EXECUTE format('DROP PUBLICATION %I', item.pubname);
    END LOOP;
    FOR item IN SELECT extname FROM pg_extension WHERE extname <> 'plpgsql' LOOP
        EXECUTE format('DROP EXTENSION IF EXISTS %I CASCADE', item.extname);
    END LOOP;
    FOR item IN SELECT fdwname FROM pg_foreign_data_wrapper LOOP
        EXECUTE format('DROP FOREIGN DATA WRAPPER IF EXISTS %I CASCADE', item.fdwname);
    END LOOP;
    FOR item IN
        SELECT nspname FROM pg_namespace
         WHERE nspname NOT IN ('pg_catalog', 'information_schema', 'public')
           AND nspname !~ '^pg_(toast|temp)'
    LOOP
        EXECUTE format('DROP SCHEMA IF EXISTS %I CASCADE', item.nspname);
    END LOOP;
END;
$guard$;

SELECT lo_unlink(oid) FROM pg_largeobject_metadata;
DROP SCHEMA public CASCADE;
CREATE SCHEMA public AUTHORIZATION pg_database_owner;
GRANT USAGE ON SCHEMA public TO PUBLIC;
