use crate::{
    database::table::EditValueKind,
    ui::workspace::table::{TableTab, choice_options},
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dock::{BasePanel, Panel, PanelEvent},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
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
    validation_error: Option<String>,
    _editor_subscription: Subscription,
    target: Option<WeakEntity<TableTab>>,
    target_id: Option<EntityId>,
    _target_subscription: Option<Subscription>,
    _filter_subscription: Subscription,
}

impl RowInspector {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter columns"));
        let editor = cx.new(|cx| TextareaState::new(window, cx).rows(4));
        let editor_subscription = cx.subscribe(&editor, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) && this.validation_error.take().is_some() {
                cx.notify();
            }
        });
        let filter_subscription = cx.observe(&filter, |_, _, cx| cx.notify());
        Self {
            focus: cx.focus_handle(),
            filter,
            editor,
            hide_nulls: false,
            validation_error: None,
            _editor_subscription: editor_subscription,
            target: None,
            target_id: None,
            _target_subscription: None,
            _filter_subscription: filter_subscription,
        }
    }

    fn preview_matches(&self, id: Option<EntityId>, cx: &App) -> bool {
        id.is_some()
            && self
                .target
                .as_ref()
                .and_then(WeakEntity::upgrade)
                .and_then(|tab| tab.read(cx).table.as_ref().map(Entity::entity_id))
                == id
    }

    fn begin_edit(&mut self, row: usize, col: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(table) = self.target.as_ref().and_then(WeakEntity::upgrade) else {
            return;
        };
        let value = table.update(cx, |table, cx| {
            let selected = table.table.as_ref().is_some_and(|state| matches!(state.read(cx).selection(), TableSelection::Cell(selected, _) | TableSelection::Row(selected) if selected == row));
            selected.then(|| table.begin_inspector_edit(row, col, cx)).flatten()
        });
        if let Some(value) = value {
            self.validation_error = None;
            self.editor
                .update(cx, |editor, cx| editor.set_value(value, window, cx));
            self.editor.focus_handle(cx).focus(window, cx);
            cx.notify();
        }
    }

    fn finish_edit(&mut self, value: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(table) = self.target.as_ref().and_then(WeakEntity::upgrade) else {
            return;
        };
        let field = {
            let tab = table.read(cx);
            tab.edits.editing.and_then(|(_, col)| {
                let state = tab.table.as_ref()?.read(cx);
                let column = state.delegate().edit_snapshot.as_ref()?.columns.get(col)?;
                Some((column.kind, column.nullable))
            })
        };
        let Some((kind, nullable)) = field else {
            return;
        };
        if let Err(message) = validate_inspector_value(kind, nullable, value.as_deref()) {
            self.validation_error = Some(message.into());
            cx.notify();
            return;
        }
        self.validation_error = None;
        table.update(cx, |table, cx| {
            if table.edits.inspector_editing {
                table.stage_edit(value, window, cx);
            }
        });
    }

    fn stage_choice(
        &mut self,
        row: usize,
        col: usize,
        value: Option<&str>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(table) = self.target.as_ref().and_then(WeakEntity::upgrade) else {
            return;
        };
        table.update(cx, |table, cx| table.stage_choice_at(row, col, value, cx));
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.validation_error = None;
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
        let mut preview_id = None;
        let tab = self.target.as_ref().and_then(WeakEntity::upgrade);
        if let Some(tab) = tab.as_ref()
            && let Some(table) = &tab.read(cx).table
        {
            let tab = tab.read(cx);
            preview_id = Some(table.entity_id());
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
                    let column_edit = delegate
                        .edit_snapshot
                        .as_ref()
                        .and_then(|snapshot| snapshot.columns.get(col));
                    let kind = column_edit.map_or(EditValueKind::Other, |column| column.kind);
                    let nullable = column_edit.is_some_and(|column| column.nullable);
                    let options =
                        column_edit.and_then(|column| choice_options(column, value, default));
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
                        kind,
                        nullable,
                        options,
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
                        |(
                            row,
                            col,
                            name,
                            type_info,
                            value,
                            default,
                            old,
                            editable,
                            _kind,
                            nullable,
                            options,
                        )| {
                            let details = type_info.as_ref().map(|(_, details)| details.clone());
                            let editing_field = editing == Some((row, col));
                            let source_id = self.target_id;
                            let source_preview = preview_id;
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
                                .when(
                                    editable && editing.is_none() && options.is_none(),
                                    |label| {
                                        label.child(
                                            Button::new(format!("edit-inspector-field-{name}"))
                                                .xsmall()
                                                .ghost()
                                                .icon(IconName::Pencil)
                                                .accessibility_label(format!("Edit {name}"))
                                                .tooltip(format!("Edit {name}"))
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        if this.target_id == source_id
                                                            && this
                                                                .preview_matches(source_preview, cx)
                                                        {
                                                            this.begin_edit(row, col, window, cx);
                                                        }
                                                    },
                                                )),
                                        )
                                    },
                                );
                            let text = inspector_value(value.as_deref(), default);
                            let mut value_column = div().min_w_0();
                            if let Some(options) = options.filter(|_| editable && editing.is_none())
                            {
                                let panel = cx.entity().downgrade();
                                let target_id = self.target_id;
                                value_column = value_column.child(
                                    Button::new(format!("inspector-boolean-{name}"))
                                        .small()
                                        .outline()
                                        .label(text.clone())
                                        .dropdown_caret(true)
                                        .accessibility_label(format!("Set {name}"))
                                        .dropdown_menu(move |mut menu, _, _| {
                                            for (label, choice, checked) in options.iter().cloned()
                                            {
                                                let panel = panel.clone();
                                                menu = menu.item(
                                                    PopupMenuItem::new(label)
                                                        .checked(checked)
                                                        .on_click(move |_, window, cx| {
                                                            let _ =
                                                                panel.update(cx, |panel, cx| {
                                                                    if panel.target_id == target_id
                                                                        && panel.preview_matches(
                                                                            source_preview,
                                                                            cx,
                                                                        )
                                                                    {
                                                                        panel.stage_choice(
                                                                            row,
                                                                            col,
                                                                            choice.as_deref(),
                                                                            window,
                                                                            cx,
                                                                        );
                                                                    }
                                                                });
                                                        }),
                                                );
                                            }
                                            menu
                                        }),
                                );
                            } else if !editing_field {
                                value_column = value_column.child(
                                    div()
                                        .text_sm()
                                        .whitespace_normal()
                                        .when(value.is_none(), |value| {
                                            value.text_color(cx.theme().muted_foreground)
                                        })
                                        .child(text),
                                );
                            }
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
                                                        .disabled(!nullable)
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
                            if editing_field && let Some(error) = &self.validation_error {
                                value_column = value_column.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().danger)
                                        .child(error.clone()),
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

