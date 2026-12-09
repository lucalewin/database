use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::{App, Context, Focusable as _, Window};
use std::time::Instant;

use crate::database::table::{ApplyError, EditValueKind};
use crate::session::RequestKind;
use crate::ui::workspace::table::TableTab;
use gpui_kit::component::table::TableSelection;

#[derive(Default)]
pub(crate) struct EditWorkflow {
    pub(crate) editing: Option<(usize, usize)>,
    pub(crate) inspector_editing: bool,
    pub(crate) applying: bool,
    pub(crate) outcome_unknown: bool,
}

impl TableTab {
    pub(crate) fn has_pending(&self, cx: &App) -> bool {
        self.edits.applying
            || self.edits.editing.is_some()
            || self
                .table
                .as_ref()
                .is_some_and(|table| !table.read(cx).delegate().edits.is_empty())
    }

    pub(crate) fn begin_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cell = self.table.as_ref().and_then(|table| {
            table
                .read(cx)
                .selected_cell()
                .and_then(|(row, col)| col.checked_sub(1).map(|col| (row, col)))
        });
        if let Some((row, col)) = cell {
            self.begin_edit_at(row, col, window, cx);
        }
    }

    pub(crate) fn begin_edit_at(
        &mut self,
        row: usize,
        col: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edits.applying
            || self.edits.outcome_unknown
            || self.edits.editing.is_some()
            || self.preview_load.target.is_some()
        {
            return;
        }
        let Some(table) = &self.table else {
            return;
        };
        let state = table.read(cx);
        let delegate = state.delegate();
        let Some(snapshot) = &delegate.edit_snapshot else {
            return;
        };
        if snapshot
            .columns
            .get(col)
            .is_none_or(|column| !column.editable)
        {
            return;
        }
        if delegate.edits.deleted.contains(&row) {
            return;
        }
        let Some(_) = delegate.rows.get(row).and_then(|row| row.get(col)) else {
            return;
        };
        let value = delegate.edit_value_at(row, col).unwrap_or("").to_owned();
        self.editor
            .update(cx, |editor, cx| editor.set_value(value, window, cx));
        self.edits.editing = Some((row, col));
        table.update(cx, |table, cx| {
            table.delegate_mut().editing = Some((row, col));
            table.clear_selection(cx);
            cx.notify();
        });
        self.editor.focus_handle(cx).focus(window, cx);
        self.error = None;
        cx.notify();
    }

    pub(crate) fn stage_boolean_at(
        &mut self,
        row: usize,
        col: usize,
        value: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.edits.applying
            || self.edits.outcome_unknown
            || self.edits.editing.is_some()
            || self.preview_load.target.is_some()
        {
            return;
        }
        if value.is_some_and(|value| !matches!(value, "true" | "false")) {
            return;
        }
        let Some(table) = &self.table else {
            return;
        };
        let staged = table.update(cx, |table, cx| {
            let selected = matches!(table.selection(), TableSelection::Cell(selected, _) | TableSelection::Row(selected) if selected == row);
            let delegate = table.delegate_mut();
            let Some(snapshot) = &delegate.edit_snapshot else { return false; };
            if !selected || delegate.edits.deleted.contains(&row) || snapshot.columns.get(col).is_none_or(|column| !column.editable || column.kind != EditValueKind::Boolean || (value.is_none() && !column.nullable)) { return false; }
            let staged = delegate.edits.stage(snapshot, row, col, value.map(str::to_owned));
            if staged { cx.notify(); }
            staged
        });
        if staged {
            self.error = None;
            cx.notify();
        }
    }

    pub(crate) fn begin_inspector_edit(
        &mut self,
        row: usize,
        col: usize,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.edits.applying
            || self.edits.outcome_unknown
            || self.edits.editing.is_some()
            || self.preview_load.target.is_some()
        {
            return None;
        }
        let table = self.table.as_ref()?;
        let state = table.read(cx);
        let delegate = state.delegate();
        let snapshot = delegate.edit_snapshot.as_ref()?;
        if delegate.edits.deleted.contains(&row)
            || delegate
                .rows
                .get(row)
                .and_then(|values| values.get(col))
                .is_none()
            || snapshot
                .columns
                .get(col)
                .is_none_or(|column| !column.editable)
        {
            return None;
        }
        let value = delegate.edit_value_at(row, col).unwrap_or("").to_owned();
        self.edits.editing = Some((row, col));
        self.edits.inspector_editing = true;
        cx.notify();
        Some(value)
    }

    pub(crate) fn cancel_inspector_edit(&mut self, cx: &mut Context<Self>) {
        if self.edits.inspector_editing {
            self.edits.editing = None;
            self.edits.inspector_editing = false;
            cx.notify();
        }
    }

    pub(crate) fn stage_edit(
        &mut self,
        value: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((row, col)) = self.edits.editing else {
            return;
        };
        let Some(table) = &self.table else {
            return;
        };
        let staged = table.update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            let Some(snapshot) = &delegate.edit_snapshot else {
                return false;
            };
            let success = delegate.edits.stage(snapshot, row, col, value);
            if success {
                cx.notify();
            }
            success
        });
        if staged {
            self.cancel_edit(window, cx);
            self.error = None;
            cx.notify();
        }
    }

    pub(crate) fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.edits.inspector_editing {
            self.cancel_inspector_edit(cx);
            return;
        }
        if let Some((row, col)) = self.edits.editing.take() {
            if let Some(table) = &self.table {
                table.update(cx, |table, cx| {
                    table.delegate_mut().editing = None;
                    table.set_selected_cell(row, col + 1, cx);
                    cx.notify();
                });
                table.focus_handle(cx).focus(window, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn discard_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.edits.applying {
            return;
        }
        self.cancel_edit(window, cx);
        if let Some(table) = &self.table {
            table.update(cx, |table, cx| {
                let delegate = table.delegate_mut();
                if let Some(snapshot) = &delegate.edit_snapshot {
                    delegate.rows.truncate(snapshot.rows.len());
                }
                delegate.edits.clear();
                if self.edits.outcome_unknown {
                    table.delegate_mut().edit_snapshot = None;
                }
                cx.notify();
            });
        }
        self.error = if self.edits.outcome_unknown {
            Some("Reload the table to verify the previous commit before editing again.".into())
        } else {
            None
        };
        self.edits.outcome_unknown = false;
        cx.notify();
    }

    pub(crate) fn add_row(&mut self, duplicate: bool, cx: &mut Context<Self>) {
        if self.edits.applying
            || self.edits.outcome_unknown
            || self.edits.editing.is_some()
            || self.preview_load.target.is_some()
        {
            return;
        }
        let Some(table) = &self.table else {
            return;
        };
        table.update(cx, |table, cx| {
            let selection = table.selection();
            let delegate = table.delegate_mut();
            let new_row = if duplicate {
                let Some(row) = delegate.duplicate_selected_rows(selection) else {
                    return;
                };
                row
            } else {
                let Some(snapshot) = &delegate.edit_snapshot else {
                    return;
                };
                let values = vec![None; snapshot.columns.len()];
                delegate.rows.push(vec![None; snapshot.columns.len()]);
                delegate.edits.add_row(values);
                delegate.rows.len() - 1
            };
            if !delegate.columns.is_empty() {
                table.set_selected_cell(new_row, 1, cx);
                table.scroll_to_row(new_row, cx);
            }
            cx.notify();
        });
        self.error = None;
        cx.notify();
    }

    pub(crate) fn remove_row(&mut self, cx: &mut Context<Self>) {
        if self.edits.applying
            || self.edits.outcome_unknown
            || self.edits.editing.is_some()
            || self.preview_load.target.is_some()
        {
            return;
        }
        let Some(table) = &self.table else {
            return;
        };
        table.update(cx, |table, cx| {
            let selection = table.selection();
            if table.delegate_mut().delete_selected_rows(selection) {
                table.clear_selection(cx);
            }
            cx.notify();
        });
        self.error = None;
        cx.notify();
    }

    pub(crate) fn apply_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.edits.applying
            || self.edits.outcome_unknown
            || self.edits.editing.is_some()
            || self.preview_load.target.is_some()
        {
            return;
        }
        let Some(target) = self.target.clone() else {
            return;
        };
        let connection = match self.session.read(cx).edit_connection(
            target.database.connection_id(),
            target.database.tier(),
            target.database.name(),
            &target.schema,
            &target.name,
            self.preview_connection_id,
        ) {
            Ok(connection) => connection,
            Err(error) => {
                self.error = Some(error.into());
                cx.notify();
                return;
            }
        };

        let Some(table) = &self.table else {
            return;
        };
        let delegate = table.read(cx).delegate();
        let Some(snapshot) = delegate.edit_snapshot.clone() else {
            return;
        };
        let edits = delegate.edits.clone();
        if edits.is_empty() {
            return;
        }
        if let Some((row, col)) = edits.invalid_uuid(&snapshot) {
            self.error = Some(format!(
                "Row {} · {}: enter a valid UUID before applying.",
                row + 1,
                snapshot.columns[col].name
            ));
            cx.notify();
            return;
        }
        self.edits.applying = true;
        self.error = None;
        cx.notify();
        let table_name = format!(
            "{} / {} / {}",
            target.database.name(),
            target.schema,
            target.name
        );
        let started = Instant::now();
        let task = self.runtime.spawn(async move {
            let result = connection
                .apply_table_edits(&target.schema, &target.name, &snapshot, &edits)
                .await;
            (result, Instant::now())
        });
        cx.spawn_in(window, async move |this, cx| {
            let (result, finished) = task.await.unwrap_or_else(|error| {
                (Err(ApplyError::CommitUnknown(format!(
                    "Apply task failed: {error}. Reload the table before retrying."
                ))), Instant::now())
            });
            let _ = this.update_in(cx, |this, window, cx| {
                this.session.update(cx, |session, cx| session.record_request(RequestKind::Apply, started, finished, cx));
                this.edits.applying = false;
                match result {
                    Ok(()) => {
                        window.push_notification(
                            Notification::success(format!("Changes applied to {table_name}")),
                            cx,
                        );
                        if let Some(table) = &this.table {
                            table.update(cx, |table, cx| {
                                table.delegate_mut().edits.clear();
                                table.delegate_mut().edit_snapshot = None;
                                cx.notify();
                            });
                        }
                        this.error = Some(
                            "Changes applied. Select the table again to reload the preview.".into(),
                        );
                        if let Some(target) = this.target.clone()
                            && target.database.is_live()
                            && target.is_current(this.session.read(cx))
                        {
                            this.open_table(
                                target.database,
                                target.schema,
                                target.name,
                                window,
                                cx,
                            );
                        }
                    }
                    Err(ApplyError::Rejected(message)) => {
                        window.push_notification(
                            Notification::error(format!("Could not apply changes to {table_name}. See the table for details.")),
                            cx,
                        );
                        this.error = Some(message);
                    }
                    Err(ApplyError::CommitUnknown(message)) => {
                        window.push_notification(
                            Notification::warning(format!("The commit outcome for {table_name} is unknown. Reload and verify the table before retrying.")),
                            cx,
                        );
                        this.edits.outcome_unknown = true;
                        this.error = Some(message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
