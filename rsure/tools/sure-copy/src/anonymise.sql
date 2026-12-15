
-- Map matching transaction descriptions to the same label, including the names
-- copied into recurring series. IDs and amounts are left intact.
CREATE TEMP TABLE sample_labels (
    name text PRIMARY KEY,
    label text,
    temporary_label text DEFAULT gen_random_uuid()::text
) ON COMMIT DROP;
DO $sample$
DECLARE
    field record;
BEGIN
    INSERT INTO sample_labels(name)
    SELECT DISTINCT name FROM public.entries;
    IF to_regclass('public.recurring_transactions') IS NOT NULL THEN
        INSERT INTO sample_labels(name)
        SELECT DISTINCT name FROM public.recurring_transactions WHERE name IS NOT NULL
        ON CONFLICT DO NOTHING;
    END IF;
    UPDATE sample_labels target SET label = 'Sample transaction ' || source.number
    FROM (SELECT name, row_number() OVER (ORDER BY name COLLATE "C") AS number
            FROM sample_labels) source
    WHERE target.name = source.name;

    UPDATE public.entries AS entry
       SET name = sample.label
      FROM sample_labels AS sample WHERE entry.name = sample.name;
    IF to_regclass('public.recurring_transactions') IS NOT NULL THEN
        UPDATE public.recurring_transactions AS series
           SET name = sample.temporary_label
          FROM sample_labels AS sample WHERE series.name = sample.name;
        UPDATE public.recurring_transactions AS series
           SET name = sample.label
          FROM sample_labels AS sample WHERE series.name = sample.temporary_label;
    END IF;

    -- Some of these fields may be absent on a Sure database older than the baseline.
    FOR field IN
        SELECT columns.table_name, columns.column_name, replacements.label
        FROM (VALUES
            ('accounts', 'institution_name', 'Sample institution'),
            ('accounts', 'institution_domain', 'sample.invalid'),
            ('families', 'name', 'Sample household'),
            ('families', 'moniker', 'Sample household'),
            ('users', 'first_name', 'Sample'),
            ('users', 'last_name', 'User'),
            ('entries', 'notes', 'Sample note'),
            ('accounts', 'notes', 'Sample note'),
            ('transfers', 'notes', 'Sample note'),
            ('recurring_transactions', 'notes', 'Sample note'),
            ('recurring_occurrences', 'notes', 'Sample note'),
            ('recurring_transactions', 'payment_url', 'https://sample.invalid/'),
            ('import_rows', 'notes', 'Sample note'),
            ('import_rows', 'name', 'Sample import row'),
            ('import_rows', 'account', 'Sample account'),
            ('import_rows', 'category', 'Sample category'),
            ('import_rows', 'category_parent', 'Sample category'),
            ('import_rows', 'merchant', 'Sample merchant'),
            ('import_rows', 'merchant_name', 'Sample merchant'),
            ('import_rows', 'merchant_website', 'https://sample.invalid/'),
            ('import_rows', 'tags', 'Sample tag'),
            ('merchants', 'logo_url', 'https://sample.invalid/logo'),
            ('merchants', 'website_url', 'https://sample.invalid/')
        ) replacements(table_name, column_name, label)
        JOIN information_schema.columns AS columns USING (table_name, column_name)
        WHERE columns.table_schema = 'public'
    LOOP
        EXECUTE format('UPDATE public.%I SET %I = $1 WHERE %I IS NOT NULL',
                       field.table_name, field.column_name, field.column_name)
        USING field.label;
    END LOOP;

    -- The temporary random labels avoid collisions with existing sample names.
    FOR field IN SELECT * FROM (VALUES
        ('accounts', 'Sample account '),
        ('categories', 'Sample category '),
        ('tags', 'Sample tag '),
        ('merchants', 'Sample merchant ')
    ) labels(table_name, prefix)
    WHERE to_regclass(format('public.%I', labels.table_name)) IS NOT NULL
    LOOP
        EXECUTE format('UPDATE public.%I SET name = $1 || gen_random_uuid()::text WHERE name IS NOT NULL',
                       field.table_name) USING field.prefix;
        EXECUTE format(
            'WITH labels AS (SELECT id, row_number() OVER (ORDER BY id) AS number
                               FROM public.%I WHERE name IS NOT NULL)
             UPDATE public.%I AS record SET name = $1 || labels.number
              FROM labels WHERE record.id = labels.id',
            field.table_name, field.table_name)
        USING field.prefix;
    END LOOP;
END;
$sample$;
