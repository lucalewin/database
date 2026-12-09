use sqlx::{AssertSqlSafe, PgPool, Row};

use crate::database::table::{
    PREVIEW_PAGE_SIZE, PreviewCursor, PreviewPage, PreviewRequest, PreviewSort, PreviewTimeFilter,
    RecentPeriod, TablePreview,
};

use super::table_edits::{EditRow, EditSnapshot};

pub(crate) mod metadata;
mod pagination;
use crate::database::postgres::table_preview::metadata::load_preview_metadata;
use crate::database::postgres::table_preview::pagination::{
    cursor_predicate, last_page_offset, preview_order, supports_keyset,
};

const MAX_PREVIEW_ROWS: i64 = PREVIEW_PAGE_SIZE as i64;

struct PostgresCursor {
    relation: i64,
    columns: Vec<String>,
    values: Vec<String>,
    sort: Option<PreviewSort>,
    time_filter: Option<PreviewTimeFilter>,
    time_filter_kind: Option<TimeFilterKind>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TimeFilterKind {
    WithTimeZone,
    WithoutTimeZone,
}

// Non-null values use PostgreSQL's JSON conversion, which may not preserve
// the original textual form. JSON null remains distinct from SQL NULL.
pub(crate) async fn load_preview(
    pool: &PgPool,
    schema: &str,
    table: &str,
    allow_editing: bool,
    request: PreviewRequest,
) -> Result<PreviewPage, String> {
    let qualified = format!("{}.{}", quote_identifier(schema)?, quote_identifier(table)?);
    let context = format!("{schema:?}.{table:?}");
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| format!("Failed to start preview for {context}: {error}"))?;

    sqlx::raw_sql("SET TRANSACTION READ ONLY; SET LOCAL statement_timeout = '15s'")
        .execute(&mut *transaction)
        .await
        .map_err(|error| format!("Failed to start readonly preview for {context}: {error}"))?;

