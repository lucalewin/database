use std::collections::BTreeMap;

use futures_util::future::BoxFuture;

use crate::{
    connection::ConnectionTier,
    database::{
        query::QueryOutput,
        table::{ApplyError, EditSnapshot, PreviewPage, PreviewRequest, StagedEdits},
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ColumnMetadata {
    pub(crate) name: String,
    pub(crate) data_type: String,
    pub(crate) udt_name: String,
    pub(crate) nullable: bool,
    pub(crate) has_default: bool,
    pub(crate) identity: Option<String>,
    pub(crate) generated: Option<String>,
    pub(crate) primary_key: bool,
    pub(crate) foreign_key: bool,
    pub(crate) description: Option<String>,
    pub(crate) postgis_type: Option<String>,
    pub(crate) postgis_srid: Option<i32>,
    pub(crate) postgis_dimensions: Option<i32>,
}

impl ColumnMetadata {
    pub(crate) fn detail(&self) -> String {
        let mut detail = vec![self.data_type.clone()];
        if !self.nullable {
            detail.push("not null".into());
        }
        if self.primary_key {
            detail.push("primary key".into());
        } else if self.foreign_key {
            detail.push("foreign key".into());
        }
        if let Some(identity) = &self.identity {
            detail.push(format!("identity {identity}"));
        } else if let Some(generated) = &self.generated {
            detail.push(format!("generated {generated}"));
        } else if self.has_default {
            detail.push("has default".into());
        }
        if let Some(postgis_type) = &self.postgis_type {
            let mut spatial = postgis_type.clone();
            if let Some(srid) = self.postgis_srid {
                spatial.push_str(&format!(", SRID {srid}"));
            }
            if let Some(dimensions) = self.postgis_dimensions {
                spatial.push_str(&format!(", {dimensions}D"));
            }
            detail.push(spatial);
        }
        detail.join(" · ")
    }

    pub(crate) fn is_spatial(&self) -> bool {
        matches!(self.udt_name.as_str(), "geometry" | "geography") || self.postgis_type.is_some()
    }
}

/// The browsing information for one connection and selected namespace.
/// Engines without namespaces can return an empty schema and schema list.
pub(crate) struct DatabaseMetadata {
    pub(crate) schema: String,
    pub(crate) databases: Vec<String>,
    pub(crate) schemas: Vec<String>,
    pub(crate) tables: Vec<String>,
    pub(crate) columns: BTreeMap<String, Vec<ColumnMetadata>>,
    pub(crate) time_dimensions: BTreeMap<String, TimeDimension>,
}

/// A table's primary time dimension. Relative filters are offered only when
/// the backend can compare it against an absolute UTC instant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TimeDimension {
    pub(crate) column: String,
    pub(crate) data_type: String,
    pub(crate) supports_recent_filter: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HypertableDimension {
    pub(crate) kind: String,
    pub(crate) column: String,
    pub(crate) data_type: String,
    pub(crate) interval: Option<String>,
    pub(crate) partitions: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HypertableDetails {
    pub(crate) chunks: Option<i64>,
    pub(crate) compression_enabled: Option<bool>,
    pub(crate) dimensions: Option<Vec<HypertableDimension>>,
}

/// A configured backend capable of opening a connection to a database.
/// Implementations must not expose credentials in user-facing errors.
pub(crate) trait DatabaseDriver: Send + Sync {
    /// A stable, engine-specific identifier, unique across driver implementations.
    fn engine(&self) -> &'static str;
    fn id(&self) -> &str;
    fn tier(&self) -> ConnectionTier;
    fn connect<'a>(
        &'a self,
        database: &'a str,
    ) -> BoxFuture<'a, Result<Box<dyn DatabaseConnection>, String>>;
}

/// Operations shared by the currently supported browsing and SQL workflows.
/// Unsupported operations must return an error rather than silently succeeding.
pub(crate) trait DatabaseConnection: Send + Sync {
    fn metadata(
        &self,
        preferred_schema: Option<String>,
        require_schema: bool,
    ) -> BoxFuture<'_, Result<DatabaseMetadata, String>>;
    fn ping(&self) -> BoxFuture<'_, Result<(), String>>;
    fn hypertable_details<'a>(
        &'a self,
        _schema: &'a str,
        _table: &'a str,
    ) -> BoxFuture<'a, Result<HypertableDetails, String>> {
        Box::pin(async { Err("Hypertable details are not supported for this connection.".into()) })
    }
    fn execute_sql<'a>(
        &'a self,
        schema: String,
        sql: String,
    ) -> BoxFuture<'a, Result<QueryOutput, String>>;

    fn execute_sql_cancellable<'a>(
        &'a self,
        schema: String,
        sql: String,
        _cancel: tokio::sync::watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<QueryOutput, String>> {
        self.execute_sql(schema, sql)
    }

    /// Engines that do not support previews must return an explicit error.
    /// Return at most `PREVIEW_PAGE_SIZE + 1` rows; the extra row indicates a
    /// following page. Rows and any edit snapshot must share the same order.
    /// Cursors are backend-owned and must be validated against the connection,
    /// table and sort before use; drivers may fall back to the requested offset.
    /// An engine may return no edit snapshot for readonly or unsupported tables.
    fn preview_table<'a>(
        &'a self,
        _schema: &'a str,
        _table: &'a str,
        _allow_editing: bool,
        _request: PreviewRequest,
    ) -> BoxFuture<'a, Result<PreviewPage, String>> {
        Box::pin(async { Err("Table previews are not supported for this connection yet.".into()) })
    }

    /// Return `CommitUnknown` whenever a commit may have occurred; return
    /// `Rejected` only when no commit occurred.
    fn apply_table_edits<'a>(
        &'a self,
        _schema: &'a str,
        _table: &'a str,
        _snapshot: &'a EditSnapshot,
        _edits: &'a StagedEdits,
    ) -> BoxFuture<'a, Result<(), ApplyError>> {
        Box::pin(async {
            Err(ApplyError::Rejected(
                "Table editing is not supported for this connection yet.".into(),
            ))
        })
    }
}
