use crate::ui::workspace::table::TableTab;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dock::{BasePanel, Panel, PanelEvent},
    input::{Input, InputState, Textarea, TextareaState},
    table::TableSelection,
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window,
    assets::IconName, div,
};

pub(crate) struct RowInspector {
    focus: FocusHandle,
    filter: Entity<InputState>,
    editor: Entity<TextareaState>,
    hide_nulls: bool,
    target: Option<WeakEntity<TableTab>>,
    target_id: Option<EntityId>,
    _target_subscription: Option<Subscription>,
    _filter_subscription: Subscription,
}

impl RowInspector {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter columns"));
        let editor = cx.new(|cx| TextareaState::new(window, cx).rows(4));
        let filter_subscription = cx.observe(&filter, |_, _, cx| cx.notify());
        Self {
            focus: cx.focus_handle(),
            filter,
            editor,
            hide_nulls: false,
            target: None,
            target_id: None,
            _target_subscription: None,
            _filter_subscription: filter_subscription,
        }
    }

    fn begin_edit(&mut self, row: usize, col: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(table) = self.target.as_ref().and_then(WeakEntity::upgrade) else {
            return;
        };
        let value = table.update(cx, |table, cx| table.begin_inspector_edit(row, col, cx));
        if let Some(value) = value {
            self.editor
                .update(cx, |editor, cx| editor.set_value(value, window, cx));
            self.editor.focus_handle(cx).focus(window, cx);
            cx.notify();
        }
    }

    fn finish_edit(&mut self, value: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(table) = self.target.as_ref().and_then(WeakEntity::upgrade) {
            table.update(cx, |table, cx| {
                if table.edits.inspector_editing {
                    table.stage_edit(value, window, cx);
                }
            });
        }
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(table) = self.target.as_ref().and_then(WeakEntity::upgrade) {
            table.update(cx, |table, cx| table.cancel_inspector_edit(cx));
        }
    }

    pub(crate) fn set_table(&mut self, table: Entity<TableTab>, cx: &mut Context<Self>) {
        let id = table.entity_id();
        if self.target_id == Some(id) {
            return;
        }
        self.target = Some(table.downgrade());
        self.target_id = Some(id);
        self._target_subscription = Some(cx.observe(&table, |_, _, cx| cx.notify()));
        cx.notify();
    }

    pub(crate) fn clear_table(&mut self, id: EntityId, cx: &mut Context<Self>) {
        if self.target_id == Some(id) {
            self.target = None;
            self.target_id = None;
            self._target_subscription = None;
            cx.notify();
        }
    }
}

impl EventEmitter<PanelEvent> for RowInspector {}
impl Focusable for RowInspector {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl BasePanel for RowInspector {
    fn panel_name(&self) -> &'static str {
        "RowInspector"
    }
    fn closable(&self, _: &App) -> bool {
        false
    }
    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        if !active {
            self.cancel_edit(cx);
        }
    }
}
impl Panel for RowInspector {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        "Row inspector"
    }
}

