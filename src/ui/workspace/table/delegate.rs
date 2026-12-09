use gpui_kit::component::{
    Icon, Sizable,
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    table::{Column, TableDelegate, TableEvent, TableSelection, TableState},
};
use gpui_kit::{
    App, Context, Entity, Focusable as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement as _, Pixels, SharedString, WeakEntity, Window, deferred, div, px,
};

use crate::database::table::{EditSnapshot, PreviewSort, StagedEdits, TablePreview};
use crate::ui::workspace::table::{TableTab, choice_options, preview_cell_display};
use gpui_kit::{
    InteractiveElement as _, StatefulInteractiveElement as _, Styled as _,
    component::ActiveTheme as _, prelude::FluentBuilder as _,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CellRange {
    pub(crate) anchor: (usize, usize),
    pub(crate) end: (usize, usize),
}

impl CellRange {
    pub(crate) fn contains(&self, row: usize, col: usize) -> bool {
        (self.anchor.0.min(self.end.0)..=self.anchor.0.max(self.end.0)).contains(&row)
            && (self.anchor.1.min(self.end.1)..=self.anchor.1.max(self.end.1)).contains(&col)
    }
}

pub(crate) struct WorkspaceTableDelegate {
    pub(crate) row_number_column: Column,
    pub(crate) columns: Vec<Column>,
    pub(crate) rows: Vec<Vec<Option<String>>>,
    pub(crate) selection: Option<CellRange>,
    pub(crate) selecting: bool,
    pub(crate) edit_snapshot: Option<EditSnapshot>,
    pub(crate) edits: StagedEdits,
    pub(crate) editor: Option<Entity<InputState>>,
    pub(crate) editing: Option<(usize, usize)>,
    pub(crate) sort_target: Option<WeakEntity<TableTab>>,
    pub(crate) sort: Option<PreviewSort>,
    pub(crate) row_offset: u64,
}

impl WorkspaceTableDelegate {
    pub(crate) fn new(
        preview: TablePreview,
        columns: Vec<Column>,
        row_number_width: Pixels,
    ) -> Self {
        let mut key = String::from("__preview_row_number");
        while columns.iter().any(|column| column.key.as_ref() == key) {
            key.push('_');
        }
        Self {
            row_number_column: Column::new(key, "#")
                .width(row_number_width)
                .fixed_left()
                .text_right()
                .resizable(false)
                .movable(false),
            columns,
            rows: preview.rows,
            selection: None,
            selecting: false,
            edit_snapshot: None,
            edits: StagedEdits::default(),
            editor: None,
            editing: None,
            sort_target: None,
            sort: None,
            row_offset: 0,
        }
    }

    pub(crate) fn begin_selection(&mut self, point: (usize, usize), extend: bool) {
        let anchor = if extend {
            self.selection.map_or(point, |range| range.anchor)
        } else {
            point
        };
        self.selection = Some(CellRange { anchor, end: point });
        self.selecting = true;
    }

    pub(crate) fn extend_selection(&mut self, point: (usize, usize)) -> bool {
        let Some(range) = &mut self.selection else {
            return false;
        };
        if range.end == point {
            return false;
        }
        range.end = point;
        true
    }

    pub(crate) fn selection_csv(&self, selection: TableSelection) -> Option<String> {
        let range = self.selected_range(selection)?;
        let first_row = range.anchor.0.min(range.end.0);
        let last_row = range.anchor.0.max(range.end.0);
        let first_col = range.anchor.1.min(range.end.1);
        let last_col = range.anchor.1.max(range.end.1);
        let mut csv = String::new();
        for row_ix in first_row..=last_row {
            if row_ix > first_row {
                csv.push('\n');
            }
            for col_ix in first_col..=last_col {
                if col_ix > first_col {
                    csv.push(',');
                }
                match self.edit_value_at(row_ix, col_ix - 1) {
                    Some(value) => append_csv_value(&mut csv, value),
                    None => csv.push_str("NULL"),
                }
            }
        }
        Some(csv)
    }

    pub(crate) fn selected_range(&self, selection: TableSelection) -> Option<CellRange> {
        let last_row = self.rows.len().checked_sub(1)?;
        let last_col = self.columns.len();
        if last_col == 0 {
            return None;
        }
        let range = match selection {
            TableSelection::Cell(row, col) if row <= last_row && (1..=last_col).contains(&col) => {
                self.selection
                    .filter(|range| range.end == (row, col))
                    .unwrap_or(CellRange {
                        anchor: (row, col),
                        end: (row, col),
                    })
            }
            TableSelection::Row(row) if row <= last_row => CellRange {
                anchor: (row, 1),
                end: (row, last_col),
            },
            TableSelection::Column(col) if (1..=last_col).contains(&col) => CellRange {
                anchor: (0, col),
                end: (last_row, col),
            },
            _ => return None,
        };
        let last_row = range.anchor.0.max(range.end.0);
        let first_col = range.anchor.1.min(range.end.1);
        let last_col = range.anchor.1.max(range.end.1);
        if last_row >= self.rows.len() || first_col == 0 || last_col > self.columns.len() {
            return None;
        }

        Some(range)
    }

    pub(crate) fn selected_rows(
        &self,
        selection: TableSelection,
    ) -> Option<std::ops::RangeInclusive<usize>> {
        match selection {
            TableSelection::Cell(..) => {
                let range = self.selected_range(selection)?;
                Some(range.anchor.0.min(range.end.0)..=range.anchor.0.max(range.end.0))
            }
            TableSelection::Row(row) if row < self.rows.len() => Some(row..=row),
            _ => None,
        }
    }

    pub(crate) fn duplicate_selected_rows(&mut self, selection: TableSelection) -> Option<usize> {
        let rows = self.selected_rows(selection)?;
        let snapshot = self.edit_snapshot.as_ref()?;
        let copies: Vec<_> = rows
            .filter(|row| !self.edits.deleted.contains(row))
            .map(|row| {
                snapshot
                    .columns
                    .iter()
                    .enumerate()
                    .map(|(col, column)| {
                        if !column.editable || column.has_default {
                            None
                        } else if row >= snapshot.rows.len() {
                            self.edits.inserted[row - snapshot.rows.len()][col].clone()
                        } else {
                            Some(self.edit_value_at(row, col).map(str::to_owned))
                        }
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        if copies.is_empty() {
            return None;
        }
        let first = self.rows.len();
        for values in copies {
            self.rows
                .push(values.iter().map(|value| value.clone().flatten()).collect());
            self.edits.add_row(values);
        }
        Some(first)
    }

    pub(crate) fn delete_selected_rows(&mut self, selection: TableSelection) -> bool {
        let Some(rows) = self.selected_rows(selection) else {
            return false;
        };
        let Some(snapshot) = &self.edit_snapshot else {
            return false;
        };
        let original_count = snapshot.rows.len();
        let mut removed_inserted = false;
        for row in rows.rev() {
            self.edits.remove_row(row, original_count);
            if row >= original_count {
                self.rows.remove(row);
                removed_inserted = true;
            }
        }
        removed_inserted
    }

    pub(crate) fn column_at(&self, col_ix: usize) -> &Column {
        match col_ix.checked_sub(1) {
            Some(ix) => &self.columns[ix],
            None => &self.row_number_column,
        }
    }

    pub(crate) fn value_at(&self, row: usize, col: usize) -> Option<&str> {
        if let Some(snapshot) = &self.edit_snapshot
            && row >= snapshot.rows.len()
            && let Some(Some(value)) = self
                .edits
                .inserted
                .get(row - snapshot.rows.len())
                .and_then(|values| values.get(col))
        {
            return value.as_deref();
        }
        match self.edits.get(row, col) {
            Some(value) => value.as_deref(),
            None => self.rows[row][col].as_deref(),
        }
    }

    /// Return the database input representation for editable original cells.
    pub(crate) fn edit_value_at(&self, row: usize, col: usize) -> Option<&str> {
        if let Some(snapshot) = &self.edit_snapshot
            && snapshot
                .columns
                .get(col)
                .is_some_and(|column| column.editable)
            && let Some(original) = snapshot
                .rows
                .get(row)
                .and_then(|row| row.originals.get(col))
        {
            return self.edits.get(row, col).unwrap_or(original).as_deref();
        }
        self.value_at(row, col)
    }

    pub(crate) fn is_default(&self, row: usize, col: usize) -> bool {
        self.edit_snapshot
            .as_ref()
            .and_then(|snapshot| row.checked_sub(snapshot.rows.len()))
            .and_then(|row| self.edits.inserted.get(row))
            .and_then(|values| values.get(col))
            .is_some_and(Option::is_none)
    }

    pub(crate) fn cell_text_at(&self, row_ix: usize, col_ix: usize) -> String {
        match col_ix.checked_sub(1) {
            None => (self.row_offset + row_ix as u64 + 1).to_string(),
            Some(ix) if self.is_default(row_ix, ix) => "DEFAULT".into(),
            Some(ix) => self.value_at(row_ix, ix).unwrap_or("NULL").to_owned(),
        }
    }

    fn is_inserted(&self, row: usize) -> bool {
        self.edit_snapshot
            .as_ref()
            .is_some_and(|snapshot| row >= snapshot.rows.len() && row < self.rows.len())
    }

    pub(crate) fn cell_label_at(&self, row_ix: usize, col_ix: usize) -> String {
        match col_ix.checked_sub(1) {
            None if self.edits.deleted.contains(&row_ix) => format!(
                "Row {} · staged for deletion",
                self.row_offset + row_ix as u64 + 1
            ),
            None if self.is_inserted(row_ix) => format!(
                "Row {} · staged for insertion",
                self.row_offset + row_ix as u64 + 1
            ),
            None => format!("Row {}", self.row_offset + row_ix as u64 + 1),
            Some(ix) if self.is_default(row_ix, ix) => "Database default".into(),
            Some(ix) => self.value_at(row_ix, ix).unwrap_or("SQL NULL").to_owned(),
        }
    }

    pub(crate) fn move_column_to(&mut self, col_ix: usize, to_ix: usize) {
        let (Some(col_ix), Some(to_ix)) = (col_ix.checked_sub(1), to_ix.checked_sub(1)) else {
            return;
        };
        if col_ix >= self.columns.len() || to_ix >= self.columns.len() {
            return;
        }
        let column = self.columns.remove(col_ix);
        self.columns.insert(to_ix, column);
        for row in &mut self.rows {
            let value = row.remove(col_ix);
            row.insert(to_ix, value);
        }
    }
}

pub(crate) fn review_value(value: &Option<String>) -> String {
    match value {
        None => "SQL NULL".into(),
        Some(value) => {
            let mut chars = value.chars();
            let prefix: String = chars.by_ref().take(160).collect();
            let suffix = if chars.next().is_some() { "…" } else { "" };
            format!("{:?}{suffix}", prefix)
        }
    }
}

pub(crate) fn accelerated_offset(current: Pixels, max: Pixels, delta: Pixels) -> Pixels {
    (current + delta * 4.).clamp(-max.max(px(0.)), px(0.))
}

pub(crate) fn append_csv_value(csv: &mut String, value: &str) {
    if value.is_empty() || value == "NULL" || value.contains([',', '"', '\r', '\n']) {
        csv.push('"');
        for ch in value.chars() {
            if ch == '"' {
                csv.push('"');
            }
            csv.push(ch);
        }
        csv.push('"');
    } else {
        csv.push_str(value);
    }
}

impl TableDelegate for WorkspaceTableDelegate {
    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let column = self.column_at(col_ix);
        let name = column.name.clone();
        let key = column.key.to_string();
        let target = self.sort_target.clone().filter(|_| col_ix > 0);
        let indicator = self
            .sort
            .as_ref()
            .filter(|sort| sort.column == key)
            .map(|sort| {
                if sort.descending {
                    gpui_kit::assets::IconName::ArrowDown
                } else {
                    gpui_kit::assets::IconName::ArrowUp
                }
            });
        div()
            .id(("workspace-sort", col_ix))
            .w_full()
            .flex()
            .items_center()
            .gap_1()
            .when(col_ix == 0, |header| header.justify_end())
            .child(div().min_w_0().truncate().child(name))
            .when_some(indicator, |header, icon| {
                header.child(div().flex_shrink_0().child(Icon::new(icon).xsmall()))
            })
            .when_some(target, |header, target| {
                header.on_click(move |_, window, cx| {
                    let target = target.clone();
                    let key = key.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = target.update(cx, |tab, cx| tab.sort_by_column(key, window, cx));
                    });
                    cx.stop_propagation();
                })
            })
    }

    fn columns_count(&self, _: &App) -> usize {
        self.columns.len() + 1
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        self.column_at(col_ix).clone()
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<SharedString> {
        Some(self.cell_label_at(row_ix, col_ix).into())
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
        self.cell_text_at(row_ix, col_ix)
    }

    fn move_column(
        &mut self,
        col_ix: usize,
        to_ix: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) {
        self.move_column_to(col_ix, to_ix);
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if col_ix == 0 {
            return div()
                .id(("workspace-table-row-number", row_ix))
                .w_full()
                .text_right()
                .text_color(cx.theme().muted_foreground)
                .when(self.is_inserted(row_ix), |row| {
                    row.border_l_2().border_color(cx.theme().success)
                })
                .when(self.edits.deleted.contains(&row_ix), |row| {
                    row.bg(cx.theme().muted)
                        .border_l_2()
                        .border_color(cx.theme().danger)
                })
                .on_click(cx.listener(move |table, _, _, cx| {
                    cx.stop_propagation();
                    if table.delegate().editing.is_none() {
                        table.set_selected_row(row_ix, cx);
                    }
                }))
                .child(self.cell_text_at(row_ix, col_ix))
                .into_any_element();
        }
        if self.editing == Some((row_ix, col_ix - 1))
            && let Some(editor) = &self.editor
        {
            let minimum_width = window.rem_size() * 12.;
            let editor_width = self.columns[col_ix - 1..]
                .iter()
                .take(2)
                .fold(px(0.), |width, column| width + column.width)
                .max(minimum_width);
            return div()
                .relative()
                .size_full()
                .child(deferred(
                    div()
                        .id(format!("workspace-table-editor-{row_ix}-{col_ix}"))
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(editor_width)
                        .overflow_hidden()
                        .bg(cx.theme().background)
                        .border_1()
                        .border_color(cx.theme().primary)
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            Input::new(editor)
                                .xsmall()
                                .appearance(false)
                                .bordered(false)
                                .w_full()
                                .bg(cx.theme().background)
                                .font_family("JetBrains Mono")
                                .text_xs()
                                .p_0()
                                .rounded_none()
                                .h_full()
                                .aria_label("Cell value")
                                .when_some(self.sort_target.clone(), |input, target| {
                                    let press_target = target.clone();
                                    input.suffix(
                                        div()
                                            .id("stage-null-hit-target")
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                move |_, window, cx| {
                                                    window.prevent_default();
                                                    cx.stop_propagation();
                                                    let _ = press_target.update(cx, |tab, cx| {
                                                        tab.stage_edit(None, window, cx);
                                                    });
                                                },
                                            )
                                            .child(
                                                Button::new("stage-null")
                                                    .xsmall()
                                                    .ghost()
                                                    .label("NULL")
                                                    .accessibility_label("Set cell to SQL NULL")
                                                    .tooltip("Set cell to SQL NULL")
                                                    .on_click(move |_, window, cx| {
                                                        cx.stop_propagation();
                                                        let _ = target.update(cx, |tab, cx| {
                                                            tab.stage_edit(None, window, cx);
                                                        });
                                                    }),
                                            ),
                                    )
                                }),
                        ),
                ))
                .into_any_element();
        }

        let value = self.value_at(row_ix, col_ix - 1);
        let default = self.is_default(row_ix, col_ix - 1);
        let options = self
            .edit_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.columns.get(col_ix - 1))
            .filter(|column| column.editable && !self.edits.deleted.contains(&row_ix))
            .and_then(|column| choice_options(column, value, default));
        let staged = self.edits.get(row_ix, col_ix - 1).is_some();
        let selected = self
            .selection
            .is_some_and(|range| range.contains(row_ix, col_ix));
        let text = if default {
            "DEFAULT".to_owned()
        } else {
            preview_cell_display(value).into_owned()
        };
        let content =
            if let (Some(options), Some(target)) = (options.clone(), self.sort_target.clone()) {
                let preview = cx.entity().downgrade();
                let preview_id = cx.entity().entity_id();
                let column_key = self.columns[col_ix - 1].key.to_string();
                Button::new(format!("boolean-{row_ix}-{column_key}"))
                    .xsmall()
                    .ghost()
                    .label(text)
                    .dropdown_caret(true)
                    .accessibility_label(format!(
                        "Set {} in row {}",
                        self.columns[col_ix - 1].name,
                        self.row_offset + row_ix as u64 + 1
                    ))
                    .dropdown_menu(move |mut menu, _, _| {
                        for (label, choice, checked) in options.iter().cloned() {
                            let target = target.clone();
                            menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(
                                move |_, _, cx| {
                                    let _ = target.update(cx, |tab, cx| {
                                        let valid = tab.table.as_ref().is_some_and(|table| {
                                            table.entity_id() == preview_id
                                                && table.read(cx).selected_cell()
                                                    == Some((row_ix, col_ix))
                                        });
                                        if valid {
                                            tab.stage_choice_at(
                                                row_ix,
                                                col_ix - 1,
                                                choice.as_deref(),
                                                cx,
                                            );
                                        }
                                    });
                                },
                            ));
                        }
                        menu
                    })
                    .on_open_change(move |open, _, cx| {
                        if *open {
                            let _ = preview.update(cx, |table, cx| {
                                table
                                    .delegate_mut()
                                    .begin_selection((row_ix, col_ix), false);
                                table.delegate_mut().selecting = false;
                                table.set_selected_cell(row_ix, col_ix, cx);
                                cx.notify();
                            });
                        }
                    })
                    .into_any_element()
            } else {
                div().child(text).into_any_element()
            };
        let padding = crate::ui::workspace::table::PREVIEW_TABLE_SIZE.table_cell_padding();
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .id(format!("workspace-table-cell-{row_ix}-{col_ix}"))
                    .absolute()
                    .left(-padding.left)
                    .right(-padding.right)
                    .top(-padding.top)
                    .bottom(-padding.bottom)
                    .px(padding.left)
                    .py(padding.top)
                    .min_w_0()
                    .truncate()
                    .when(self.is_inserted(row_ix), |cell| {
                        cell.bg(cx.theme().success.opacity(0.08))
                    })
                    .when(self.edits.deleted.contains(&row_ix), |cell| {
                        cell.bg(cx.theme().muted)
                            .text_color(cx.theme().muted_foreground)
                    })
                    .when(selected, |cell| cell.bg(cx.theme().table_active))
                    .when(staged, |cell| {
                        cell.border_b_1().border_color(cx.theme().warning)
                    })
                    .when(value.is_none(), |cell| {
                        cell.text_color(cx.theme().muted_foreground)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |table, event: &MouseDownEvent, window, cx| {
                            if table.delegate().editing.is_some() {
                                cx.emit(TableEvent::ClearSelection);
                            }
                            table
                                .delegate_mut()
                                .begin_selection((row_ix, col_ix), event.modifiers.shift);
                            table.set_selected_cell(row_ix, col_ix, cx);
                            table.focus_handle(cx).focus(window, cx);
                            if event.click_count == 2 && options.is_none() {
                                cx.emit(TableEvent::DoubleClickedCell(row_ix, col_ix));
                            }
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_move(cx.listener(move |table, event: &MouseMoveEvent, _, cx| {
                        let delegate = table.delegate_mut();
                        if event.dragging()
                            && delegate.selecting
                            && delegate.extend_selection((row_ix, col_ix))
                        {
                            table.set_selected_cell(row_ix, col_ix, cx);
                        }
                    }))
                    .child(content),
            )
            .into_any_element()
    }
}
