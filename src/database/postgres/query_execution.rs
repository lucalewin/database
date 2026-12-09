use futures_util::TryStreamExt;
use sqlx::{
    AssertSqlSafe, Column as _, Connection as _, Either, PgConnection, PgPool, Row as _,
    TypeInfo as _, ValueRef as _,
};

use super::postgis;

use crate::database::{
    query::{QueryOutput, StatementOutput},
    table::TablePreview,
};

const MAX_ROWS: usize = 500;
const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_VALUE_BYTES: usize = 2048;
const MAX_STATEMENTS: usize = 500;
const MAX_COLUMNS: usize = 512;

// Account for collection entries as well as text so empty values cannot bypass the budget.
struct Output {
    result: QueryOutput,
    bytes: usize,
    rows: usize,
}

impl Output {
    fn new() -> Self {
        Self {
            result: QueryOutput::default(),
            bytes: 0,
            rows: 0,
        }
    }

    fn reserve(&mut self, size: usize) -> bool {
        if size > MAX_OUTPUT_BYTES.saturating_sub(self.bytes) {
            self.result.truncated = true;
            false
        } else {
            self.bytes += size;
            true
        }
    }

    fn value(&mut self, value: &str) -> String {
        let end = floor_char_boundary(value, value.len().min(MAX_VALUE_BYTES));
        let suffix = if end < value.len() {
            self.result.truncated = true;
            "…"
        } else {
            ""
        };
        format!("{}{suffix}", &value[..end])
    }

    fn statement(&mut self) -> Option<usize> {
        if self.result.statements.len() >= MAX_STATEMENTS || !self.reserve(32) {
            self.result.truncated = true;
            return None;
        }
        let ix = self.result.statements.len();
        self.result.statements.push(StatementOutput::default());
        Some(ix)
    }

    fn finish(self) -> QueryOutput {
        self.result
    }
}