impl Render for RowInspector {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let filter = self.filter.read(cx).value().to_lowercase();
        let mut fields = Vec::new();
        let mut selected_row = None;
        let mut row_label = None;
        let mut editing = None;
        let tab = self.target.as_ref().and_then(WeakEntity::upgrade);
        if let Some(tab) = tab.as_ref()
            && let Some(table) = &tab.read(cx).table
        {
            let tab = tab.read(cx);
            editing = tab
                .edits
                .inspector_editing
                .then_some(tab.edits.editing)
                .flatten();
            let state = table.read(cx);
            let delegate = state.delegate();
            selected_row = tab
                .edits
                .editing
                .map(|(row, _)| row)
                .or_else(|| match state.selection() {
                    TableSelection::Cell(row, _) | TableSelection::Row(row) => Some(row),
                    _ => None,
                })
                .filter(|row| *row < delegate.rows.len());
            if let Some(row) = selected_row {
                row_label = Some(delegate.cell_label_at(row, 0));
                let session = tab.session.read(cx);
                let metadata = tab
                    .target
                    .as_ref()
                    .filter(|target| target.is_current(session))
                    .and_then(|_| session.columns())
                    .and_then(|columns| columns.get(&tab.tab_target.name));
                for (col, column) in delegate.columns.iter().enumerate() {
                    let name = column.name.to_string();
                    if !name.to_lowercase().contains(&filter) {
                        continue;
                    }
                    let value = delegate.value_at(row, col);
                    let default = delegate.is_default(row, col);
                    if self.hide_nulls && value.is_none() && !default {
                        continue;
                    }
                    let type_info = metadata
                        .and_then(|columns| columns.iter().find(|column| column.name == name))
                        .map(|column| (column.data_type.clone(), column.detail()));
                    let changed = delegate.edits.get(row, col).is_some();
                    let old = if changed {
                        delegate
                            .edit_snapshot
                            .as_ref()
                            .and_then(|snapshot| snapshot.rows.get(row))
                            .and_then(|original| original.originals.get(col))
                            .cloned()
                    } else {
                        None
                    };
                    let editable = !tab.edits.applying
                        && !tab.edits.outcome_unknown
                        && tab.preview_load.target.is_none()
                        && !delegate.edits.deleted.contains(&row)
                        && delegate
                            .edit_snapshot
                            .as_ref()
                            .and_then(|snapshot| snapshot.columns.get(col))
                            .is_some_and(|column| column.editable);
                    fields.push((
                        row,
                        col,
                        name,
                        type_info,
                        value.map(str::to_owned),
                        default,
                        old,
                        editable,
                    ));
                }
            }
        }
        let has_fields = !fields.is_empty();
        div()
            .capture_key_down(
                cx.listener(move |this, event: &gpui_kit::KeyDownEvent, _, cx| {
                    if editing.is_some() && event.keystroke.key == "escape" {
                        this.cancel_edit(cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(row_label.unwrap_or_else(|| "No row selected".to_owned())),
                    )
                    .child(
                        Checkbox::new("inspector-hide-nulls")
                            .xsmall()
                            .label("Hide NULLs")
                            .checked(self.hide_nulls)
                            .disabled(editing.is_some())
                            .on_change(cx.listener(|this, checked, _, cx| {
                                this.hide_nulls = *checked;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div().px_3().py_2().child(
                    Input::new(&self.filter)
                        .small()
                        .disabled(editing.is_some())
                        .aria_label("Filter columns"),
                ),
            )
            .child(
                div()
                    .id("row-inspector-fields")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_3()
                    .pb_3()
                    .when(selected_row.is_none(), |view| {
                        view.text_color(cx.theme().muted_foreground)
                            .child(if tab.is_some() {
                                "Select a row to inspect"
                            } else {
                                "Open a table and select a row to inspect"
                            })
                    })
                    .when(selected_row.is_some() && !has_fields, |view| {
                        view.text_color(cx.theme().muted_foreground)
                            .child("No matching columns")
                    })
                    .children(fields.into_iter().map(
                        |(row, col, name, type_info, value, default, old, editable)| {
                            let details = type_info.as_ref().map(|(_, details)| details.clone());
                            let editing_field = editing == Some((row, col));
                            let label = div()
                                .id(format!("inspector-column-{name}"))
                                .flex()
                                .items_center()
                                .gap_2()
                                .min_w_0()
                                .child(div().text_sm().truncate().child(name.clone()))
                                .when_some(type_info, |label, (type_name, _)| {
                                    label.child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .truncate()
                                            .child(type_name),
                                    )
                                })
                                .when_some(details, |label, details| {
                                    label.tooltip(move |_, cx| {
                                        cx.new(|_| Tooltip::new(details.clone())).into()
                                    })
                                })
                                .child(div().flex_1())
                                .when(editable && editing.is_none(), |label| {
                                    label.child(
                                        Button::new(format!("edit-inspector-field-{name}"))
                                            .xsmall()
                                            .ghost()
                                            .icon(IconName::Pencil)
                                            .accessibility_label(format!("Edit {name}"))
                                            .tooltip(format!("Edit {name}"))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.begin_edit(row, col, window, cx)
                                            })),
                                    )
                                });
                            let text = inspector_value(value.as_deref(), default);
                            let mut value_column = div().min_w_0().when(!editing_field, |view| {
                                view.child(
                                    div()
                                        .text_sm()
                                        .whitespace_normal()
                                        .when(value.is_none(), |value| {
                                            value.text_color(cx.theme().muted_foreground)
                                        })
                                        .child(text),
                                )
                            });
                            if editing_field {
                                value_column = value_column.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            Textarea::new(&self.editor)
                                                .small()
                                                .w_full()
                                                .aria_label(format!("Edit {name}")),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .gap_1()
                                                .child(
                                                    Button::new("inspector-stage")
                                                        .xsmall()
                                                        .primary()
                                                        .label("Stage")
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                let value = this
                                                                    .editor
                                                                    .read(cx)
                                                                    .value()
                                                                    .to_string();
                                                                this.finish_edit(
                                                                    Some(value),
                                                                    window,
                                                                    cx,
                                                                );
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    Button::new("inspector-null")
                                                        .xsmall()
                                                        .ghost()
                                                        .label("NULL")
                                                        .tooltip("Set SQL NULL")
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                this.finish_edit(None, window, cx)
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    Button::new("inspector-cancel")
                                                        .xsmall()
                                                        .ghost()
                                                        .label("Cancel")
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.cancel_edit(cx)
                                                        })),
                                                ),
                                        ),
                                );
                            }
                            if let Some(old) = old {
                                value_column = value_column.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().warning)
                                        .child(format!(
                                            "Was: {}",
                                            inspector_value(old.as_deref(), false)
                                        )),
                                );
                            }
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .py_2()
                                .border_b_1()
                                .border_color(cx.theme().border)
                                .min_w_0()
                                .child(label)
                                .child(value_column)
                        },
                    )),
            )
    }
}

fn inspector_value(value: Option<&str>, default: bool) -> String {
    if default {
        "DEFAULT".to_owned()
    } else {
        match value {
            None => "NULL".to_owned(),
            Some("") => "\"\"".to_owned(),
            Some(value) => value.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::workspace::table::inspector::inspector_value;

    #[test]
    fn displays_null_empty_default_and_multiline_values_distinctly() {
        assert_eq!(inspector_value(None, false), "NULL");
        assert_eq!(inspector_value(Some(""), false), "\"\"");
        assert_eq!(inspector_value(None, true), "DEFAULT");
        assert_eq!(inspector_value(Some("a\nb"), false), "a\nb");
    }
}
