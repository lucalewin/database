use std::{any::Any, collections::BTreeMap, sync::Arc};

use uuid::Uuid;

/// A table snapshot in column order. `None` represents SQL NULL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TablePreview {
    pub(crate) columns: Vec<String>,
    pub(crate) rows: Vec<Vec<Option<String>>>,
}

/// Maximum displayed rows per table preview page. Drivers may fetch one extra
/// row so the workspace can determine whether a following page exists.
pub(crate) const PREVIEW_PAGE_SIZE: usize = 500;

pub(crate) struct PreviewPage {
    pub(crate) preview: TablePreview,
    pub(crate) snapshot: Option<EditSnapshot>,
    pub(crate) offset: u64,
    pub(crate) next_cursor: Option<PreviewCursor>,
    pub(crate) stable_order: bool,
    pub(crate) time_filter_end: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecentPeriod {
    Hour,
    Day,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PreviewTimeFilter {
    pub(crate) column: String,
    pub(crate) period: RecentPeriod,
    /// UTC Unix milliseconds. The backend sets this on the first page.
    pub(crate) end_millis: Option<i64>,
}

/// An opaque backend-owned continuation, valid only for the originating
/// connection, table, ordering and metadata revision.
#[derive(Clone)]
pub(crate) struct PreviewCursor {
    token: Arc<dyn Any + Send + Sync>,
    scope: Option<TableScope>,
}

impl PreviewCursor {
    pub(crate) fn new(token: impl Any + Send + Sync) -> Self {
        Self {
            token: Arc::new(token),
            scope: None,
        }
    }

    pub(crate) fn token<T: Any>(&self) -> Option<&T> {
        self.token.downcast_ref()
    }

    pub(crate) fn bind(&mut self, connection_id: Uuid, schema: &str, table: &str) {
        self.scope = Some(TableScope {
            connection_id,
            schema: schema.to_owned(),
            table: table.to_owned(),
        });
    }

    pub(crate) fn matches_scope(&self, connection_id: Uuid, schema: &str, table: &str) -> bool {
        self.scope.as_ref().is_some_and(|scope| {
            scope.connection_id == connection_id && scope.schema == schema && scope.table == table
        })
    }
}

#[derive(Clone, Default)]
pub(crate) struct PreviewRequest {
    pub(crate) sort: Option<PreviewSort>,
    pub(crate) offset: u64,
    pub(crate) last_page: bool,
    pub(crate) cursor: Option<PreviewCursor>,
    pub(crate) time_filter: Option<PreviewTimeFilter>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PreviewSort {
    pub(crate) column: String,
    pub(crate) descending: bool,
}

#[derive(Clone)]
pub(crate) struct EditColumn {
    pub(crate) name: String,
    pub(crate) editable: bool,
}

#[derive(Clone)]
pub(crate) struct EditRow {
    pub(crate) originals: Vec<Option<String>>,
}

/// The values needed by the editor and an opaque engine-specific conflict token.
#[derive(Clone)]
pub(crate) struct EditSnapshot {
    pub(crate) columns: Arc<[EditColumn]>,
    pub(crate) rows: Arc<[EditRow]>,
    token: Arc<dyn Any + Send + Sync>,
    scope: Option<TableScope>,
}

#[derive(Clone)]
struct TableScope {
    connection_id: Uuid,
    schema: String,
    table: String,
}

impl EditSnapshot {
    pub(crate) fn new(
        columns: Vec<EditColumn>,
        rows: Vec<EditRow>,
        token: impl Any + Send + Sync,
    ) -> Self {
        Self {
            columns: columns.into(),
            rows: rows.into(),
            token: Arc::new(token),
            scope: None,
        }
    }

    pub(crate) fn token<T: Any>(&self) -> Option<&T> {
        self.token.downcast_ref()
    }

    pub(crate) fn bind(&mut self, connection_id: Uuid, schema: &str, table: &str) {
        self.scope = Some(TableScope {
            connection_id,
            schema: schema.to_owned(),
            table: table.to_owned(),
        });
    }

    pub(crate) fn matches_scope(&self, connection_id: Uuid, schema: &str, table: &str) -> bool {
        self.scope.as_ref().is_some_and(|scope| {
            scope.connection_id == connection_id && scope.schema == schema && scope.table == table
        })
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct StagedEdits {
    values: BTreeMap<(usize, usize), Option<String>>,
}

impl StagedEdits {
    pub(crate) fn stage(
        &mut self,
        snapshot: &EditSnapshot,
        row: usize,
        col: usize,
        value: Option<String>,
    ) -> bool {
        let Some(column) = snapshot.columns.get(col) else {
            return false;
        };
        let Some(original) = snapshot
            .rows
            .get(row)
            .and_then(|row| row.originals.get(col))
        else {
            return false;
        };
        if !column.editable {
            return false;
        }
        if *original == value {
            self.values.remove(&(row, col));
        } else {
            self.values.insert((row, col), value);
        }
        true
    }

    pub(crate) fn get(&self, row: usize, col: usize) -> Option<&Option<String>> {
        self.values.get(&(row, col))
    }
    pub(crate) fn len(&self) -> usize {
        self.values.len()
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
    pub(crate) fn clear(&mut self) {
        self.values.clear();
    }
    pub(crate) fn iter(&self) -> impl Iterator<Item = ((usize, usize), &Option<String>)> {
        self.values.iter().map(|(key, value)| (*key, value))
    }
}

#[derive(Debug)]
pub(crate) enum ApplyError {
    /// No commit occurred; staged edits may remain available for correction.
    Rejected(String),
    /// A commit may have occurred; the preview must be verified before retrying.
    CommitUnknown(String),
}