    // Look up the exact names before interpolating them: PostgreSQL truncates
    // overlong SQL identifiers, which must not select a similarly named table.
    let relation: Option<(i64, String)> = sqlx::query_as(
        "SELECT c.oid::bigint, c.relkind::text FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname::text = $1 AND c.relname::text = $2 \
         AND c.relkind IN ('r', 'p', 'f')",
    )
    .bind(schema)
    .bind(table)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| format!("Failed to find table {context}: {error}"))?;
    let (relation, relation_kind) =
        relation.ok_or_else(|| format!("Table {context} no longer exists"))?;

    // A SELECT takes the same access-share lock without requiring table-level
    // privileges or rejecting foreign tables, unlike an explicit LOCK TABLE.
    let lock_sql = format!("SELECT 1 FROM {qualified} LIMIT 0");
    sqlx::query(AssertSqlSafe(lock_sql))
        .execute(&mut *transaction)
        .await
        .map_err(|error| format!("Failed to access table {context} for preview: {error}"))?;

    let metadata = load_preview_metadata(&mut transaction, relation, schema, table).await?;
    if !metadata.matches_relation {
        return Err(format!("Table {context} changed while loading its preview"));
    }
    let spatial_columns: Vec<bool> = metadata
        .columns
        .iter()
        .map(|column| matches!(column.type_name.as_str(), "geometry" | "geography"))
        .collect();
    let columns: Vec<String> = metadata
        .columns
        .iter()
        .map(|column| column.name.clone())
        .collect();
    let cursor_columns = metadata.cursor_columns.clone();
    let postgis_function = if spatial_columns.contains(&true) {
        let schema = metadata.postgis_schema.as_ref().ok_or_else(|| {
            format!("PostGIS columns exist for {context}, but the extension is unavailable")
        })?;
        Some(format!(
            "{}.{}",
            quote_identifier(schema)?,
            quote_identifier("st_asewkt")?
        ))
    } else {
        None
    };

    let edit_metadata = if allow_editing {
        metadata.edit_metadata()?
    } else {
        None
    };
    let read_only_reason = if allow_editing {
        metadata.read_only_reason().map(str::to_owned)
    } else {
        None
    };
    let expressions = columns
        .iter()
        .zip(&spatial_columns)
        .map(|(column, spatial)| {
            let column = quote_identifier(column)?;
            // IS NULL on a composite also matches a non-null row of all NULLs.
            // IS NOT DISTINCT FROM NULL tests the datum itself instead.
            let value = if *spatial {
                format!(
                    "{}(t.{column})::text",
                    postgis_function
                        .as_deref()
                        .expect("spatial columns have a PostGIS text function")
                )
            } else {
                format!("pg_catalog.to_json(t.{column})::text")
            };
            Ok(format!(
                "CASE WHEN t.{column} IS NOT DISTINCT FROM NULL THEN NULL::text \
                 ELSE {value} END"
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let selection = if expressions.is_empty() {
        // PostgreSQL permits tables with no columns, including nonempty ones.
        "1::integer".to_owned()
    } else {
        expressions.join(", ")
    };
    let edit_selection = if let Some((edit_columns, keys)) = &edit_metadata {
        let raw_columns = edit_columns
            .iter()
            .zip(&spatial_columns)
            .map(|(column, spatial)| {
                if column.editable_type.is_none() {
                    Ok("NULL::text".to_owned())
                } else if *spatial {
                    Ok(format!(
                        "{}(t.{})::text",
                        postgis_function
                            .as_deref()
                            .expect("spatial columns have a PostGIS text function"),
                        quote_identifier(&column.name)?
                    ))
                } else {
                    Ok(format!("t.{}::text", quote_identifier(&column.name)?))
                }
            })
            .collect::<Result<Vec<_>, String>>()?;
        let key_columns = keys
            .iter()
            .map(|key| Ok(format!("t.{}::text", quote_identifier(key)?)))
            .collect::<Result<Vec<_>, String>>()?;
        format!(
            ", t.tableoid::bigint, t.ctid::text, t.xmin::text, {}, {}",
            raw_columns.join(", "),
            key_columns.join(", ")
        )
    } else {
        String::new()
    };
    let keyset = supports_keyset(&cursor_columns, &request);
    let mut time_filter = request.time_filter.clone();
    let mut time_filter_kind = None;
    if let Some(filter) = &mut time_filter {
        time_filter_kind = metadata.columns.iter().find_map(|column| {
            if column.name != filter.column || column.type_schema != "pg_catalog" {
                return None;
            }
            match column.type_name.as_str() {
                "timestamptz" => Some(TimeFilterKind::WithTimeZone),
                "timestamp" => Some(TimeFilterKind::WithoutTimeZone),
                _ => None,
            }
        });
        if time_filter_kind.is_none() {
            return Err("The time filter column is missing or is not a timestamp.".into());
        }
        if filter.end_millis.is_none() {
            filter.end_millis = Some(
                sqlx::query_scalar::<_, i64>(
                    "SELECT (extract(epoch from statement_timestamp()) * 1000)::bigint",
                )
                .fetch_one(&mut *transaction)
                .await
                .map_err(|error| format!("Failed to establish time range: {error}"))?,
            );
        }
    }
    let (offset, last_page_rows) = if request.last_page {
        let filter_sql = time_filter
            .as_ref()
            .map(|filter| {
                time_filter_predicate(filter, time_filter_kind.expect("validated time filter"), 3)
            })
            .transpose()?
            .unwrap_or_default();
        let count_sql = format!(
            "SELECT count(*) FROM {qualified} AS t WHERE pg_catalog.to_regclass($1)::oid::bigint = $2{filter_sql}"
        );
        let mut count_query = sqlx::query_scalar(AssertSqlSafe(count_sql))
            .bind(&qualified)
            .bind(relation);
        if let Some(filter) = &time_filter {
            count_query = count_query
                .bind(filter.end_millis.expect("time range end is resolved") as f64 / 1000.);
        }
        let count: i64 = count_query
            .fetch_one(&mut *transaction)
            .await
            .map_err(|error| format!("Failed to count rows for {context}: {error}"))?;
        let offset = last_page_offset(count);
        (offset, Some(count - offset))
    } else {
        (
            i64::try_from(request.offset).map_err(|_| "Preview offset is too large")?,
            None,
        )
    };
    let reverse_last = keyset && last_page_rows.is_some();
    let mut order_request = request.clone();
    if reverse_last {
        order_request.sort = Some(PreviewSort {
            column: cursor_columns[0].name.clone(),
            descending: !request.sort.as_ref().is_some_and(|sort| sort.descending),
        });
    }
    let order = preview_order(&columns, &relation_kind, &cursor_columns, &order_request)?;
    let cursor = request
        .cursor
        .as_ref()
        .and_then(PreviewCursor::token::<PostgresCursor>)
        .filter(|cursor| {
            keyset
                && !request.last_page
                && cursor.relation == relation
                && cursor.sort == request.sort
                && cursor.time_filter == time_filter
                && cursor.time_filter_kind == time_filter_kind
                && cursor.columns
                    == cursor_columns
                        .iter()
                        .map(|column| column.name.clone())
                        .collect::<Vec<_>>()
                && cursor.values.len() == cursor_columns.len()
        });
    let cursor_selection = if keyset {
        cursor_columns
            .iter()
            .map(|column| quote_identifier(&column.name).map(|name| format!(", t.{name}::text")))
            .collect::<Result<String, _>>()?
    } else {
        String::new()
    };
    let predicate = if cursor.is_some() {
        cursor_predicate(
            &cursor_columns,
            request.sort.as_ref().is_some_and(|sort| sort.descending),
            if time_filter.is_some() { 6 } else { 5 },
        )?
    } else {
        String::new()
    };
    let filter_sql = time_filter
        .as_ref()
        .map(|filter| {
            time_filter_predicate(filter, time_filter_kind.expect("validated time filter"), 5)
        })
        .transpose()?
        .unwrap_or_default();
    let sql = format!(
        "SELECT {selection}{edit_selection}{cursor_selection} FROM {qualified} AS t \
         WHERE pg_catalog.to_regclass($1)::oid::bigint = $2{filter_sql}{predicate}{order} LIMIT $3 OFFSET $4"
    );
    let mut query = sqlx::query(AssertSqlSafe(sql))
        .bind(&qualified)
        .bind(relation)
        .bind(if reverse_last {
            last_page_rows.unwrap_or(0)
        } else {
            MAX_PREVIEW_ROWS + 1
        })
        .bind(if cursor.is_some() || reverse_last {
            0
        } else {
            offset
        });
    if let Some(filter) = &time_filter {
        query = query.bind(filter.end_millis.expect("time range end is resolved") as f64 / 1000.);
    }
    if let Some(cursor) = cursor {
        for value in &cursor.values {
            query = query.bind(value);
        }
    }
    let mut result = query
        .fetch_all(&mut *transaction)
        .await
        .map_err(|error| format!("Failed to load rows for {context}: {error}"))?;
    if reverse_last {
        result.reverse();
    }

    // A schema rename can change name resolution without taking the table lock.
    // Do not return an empty preview as though it belonged to the old table.
    let current_relation: Option<i64> =
        sqlx::query_scalar("SELECT pg_catalog.to_regclass($1)::oid::bigint")
            .bind(&qualified)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|error| format!("Failed to verify table {context}: {error}"))?;
    if current_relation != Some(relation) {
        return Err(format!("Table {context} changed while loading its preview"));
    }

    let edit_field_count = edit_metadata
        .as_ref()
        .map_or(0, |(cols, keys)| 3 + cols.len() + keys.len());
    let cursor_start = columns.len().max(1) + edit_field_count;
    let next_cursor = if keyset && !result.is_empty() {
        let last_displayed = (result.len().min(MAX_PREVIEW_ROWS as usize)) - 1;
        let values = (0..cursor_columns.len())
            .map(|ix| result[last_displayed].try_get::<String, _>(cursor_start + ix))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("Failed to read pagination key for {context}: {error}"))?;
        Some(PreviewCursor::new(PostgresCursor {
            relation,
            columns: cursor_columns
                .iter()
                .map(|column| column.name.clone())
                .collect(),
            values,
            sort: request.sort.clone(),
            time_filter: time_filter.clone(),
            time_filter_kind,
        }))
    } else {
        None
    };
    let mut rows = Vec::with_capacity(result.len());
    let mut edit_rows = Vec::with_capacity(result.len());
    for (row_index, row) in result.into_iter().enumerate() {
        let expected = cursor_start + if keyset { cursor_columns.len() } else { 0 };
        if row.len() != expected {
            return Err(format!(
                "Preview row {} for {context} has {} fields; expected {expected}",
                row_index + 1,
                row.len()
            ));
        }
        let mut values = Vec::with_capacity(columns.len());
        for (index, column) in columns.iter().enumerate() {
            let value: Option<String> = row.try_get(index).map_err(|error| {
                format!(
                    "Failed to decode preview column {column:?} in row {} for {context}: {error}",
                    row_index + 1
                )
            })?;
            let value = if spatial_columns[index] {
                value
            } else {
                format_json_value(value).map_err(|error| {
                    format!(
                        "Failed to convert preview column {column:?} in row {} for {context}: {error}",
                        row_index + 1
                    )
                })?
            };
            values.push(value);
        }
        rows.push(values);
        if let Some((edit_columns, keys)) = &edit_metadata {
            let start = columns.len().max(1);
            let decode_error = |error| {
                format!(
                    "Failed to decode editable row {} for {context}: {error}",
                    row_index + 1
                )
            };
            let table_oid = row.try_get(start).map_err(decode_error)?;
            let ctid = row.try_get(start + 1).map_err(decode_error)?;
            let xmin = row.try_get(start + 2).map_err(decode_error)?;
            let originals = (0..edit_columns.len())
                .map(|ix| row.try_get(start + 3 + ix))
                .collect::<Result<Vec<Option<String>>, _>>()
                .map_err(decode_error)?;
            let key_values = (0..keys.len())
                .map(|ix| row.try_get(start + 3 + edit_columns.len() + ix))
                .collect::<Result<Vec<String>, _>>()
                .map_err(decode_error)?;
            edit_rows.push(EditRow {
                table_oid,
                ctid,
                xmin,
                originals,
                key_values,
            });
        }
    }
    transaction
        .commit()
        .await
        .map_err(|error| format!("Failed to finish preview for {context}: {error}"))?;
    let edit = edit_metadata.map(|(columns, keys)| EditSnapshot {
        relation,
        columns,
        keys,
        rows: edit_rows,
    });
    Ok(PreviewPage {
        preview: TablePreview { columns, rows },
        snapshot: edit.map(EditSnapshot::into_shared),
        read_only_reason,
        offset: offset as u64,
        next_cursor,
        stable_order: !cursor_columns.is_empty()
            || request.sort.is_some() && matches!(relation_kind.as_str(), "r" | "p"),
        time_filter_end: time_filter.and_then(|filter| filter.end_millis),
    })
}

fn time_filter_predicate(
    filter: &PreviewTimeFilter,
    kind: TimeFilterKind,
    parameter: usize,
) -> Result<String, String> {
    let column = quote_identifier(&filter.column)?;
    let interval = match filter.period {
        RecentPeriod::Hour => "1 hour",
        RecentPeriod::Day => "24 hours",
    };
    let end = format!("pg_catalog.to_timestamp(${parameter}::double precision)");
    let end = match kind {
        TimeFilterKind::WithTimeZone => end,
        TimeFilterKind::WithoutTimeZone => format!("({end} AT TIME ZONE 'UTC')"),
    };
    Ok(format!(
        " AND t.{column} >= {end} - INTERVAL '{interval}' AND t.{column} < {end}"
    ))
}

pub(super) fn quote_identifier(identifier: &str) -> Result<String, String> {
    if identifier.is_empty() || identifier.contains('\0') {
        return Err("Identifier must not be empty or contain NUL".into());
    }
    Ok(format!("\"{}\"", identifier.replace('"', "\"\"")))
}

fn format_json_value(value: Option<String>) -> Result<Option<String>, String> {
    match value {
        Some(value) if value.starts_with('"') => serde_json::from_str::<String>(&value)
            .map(Some)
            .map_err(|error| error.to_string()),
        // Keep the server's JSON text for non-strings. Parsing as serde_json::Value
        // would lose numeric precision or reject very large PostgreSQL numerics.
        value => Ok(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::postgres::table_preview::metadata::CursorColumn;

    #[test]
    fn preview_order_quotes_valid_columns_and_breaks_ties() {
        use crate::database::table::PreviewSort;
        let columns = vec!["a\"b".to_owned()];
        let mut request = PreviewRequest {
            sort: Some(PreviewSort {
                column: columns[0].clone(),
                descending: false,
            }),
            offset: 500,
            last_page: false,
            cursor: None,
            time_filter: None,
        };
        assert_eq!(
            preview_order(&columns, "r", &[], &request).unwrap(),
            " ORDER BY t.\"a\"\"b\" ASC, t.tableoid, t.ctid"
        );
        request.sort.as_mut().unwrap().descending = true;
        assert_eq!(
            preview_order(&columns, "p", &[], &request).unwrap(),
            " ORDER BY t.\"a\"\"b\" DESC, t.tableoid, t.ctid"
        );
        request.sort.as_mut().unwrap().column = "missing".into();
        assert!(preview_order(&columns, "r", &[], &request).is_err());
    }

    #[test]
    fn indexed_order_and_cursor_are_typed_and_quoted() {
        use crate::database::table::PreviewSort;
        let keys = vec![
            CursorColumn {
                name: "event time".into(),
                type_schema: "pg_catalog".into(),
                type_name: "timestamptz".into(),
            },
            CursorColumn {
                name: "i\"d".into(),
                type_schema: "pg_catalog".into(),
                type_name: "int8".into(),
            },
        ];
        let columns = vec!["event time".into(), "i\"d".into(), "other".into()];
        let mut request = PreviewRequest::default();
        assert_eq!(
            preview_order(&columns, "r", &keys, &request).unwrap(),
            " ORDER BY t.\"event time\" ASC, t.\"i\"\"d\" ASC"
        );
        assert_eq!(
            cursor_predicate(&keys, false, 5).unwrap(),
            " AND ROW(t.\"event time\", t.\"i\"\"d\") > ROW($5::text::\"pg_catalog\".\"timestamptz\", $6::text::\"pg_catalog\".\"int8\")"
        );
        assert!(supports_keyset(&keys, &request));
        request.sort = Some(PreviewSort {
            column: "event time".into(),
            descending: true,
        });
        assert!(supports_keyset(&keys, &request));
        assert!(
            preview_order(&columns, "r", &keys, &request)
                .unwrap()
                .ends_with("t.\"event time\" DESC, t.\"i\"\"d\" DESC")
        );
        assert!(
            cursor_predicate(&keys, true, 5)
                .unwrap()
                .contains(") < ROW(")
        );
        assert!(
            cursor_predicate(&keys, false, 6)
                .unwrap()
                .contains("$6::text")
        );
        request.sort.as_mut().unwrap().column = "other".into();
        assert!(!supports_keyset(&keys, &request));
        assert_eq!(
            preview_order(&columns, "r", &[], &PreviewRequest::default()).unwrap(),
            ""
        );
    }

    #[test]
    fn recent_filter_quotes_column_and_uses_a_bounded_window() {
        let filter = PreviewTimeFilter {
            column: "event\"time".into(),
            period: RecentPeriod::Hour,
            end_millis: Some(1_000_000),
        };
        let sql = time_filter_predicate(&filter, TimeFilterKind::WithTimeZone, 5).unwrap();
        assert!(sql.contains("t.\"event\"\"time\" >="));
        assert!(sql.contains("INTERVAL '1 hour'"));
        assert!(sql.contains("t.\"event\"\"time\" <"));
        assert_eq!(sql.matches("$5::double precision").count(), 2);
        assert!(!sql.contains("AT TIME ZONE"));

        let naive_sql = time_filter_predicate(&filter, TimeFilterKind::WithoutTimeZone, 3).unwrap();
        assert_eq!(naive_sql.matches("AT TIME ZONE 'UTC'").count(), 2);
        assert_eq!(naive_sql.matches("$3::double precision").count(), 2);
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL instance"]
    async fn paginates_real_composite_keys_and_preserves_edit_snapshots() {
        use crate::database::table::PreviewSort;
        use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
        let socket = std::env::var("DBVIEWER_TEST_SOCKET").expect("disposable socket directory");
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(
                PgConnectOptions::new()
                    .socket(socket)
                    .username("postgres")
                    .database("postgres"),
            )
            .await
            .unwrap();
        let schema = format!("dbviewer_paging_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(AssertSqlSafe(format!("CREATE TABLE {schema}.items (bucket int NOT NULL, id int NOT NULL, value text, observed_at timestamptz, PRIMARY KEY (bucket, id))"))).execute(&pool).await.unwrap();
        sqlx::query(AssertSqlSafe(format!("INSERT INTO {schema}.items SELECT (g-1)/250, g, 'row-' || g, to_timestamp(g) FROM generate_series(1, 1002) g"))).execute(&pool).await.unwrap();
        sqlx::query(AssertSqlSafe(format!(
            "CREATE TABLE {schema}.no_key (id int)"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let first = load_preview(&pool, &schema, "items", true, PreviewRequest::default())
            .await
            .unwrap();
        assert!(first.stable_order);
        assert_eq!(first.preview.rows.len(), 501);
        assert_eq!(first.preview.rows[0][1].as_deref(), Some("1"));
        assert_eq!(first.snapshot.as_ref().unwrap().rows.len(), 501);
        let cursor = first.next_cursor.unwrap();
        let second = load_preview(
            &pool,
            &schema,
            "items",
            true,
            PreviewRequest {
                offset: 500,
                cursor: Some(cursor),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(second.preview.rows[0][1].as_deref(), Some("501"));
        assert_eq!(
            second.snapshot.as_ref().unwrap().rows[0].originals[1].as_deref(),
            Some("501")
        );
        let third = load_preview(
            &pool,
            &schema,
            "items",
            true,
            PreviewRequest {
                offset: 1000,
                cursor: second.next_cursor,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(third.preview.rows.len(), 2);
        assert_eq!(third.preview.rows[0][1].as_deref(), Some("1001"));
        let descending = PreviewRequest {
            sort: Some(PreviewSort {
                column: "bucket".into(),
                descending: true,
            }),
            ..Default::default()
        };
        let first_desc = load_preview(&pool, &schema, "items", false, descending.clone())
            .await
            .unwrap();
        assert_eq!(first_desc.preview.rows[0][1].as_deref(), Some("1002"));
        let second_desc = load_preview(
            &pool,
            &schema,
            "items",
            false,
            PreviewRequest {
                offset: 500,
                cursor: first_desc.next_cursor,
                ..descending
            },
        )
        .await
        .unwrap();
        assert_eq!(second_desc.preview.rows[0][1].as_deref(), Some("502"));
        let last = load_preview(
            &pool,
            &schema,
            "items",
            false,
            PreviewRequest {
                last_page: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(last.offset, 1000);
        assert_eq!(last.preview.rows.len(), 2);
        assert_eq!(last.preview.rows[0][1].as_deref(), Some("1001"));
        assert_eq!(last.preview.rows[1][1].as_deref(), Some("1002"));
        let last_desc = load_preview(
            &pool,
            &schema,
            "items",
            false,
            PreviewRequest {
                sort: Some(PreviewSort {
                    column: "bucket".into(),
                    descending: true,
                }),
                last_page: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(last_desc.preview.rows[0][1].as_deref(), Some("2"));
        assert_eq!(last_desc.preview.rows[1][1].as_deref(), Some("1"));
        let filter = PreviewTimeFilter {
            column: "observed_at".into(),
            period: RecentPeriod::Hour,
            end_millis: Some(1_000_000),
        };
        let filtered = load_preview(
            &pool,
            &schema,
            "items",
            true,
            PreviewRequest {
                time_filter: Some(filter.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(filtered.time_filter_end, Some(1_000_000));
        assert_eq!(filtered.preview.rows.len(), 501);
        let next = load_preview(
            &pool,
            &schema,
            "items",
            true,
            PreviewRequest {
                time_filter: Some(filter.clone()),
                offset: 500,
                cursor: filtered.next_cursor,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(next.preview.rows.len(), 499);
        assert_eq!(next.preview.rows[0][1].as_deref(), Some("501"));
        assert_eq!(next.preview.rows.last().unwrap()[1].as_deref(), Some("999"));
        let last_filtered = load_preview(
            &pool,
            &schema,
            "items",
            false,
            PreviewRequest {
                time_filter: Some(filter),
                last_page: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(last_filtered.offset, 500);
        assert_eq!(last_filtered.preview.rows.len(), 499);
        let no_key = load_preview(&pool, &schema, "no_key", false, PreviewRequest::default())
            .await
            .unwrap();
        assert!(!no_key.stable_order);
        assert!(no_key.next_cursor.is_none());
        sqlx::query(AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&pool)
            .await
            .unwrap();
    }

    #[test]
    fn last_page_starts_at_the_final_nonempty_page() {
        assert_eq!(last_page_offset(0), 0);
        assert_eq!(last_page_offset(1), 0);
        assert_eq!(last_page_offset(500), 0);
        assert_eq!(last_page_offset(501), 500);
        assert_eq!(last_page_offset(1000), 500);
        assert_eq!(last_page_offset(1001), 1000);
    }

    #[test]
    fn identifiers_are_individually_quoted_and_reject_invalid_names() {
        assert_eq!(quote_identifier("Mixed.Case").unwrap(), "\"Mixed.Case\"");
        assert_eq!(
            quote_identifier("a\"; SELECT 1; --").unwrap(),
            "\"a\"\"; SELECT 1; --\""
        );
        assert_eq!(quote_identifier("é\n").unwrap(), "\"é\n\"");
        assert!(quote_identifier("").is_err());
        assert!(quote_identifier("name\0other").is_err());
    }

    #[test]
    fn displays_sql_null_strings_and_other_json_without_losing_precision() {
        assert_eq!(format_json_value(None).unwrap(), None);
        assert_eq!(
            format_json_value(Some("null".into())).unwrap(),
            Some("null".into())
        );
        assert_eq!(
            format_json_value(Some(r#""a\n\"b\"\\c""#.into())).unwrap(),
            Some("a\n\"b\"\\c".into())
        );
        assert_eq!(
            format_json_value(Some("\"\"".into())).unwrap(),
            Some(String::new())
        );
        for value in [
            "true",
            "[1,null,\"text\"]",
            "{\"a\":1}",
            "123456789012345678901234567890.123456789",
        ] {
            assert_eq!(
                format_json_value(Some(value.into())).unwrap().as_deref(),
                Some(value)
            );
        }
        assert!(format_json_value(Some("\"unterminated".into())).is_err());
    }
}