fn floor_char_boundary(value: &str, mut end: usize) -> usize {
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// Execute on a disposable session so SQL session state never contaminates the browser pool.
pub(crate) async fn execute(
    pool: PgPool,
    schema: String,
    sql: String,
) -> Result<QueryOutput, String> {
    let (_sender, cancel) = tokio::sync::watch::channel(false);
    execute_cancellable(pool, schema, sql, cancel).await
}

async fn wait_for_cancel(cancel: &mut tokio::sync::watch::Receiver<bool>) {
    loop {
        if *cancel.borrow_and_update() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

pub(crate) async fn execute_cancellable(
    pool: PgPool,
    schema: String,
    sql: String,
    mut cancel: tokio::sync::watch::Receiver<bool>,
) -> Result<QueryOutput, String> {
    let mut connection = tokio::select! {
        connection = pool.acquire() => connection.map_err(|error| format!("Could not acquire a connection: {error}"))?,
        _ = wait_for_cancel(&mut cancel) => return Err("Query cancelled before execution.".into()),
    };
    connection.close_on_drop();
    let spatial_oids = tokio::select! {
        result = prepare(&mut connection, &schema) => result?,
        _ = wait_for_cancel(&mut cancel) => return Err("Query cancelled before execution.".into()),
    };
    let backend_pid: i32 = tokio::select! {
        result = sqlx::query_scalar("SELECT pg_catalog.pg_backend_pid()").fetch_one(&mut *connection) => result.map_err(|error| format!("Could not identify query session: {error}"))?,
        _ = wait_for_cancel(&mut cancel) => return Err("Query cancelled before execution.".into()),
    };
    if *cancel.borrow() {
        return Err("Query cancelled before execution.".into());
    }
    let mut output = Output::new();
    let mut current = None;
    let mut has_rows = false;
    let mut spatial_columns = Vec::new();
    let mut stream = sqlx::raw_sql(AssertSqlSafe(sql)).fetch_many(&mut *connection);
    let mut cancel_requested = false;
    loop {
        let next = tokio::select! {
            result = stream.try_next() => result,
            _ = wait_for_cancel(&mut cancel), if !cancel_requested => {
                cancel_requested = true;
                let cancel_result = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    let options = pool.connect_options();
                    let mut cancel_connection = PgConnection::connect_with(&options).await?;
                    sqlx::query_scalar::<_, bool>("SELECT pg_catalog.pg_cancel_backend($1)")
                        .bind(backend_pid).fetch_one(&mut cancel_connection).await
                }).await;
                match cancel_result {
                    Ok(Ok(_)) => continue,
                    Ok(Err(error)) => { output.result.error = Some(format!("Could not cancel query: {error}")); break; }
                    Err(_) => { output.result.error = Some("Could not cancel query: request timed out.".into()); break; }
                }
            }
        };
        match next {
            Ok(Some(Either::Right(row))) => {
                if !has_rows {
                    current = output.statement();
                    has_rows = true;
                    if let Some(ix) = current {
                        if row.len() > MAX_COLUMNS {
                            output.result.truncated = true;
                        }
                        let mut columns = Vec::new();
                        spatial_columns.clear();
                        for column in row.columns().iter().take(MAX_COLUMNS) {
                            let type_info = column.type_info();
                            spatial_columns.push(
                                postgis::is_spatial_type(type_info.name())
                                    || type_info.oid().is_some_and(|oid| {
                                        spatial_oids.contains(&i64::from(oid.0))
                                    }),
                            );
                            let name = output.value(column.name());
                            if !output.reserve(24 + name.len()) {
                                break;
                            }
                            columns.push(name);
                        }
                        if !columns.is_empty() {
                            output.result.statements[ix].table = Some(TablePreview {
                                columns,
                                rows: Vec::new(),
                            });
                        }
                    }
                }
                let Some(ix) = current else { continue };
                let Some(table) = output.result.statements[ix].table.as_ref() else {
                    continue;
                };
                let count = table.columns.len();
                if output.rows >= MAX_ROWS || !output.reserve(24 + count * 24) {
                    output.result.truncated = true;
                    continue;
                }
                let mut values = Vec::with_capacity(count);
                let mut incomplete = false;
                for col in 0..count {
                    let raw = match row.try_get_raw(col) {
                        Ok(raw) => raw,
                        Err(error) => {
                            output.result.error = Some(format!("Could not read result: {error}"));
                            break;
                        }
                    };
                    let value = if raw.is_null() {
                        None
                    } else {
                        match raw.as_str() {
                            Ok(value) => {
                                let displayed = spatial_columns
                                    .get(col)
                                    .copied()
                                    .unwrap_or(false)
                                    .then(|| postgis::display_value(value));
                                Some(output.value(displayed.as_deref().unwrap_or(value)))
                            }
                            Err(error) => {
                                output.result.error =
                                    Some(format!("Could not decode result: {error}"));
                                break;
                            }
                        }
                    };
                    if !output.reserve(value.as_ref().map_or(0, String::len)) {
                        incomplete = true;
                        break;
                    }
                    values.push(value);
                }
                if output.result.error.is_some() {
                    break;
                }
                if !incomplete {
                    output.result.statements[ix]
                        .table
                        .as_mut()
                        .unwrap()
                        .rows
                        .push(values);
                    output.rows += 1;
                }
            }
            Ok(Some(Either::Left(result))) => {
                let ix = if has_rows {
                    current
                } else {
                    output.statement()
                };
                if let Some(ix) = ix {
                    output.result.statements[ix].rows_affected = Some(result.rows_affected());
                }
                has_rows = false;
                current = None;
            }
            Ok(None) => break,
            Err(error) => {
                output.result.error = Some(
                    if cancel_requested
                        && error
                            .as_database_error()
                            .and_then(|error| error.code())
                            .as_deref()
                            == Some("57014")
                    {
                        "Query cancelled.".into()
                    } else {
                        format!("Query failed: {error}")
                    },
                );
                break;
            }
        }
    }
    Ok(output.finish())
}

async fn prepare(
    connection: &mut sqlx::pool::PoolConnection<sqlx::Postgres>,
    schema: &str,
) -> Result<Vec<i64>, String> {
    if !schema.is_empty() {
        sqlx::query(
            "SELECT pg_catalog.set_config('search_path', pg_catalog.quote_ident($1), false)",
        )
        .bind(schema)
        .execute(&mut **connection)
        .await
        .map_err(|error| format!("Could not select schema: {error}"))?;
    }
    sqlx::query("SELECT pg_catalog.set_config('statement_timeout', '30s', false)")
        .execute(&mut **connection)
        .await
        .map_err(|error| format!("Could not set statement timeout: {error}"))?;

    // Simple-query results may describe custom types by OID without resolving
    // their names. Resolve PostGIS types before starting the result stream.
    let spatial_oids: Vec<i64> = sqlx::query_scalar(
        "SELECT t.oid::bigint FROM pg_catalog.pg_type t \
         JOIN pg_catalog.pg_depend d ON d.classid = 'pg_catalog.pg_type'::regclass AND d.objid = t.oid \
         JOIN pg_catalog.pg_extension e ON e.oid = d.refobjid \
         WHERE d.refclassid = 'pg_catalog.pg_extension'::regclass AND d.deptype = 'e' \
         AND e.extname = 'postgis' AND t.typname IN ('geometry', 'geography')",
    )
    .fetch_all(&mut **connection)
    .await
    .map_err(|error| format!("Could not identify spatial types: {error}"))?;

    Ok(spatial_oids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_bounded_and_respects_utf8() {
        let mut output = Output::new();
        let value = output.value(&"é".repeat(MAX_VALUE_BYTES));
        assert!(output.result.truncated);
        assert!(value.contains('…'));
        assert!(output.reserve(MAX_OUTPUT_BYTES));
        assert!(!output.reserve(1));
        assert!(output.finish().truncated);
    }

    #[test]
    fn output_preserves_null_empty_and_control_characters() {
        let mut output = Output::new();
        let row = vec![
            None,
            Some(output.value("")),
            Some(output.value("NULL\tline\n")),
        ];
        assert_eq!(
            row,
            vec![None, Some(String::new()), Some("NULL\tline\n".into())]
        );
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL instance"]
    async fn cancellation_stops_the_server_query_and_preserves_earlier_results() {
        use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
        use std::time::Duration;

        let socket = std::env::var("DBVIEWER_TEST_SOCKET").expect("disposable socket directory");
        let options = PgConnectOptions::new()
            .socket(socket)
            .username("postgres")
            .database("postgres");
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await
            .unwrap();
        let mut observer = PgConnection::connect_with(&options).await.unwrap();
        let (sender, receiver) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(execute_cancellable(
            pool.clone(),
            "public".into(),
            "SELECT 1 AS completed; SELECT pg_sleep(20); SELECT 3 AS should_not_run".into(),
            receiver,
        ));
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let active: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_stat_activity WHERE pid <> pg_catalog.pg_backend_pid() AND state = 'active' AND query LIKE '%SELECT pg_sleep(20)%')")
                    .fetch_one(&mut observer).await.unwrap();
                if active { break; }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.expect("query begins before cancellation");
        sender.send(true).unwrap();
        let output = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("cancel completes promptly")
            .unwrap()
            .unwrap();
        assert_eq!(output.error.as_deref(), Some("Query cancelled."));
        assert_eq!(output.statements.len(), 1);
        assert_eq!(
            output.statements[0].table.as_ref().unwrap().rows[0][0].as_deref(),
            Some("1")
        );
        let active: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_stat_activity WHERE pid <> pg_catalog.pg_backend_pid() AND state = 'active' AND query LIKE '%SELECT pg_sleep(20)%')")
            .fetch_one(&mut observer).await.unwrap();
        assert!(!active, "the server query must stop");
        pool.close().await;
    }

    #[tokio::test]
    #[ignore = "requires the local Compose PostgreSQL database"]
    async fn runs_queries_and_keeps_session_state_out_of_the_pool() {
        use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
        let options = PgConnectOptions::new()
            .host("127.0.0.1")
            .port(5432)
            .username("dbviewer")
            .password("dbviewer")
            .database("dbviewer")
            .ssl_mode(PgSslMode::Disable);
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        let output = execute(
            pool.clone(),
            "public".into(),
            "SELECT NULL AS n, 'NULL' AS s, 42 AS value; SELECT count(*) AS total FROM customers"
                .into(),
        )
        .await
        .unwrap();
        let row = &output.statements[0].table.as_ref().unwrap().rows[0];
        assert_eq!(row, &[None, Some("NULL".into()), Some("42".into())]);
        assert_eq!(output.statements.len(), 2);
        let error = execute(
            pool.clone(),
            "public".into(),
            "SELECT missing_column".into(),
        )
        .await
        .unwrap();
        assert!(error.error.unwrap().contains("Query failed"));
        let scoped = execute(
            pool.clone(),
            "inventory".into(),
            "SELECT count(*) FROM products".into(),
        )
        .await
        .unwrap();
        assert!(scoped.error.is_none(), "{scoped:?}");
        let default_path: String = sqlx::query_scalar("SHOW search_path")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_ne!(default_path, "inventory");
    }
}
