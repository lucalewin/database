SELECT pg_catalog.json_build_object(
            -- Verify that the exact named relation still has the locked OID.
    'matches_relation', EXISTS (
        SELECT 1 FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE c.oid::bigint = $1 AND n.nspname::text = $2
          AND c.relname::text = $3 AND c.relkind IN ('r', 'p', 'f')
    ),
    'relation_kind', (SELECT c.relkind::text FROM pg_catalog.pg_class c WHERE c.oid::bigint = $1),
            -- One ordered column description serves both display and editing.
            'columns', COALESCE((
        SELECT pg_catalog.json_agg(pg_catalog.json_build_object(
            'name', a.attname::text, 'type_schema', n.nspname::text, 'type_name', t.typname::text,
            'writable', a.attgenerated = '' AND a.attidentity = '',
            'has_default', a.atthasdef OR t.typdefaultbin IS NOT NULL,
            'nullable', NOT a.attnotnull,
            'enum_values', CASE WHEN t.typtype = 'e' THEN COALESCE(
                (SELECT pg_catalog.json_agg(e.enumlabel::text ORDER BY e.enumsortorder) FROM pg_catalog.pg_enum e WHERE e.enumtypid = t.oid), '[]'::json
            ) ELSE NULL END,
            'primary_key', EXISTS (SELECT 1 FROM pg_catalog.pg_index pk
                    WHERE pk.indrelid = a.attrelid AND pk.indisprimary
                      AND pk.indisvalid AND a.attnum = ANY(pk.indkey))
        ) ORDER BY a.attnum)
        FROM pg_catalog.pg_attribute a
        JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
        JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
        WHERE a.attrelid::bigint = $1 AND a.attnum > 0 AND NOT a.attisdropped
    ), '[]'::json),
            -- Only a complete, non-null, default-order unique B-tree can be
            -- used as a safe keyset cursor with ordinary row comparisons.
            'cursor_columns', COALESCE((
        SELECT pg_catalog.json_agg(pg_catalog.json_build_object(
            'name', a.attname::text, 'type_schema', n.nspname::text, 'type_name', t.typname::text
        ) ORDER BY k.ordinality)
        FROM pg_catalog.pg_index i
        JOIN pg_catalog.pg_class ix ON ix.oid = i.indexrelid
        JOIN pg_catalog.pg_am am ON am.oid = ix.relam
        CROSS JOIN LATERAL unnest(i.indkey::smallint[]) WITH ORDINALITY AS k(attnum, ordinality)
        JOIN pg_catalog.pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
        JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
        JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
        JOIN pg_catalog.pg_opclass opc ON opc.oid = i.indclass[(k.ordinality - 1)::int]
        WHERE i.indrelid::bigint = $1 AND i.indisunique AND i.indisvalid AND i.indisready
          AND i.indpred IS NULL AND i.indexprs IS NULL AND i.indnkeyatts = i.indnatts AND am.amname = 'btree'
        GROUP BY i.indexrelid, i.indisprimary, i.indnatts
        HAVING count(*) = i.indnatts AND bool_and(a.attnotnull) AND bool_and(opc.opcdefault)
          AND bool_and(i.indcollation[(k.ordinality - 1)::int] = a.attcollation)
          AND bool_and((i.indoption[(k.ordinality - 1)::int] & 1) = (i.indoption[0] & 1))
        ORDER BY i.indisprimary DESC, i.indnatts ASC, i.indexrelid LIMIT 1
    ), '[]'::json),
            -- PostGIS may be installed outside the public schema.
            'postgis_schema', (
        SELECT n.nspname::text FROM pg_catalog.pg_extension e
        JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace
        WHERE e.extname = 'postgis'
    )
)::text
