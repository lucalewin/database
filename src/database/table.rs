use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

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
    pub(crate) read_only_reason: Option<String>,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum EditValueKind {
    #[default]
    Other,
    Boolean,
    Uuid,
}

#[derive(Clone)]
pub(crate) struct EditColumn {
    pub(crate) name: String,
    pub(crate) editable: bool,
    pub(crate) has_default: bool,
    pub(crate) nullable: bool,
    pub(crate) kind: EditValueKind,
    pub(crate) enum_values: Option<std::sync::Arc<[String]>>,
}

impl EditColumn {
    pub(crate) fn accepts_choice(&self, value: Option<&str>) -> bool {
        if !self.editable || (self.kind != EditValueKind::Boolean && self.enum_values.is_none()) {
            return false;
        }
        match value {
            None => self.nullable,
            Some(value) if self.kind == EditValueKind::Boolean => matches!(value, "true" | "false"),
            Some(value) => self
                .enum_values
                .as_ref()
                .is_some_and(|values| values.iter().any(|label| label == value)),
        }
    }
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
    pub(crate) inserted: Vec<Vec<Option<Option<String>>>>,
    pub(crate) deleted: BTreeSet<usize>,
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
        if row >= snapshot.rows.len() {
            let Some(values) = self.inserted.get_mut(row - snapshot.rows.len()) else {
                return false;
            };
            if !column.editable {
                return false;
            }
            values[col] = Some(value);
            return true;
        }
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
        self.values.len() + self.inserted.len() + self.deleted.len()
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.values.is_empty() && self.inserted.is_empty() && self.deleted.is_empty()
    }
    pub(crate) fn clear(&mut self) {
        self.values.clear();
        self.inserted.clear();
        self.deleted.clear();
    }
    pub(crate) fn add_row(&mut self, values: Vec<Option<Option<String>>>) {
        self.inserted.push(values);
    }
    pub(crate) fn remove_row(&mut self, row: usize, original_count: usize) {
        if row < original_count {
            self.values.retain(|(r, _), _| *r != row);
            self.deleted.insert(row);
        } else if row - original_count < self.inserted.len() {
            self.inserted.remove(row - original_count);
        }
    }
    pub(crate) fn invalid_uuid(&self, snapshot: &EditSnapshot) -> Option<(usize, usize)> {
        let invalid = |col: usize, value: &Option<String>| {
            snapshot
                .columns
                .get(col)
                .is_some_and(|column| column.kind == EditValueKind::Uuid)
                && value
                    .as_ref()
                    .is_some_and(|value| uuid::Uuid::parse_str(value).is_err())
        };
        self.iter()
            .find_map(|((row, col), value)| invalid(col, value).then_some((row, col)))
            .or_else(|| {
                self.inserted.iter().enumerate().find_map(|(row, values)| {
                    values.iter().enumerate().find_map(|(col, value)| {
                        value.as_ref().and_then(|value| {
                            invalid(col, value).then_some((snapshot.rows.len() + row, col))
                        })
                    })
                })
            })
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

#[cfg(test)]
mod row_tests {
    use crate::database::table::{EditColumn, EditRow, EditSnapshot, StagedEdits};

    #[test]
    fn uuid_preflight_checks_existing_and_new_rows() {
        use crate::database::table::EditValueKind;
        let snapshot = EditSnapshot::new(
            vec![EditColumn {
                name: "id".into(),
                editable: true,
                has_default: false,
                nullable: true,
                kind: EditValueKind::Uuid,
                enum_values: None,
            }],
            vec![EditRow {
                originals: vec![None],
            }],
            (),
        );
        let mut edits = StagedEdits::default();
        assert!(edits.stage(&snapshot, 0, 0, Some("invalid".into())));
        assert_eq!(edits.invalid_uuid(&snapshot), Some((0, 0)));
        assert!(edits.stage(
            &snapshot,
            0,
            0,
            Some("550e8400-e29b-41d4-a716-446655440000".into())
        ));
        edits.add_row(vec![None]);
        assert_eq!(edits.invalid_uuid(&snapshot), None);
        assert!(edits.stage(&snapshot, 1, 0, Some("invalid".into())));
        assert_eq!(edits.invalid_uuid(&snapshot), Some((1, 0)));
        assert!(edits.stage(&snapshot, 1, 0, None));
        assert_eq!(edits.invalid_uuid(&snapshot), None);
    }

    #[test]
    fn row_changes_keep_defaults_nulls_and_original_indices_distinct() {
        let snapshot = EditSnapshot::new(
            vec![EditColumn {
                name: "value".into(),
                editable: true,
                has_default: false,
                nullable: true,
                kind: crate::database::table::EditValueKind::Other,
                enum_values: None,
            }],
            vec![EditRow {
                originals: vec![Some("original".into())],
            }],
            (),
        );
        let mut edits = StagedEdits::default();
        edits.add_row(vec![None]);
        assert_eq!(edits.inserted[0][0], None);
        assert!(edits.stage(&snapshot, 1, 0, None));
        assert_eq!(edits.inserted[0][0], Some(None));
        assert!(edits.stage(&snapshot, 0, 0, Some("changed".into())));
        edits.remove_row(0, 1);
        assert!(edits.get(0, 0).is_none());
        assert!(edits.deleted.contains(&0));
        edits.remove_row(1, 1);
        assert!(edits.inserted.is_empty());
        assert_eq!(edits.len(), 1);
        edits.clear();
        assert!(edits.is_empty());
    }
}