fn validate_inspector_value(
    kind: EditValueKind,
    nullable: bool,
    value: Option<&str>,
) -> Result<(), &'static str> {
    match value {
        None if !nullable => Err("This column does not allow NULL."),
        Some(value) if kind == EditValueKind::Uuid && uuid::Uuid::parse_str(value).is_err() => {
            Err("Enter a valid UUID.")
        }
        _ => Ok(()),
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
    use crate::database::table::EditValueKind;
    use crate::ui::workspace::table::inspector::{inspector_value, validate_inspector_value};

    #[test]
    fn validates_uuid_and_nullable_values_before_staging() {
        assert!(
            validate_inspector_value(
                EditValueKind::Uuid,
                false,
                Some("550e8400-e29b-41d4-a716-446655440000")
            )
            .is_ok()
        );
        assert_eq!(
            validate_inspector_value(EditValueKind::Uuid, true, Some("not-a-uuid")),
            Err("Enter a valid UUID.")
        );
        assert_eq!(
            validate_inspector_value(EditValueKind::Uuid, true, Some("")),
            Err("Enter a valid UUID.")
        );
        assert!(validate_inspector_value(EditValueKind::Uuid, true, None).is_ok());
        assert_eq!(
            validate_inspector_value(EditValueKind::Boolean, false, None),
            Err("This column does not allow NULL.")
        );
        assert!(validate_inspector_value(EditValueKind::Other, false, Some("")).is_ok());
    }

    #[test]
    fn displays_null_empty_default_and_multiline_values_distinctly() {
        assert_eq!(inspector_value(None, false), "NULL");
        assert_eq!(inspector_value(Some(""), false), "\"\"");
        assert_eq!(inspector_value(None, true), "DEFAULT");
        assert_eq!(inspector_value(Some("a\nb"), false), "a\nb");
    }
}
