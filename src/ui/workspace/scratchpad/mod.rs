use std::{cell::RefCell, ops::Range, rc::Rc, time::Instant};

use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyBinding, MouseButton, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, actions,
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        dock::{BasePanel, DockArea, Panel, PanelEvent, PanelId, TabGroup},
        input::{
            Editor, EditorState, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
            highlight_characters,
        },
        resizable::{ResizableState, resizable_panel, v_resizable},
        table::TableState,
        tooltip::Tooltip,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use tokio::runtime::Handle;

use crate::database::query::QueryOutput;
use crate::session::{ConnectionTier, RequestKind, Session};
use crate::ui::workspace::table::{columns_for_preview, table_height, workspace_data_table};

use crate::ui::workspace::table::WorkspaceTableDelegate;
use autocomplete::{SqlCompletionCatalog, SqlCompletionProvider};

mod autocomplete;
mod statement;

actions!(
    scratchpad,
    [RunSql, RunAllSql, CancelSql, ShowSqlCompletions]
);

#[derive(Clone, Copy)]
enum RunMode {
    Statement,
    All,
}

pub(crate) fn init_scratchpad(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-enter", RunSql, Some("SqlScratchpad")),
        KeyBinding::new("ctrl-.", CancelSql, Some("SqlScratchpad")),
        KeyBinding::new("cmd-.", CancelSql, Some("SqlScratchpad")),
        KeyBinding::new("ctrl-shift-enter", RunAllSql, Some("SqlScratchpad")),
        KeyBinding::new("ctrl-space", ShowSqlCompletions, Some("SqlScratchpad")),
    ]);
}

pub(crate) struct SqlScratchpad {
    tab_number: u64,

    dock_area: WeakEntity<DockArea>,
    show_separator: bool,
    _tab_group_subscription: Option<Subscription>,
    editor: Entity<EditorState>,
    statement_decoration: RangeDecorationCollection,
    highlighted_document: String,
    highlighted_statement: Option<Range<usize>>,
    split: Entity<ResizableState>,
    explorer: Entity<Session>,
    runtime: Handle,
    running: bool,
    cancelling: bool,
    cancel_sender: Option<tokio::sync::watch::Sender<bool>>,
    result_scope: Option<String>,
    result_run: Option<&'static str>,
    result: Option<QueryOutput>,
    result_error: Option<String>,
    run_error: Option<String>,
    selected_statement: usize,
    table: Option<Entity<TableState<WorkspaceTableDelegate>>>,
    _explorer_subscription: Subscription,
    _editor_subscription: Subscription,
}

impl SqlScratchpad {
    pub fn new(
        tab_number: u64,
        runtime: Handle,
        explorer: Entity<Session>,
        dock_area: Entity<DockArea>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let completion_catalog = Rc::new(RefCell::new(SqlCompletionCatalog::from_explorer(
            explorer.read(cx),
        )));
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
                .placeholder("Enter SQL to run on the selected database…");
            let lsp = state.lsp_mut();
            lsp.completion_provider = Some(Rc::new(SqlCompletionProvider::new(
                completion_catalog.clone(),
            )));
            lsp.set_completion_highlighter(Rc::new(highlight_characters));
            state
        });
        let statement_decoration = editor.update(cx, |editor, cx| {
            editor.create_range_decorations_collection(Vec::new(), cx)
        });
        let catalog = completion_catalog.clone();
        let explorer_subscription = cx.observe(&explorer, move |_, state, cx| {
            *catalog.borrow_mut() = SqlCompletionCatalog::from_explorer(state.read(cx));
            cx.notify();
        });
        let editor_subscription = cx.observe(&editor, |this, _, cx| {
            this.update_statement_highlight(cx);
            cx.notify();
        });
        Self {
            tab_number,

            dock_area: dock_area.downgrade(),
            show_separator: false,
            _tab_group_subscription: None,
            editor,
            statement_decoration,
            highlighted_document: String::new(),
            highlighted_statement: None,
            split: cx.new(|_| ResizableState::default()),
            explorer,
            runtime,
            running: false,
            cancelling: false,
            cancel_sender: None,
            result_scope: None,
            result_run: None,
            result: None,
            result_error: None,
            run_error: None,
            selected_statement: 0,
            table: None,
            _explorer_subscription: explorer_subscription,
            _editor_subscription: editor_subscription,
        }
    }

    fn update_statement_highlight(&mut self, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let document = editor.value();
        let cursor = editor.cursor();
        let selection = editor.selected_range();

        if self.highlighted_document != document.as_ref() {
            self.highlighted_document = document.to_string();
            self.highlighted_statement = None;
        }
        let range = if selection.is_empty() {
            if !self.highlighted_statement.as_ref().is_some_and(|range| {
                range.contains(&cursor) || (cursor == document.len() && cursor == range.end)
            }) {
                self.highlighted_statement =
                    statement::statement_at(&document, cursor).ok().flatten();
            }
            self.highlighted_statement.as_ref().and_then(|range| {
                let text = document.get(range.clone())?;
                let start = range.start + text.len() - text.trim_start().len();
                let end = range.start + text.trim_end().len();
                (start < end).then_some(start..end)
            })
        } else {
            None
        };
        let ranges: Vec<_> = range.into_iter().collect();
        if self.statement_decoration.get_ranges(cx) != ranges {
            self.statement_decoration.set(
                ranges
                    .into_iter()
                    .map(|range| RangeDecoration::new(range).with_style(RangeDecorationStyle::Fill))
                    .collect(),
                cx,
            );
        }
    }

    fn select_statement(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_statement = ix;
        self.table = self
            .result
            .as_ref()
            .and_then(|output| output.statements.get(ix))
            .and_then(|statement| statement.table.as_ref())
            .map(|preview| {
                let mut columns = columns_for_preview(preview, window, cx);
                for (ix, column) in columns.iter_mut().enumerate() {
                    column.key = format!("sql-result-column-{ix}").into();
                }
                let delegate =
                    WorkspaceTableDelegate::new(preview.clone(), columns, window.rem_size() * 3.5);
                cx.new(|cx| {
                    TableState::new(delegate, window, cx)
                        .cell_selectable(true)
                        .row_header(false)
                        .row_selectable(false)
                        .col_selectable(false)
                        .col_movable(false)
                })
            });
        cx.notify();
    }

    fn run(&mut self, mode: RunMode, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.explorer.read(cx);
        let editor = self.editor.read(cx);
        let document = editor.value();
        if self.running || document.trim().is_empty() {
            return;
        }
        let Some(connection) = state.query_connection() else {
            return;
        };
        let Some(scope) = execution_scope(state) else {
            return;
        };
        let schema = state.schema().to_owned();
        let (sql, result_run) = match mode {
            RunMode::All => (document.to_string(), "All statements"),
            RunMode::Statement => {
                let selection = editor.selected_range();
                let result_run = if selection.is_empty() {
                    "Statement"
                } else {
                    "Selection"
                };
                let range = match statement::statement_or_selection(
                    &document,
                    selection,
                    editor.cursor(),
                ) {
                    Ok(Some(range)) => range,
                    Ok(None) => {
                        self.run_error = Some("No statement at the cursor.".into());
                        cx.notify();
                        return;
                    }
                    Err(error) => {
                        self.run_error = Some(error.into());
                        cx.notify();
                        return;
                    }
                };
                (document[range].to_owned(), result_run)
            }
        };
        self.running = true;
        self.cancelling = false;
        let (cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
        self.cancel_sender = Some(cancel_sender);
        self.run_error = None;
        cx.notify();
        let started = Instant::now();
        let task = self.runtime.spawn(async move {
            let result = connection
                .execute_sql_cancellable(schema, sql, cancel_receiver)
                .await;
            (result, Instant::now())
        });
        cx.spawn_in(window, async move |this, cx| {
            let (result, finished) = task.await.unwrap_or_else(|error| {
                (Err(format!("Query task failed: {error}")), Instant::now())
            });
            let _ = this.update_in(cx, |this, window, cx| {
                this.explorer.update(cx, |session, cx| {
                    session.record_request(RequestKind::Sql, started, finished, cx)
                });
                this.running = false;
                this.cancelling = false;
                this.cancel_sender = None;
                this.result_scope = Some(scope);
                this.result_run = Some(result_run);
                match result {
                    Ok(result) => {
                        this.result_error = None;
                        this.result = Some(result);
                        this.select_statement(0, window, cx);
                    }
                    Err(error) => {
                        this.result = None;
                        this.table = None;
                        this.result_error = Some(format!("Query failed: {error}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
    fn cancel_query(&mut self, cx: &mut Context<Self>) {
        if self.running
            && !self.cancelling
            && let Some(sender) = &self.cancel_sender
        {
            let _ = sender.send(true);
            self.cancelling = true;
            cx.notify();
        }
    }
}

fn execution_scope(state: &Session) -> Option<String> {
    let name = state.active_connection_name()?;
    let tier = state.active_connection_tier()?;
    let id = state.active_connection_id()?;
    let connection = if state
        .profiles()
        .iter()
        .filter(|profile| profile.name() == name)
        .count()
        > 1
    {
        format!("{name} ({id})")
    } else {
        name.to_owned()
    };
    let schema = if state.schema().is_empty() {
        "default search path"
    } else {
        state.schema()
    };
    Some(format!(
        "{connection} · {} / {} / {schema}",
        tier.label(),
        state.database()
    ))
}

impl EventEmitter<PanelEvent> for SqlScratchpad {}
impl Focusable for SqlScratchpad {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.read(cx).focus_handle(cx)
    }
}
impl BasePanel for SqlScratchpad {
    fn panel_name(&self) -> &'static str {
        // Stable dock identity; the Rust view was renamed without changing persisted layouts.
        "SqlConsole"
    }
    fn closable(&self, _: &App) -> bool {
        true
    }

    fn on_added_to(&mut self, group: WeakEntity<TabGroup>, _: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = group.upgrade() else {
            return;
        };
        let panel_id = PanelId::from(cx.entity().entity_id());
        self._tab_group_subscription = Some(cx.observe(&group, move |this, group, cx| {
            let group = group.read(cx);
            let show = group
                .panels()
                .iter()
                .position(|panel| panel.panel_id(cx) == panel_id)
                .is_some_and(|ix| ix > 0 && ix != group.active_ix() && ix - 1 != group.active_ix());
            if this.show_separator != show {
                this.show_separator = show;
                cx.notify();
            }
        }));
    }

    fn set_active(&mut self, _: bool, _: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
    }
}
impl Panel for SqlScratchpad {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = format!("SQL scratchpad {}", self.tab_number);
        let area = self.dock_area.clone();
        let panel = cx.entity();
        let separator = self.show_separator;
        let middle_click_area = area.clone();
        let middle_click_panel = panel.clone();
        div()
            .mx(px(-12.))
            .px(px(12.))
            .h_full()
            .relative()
            .when(separator, |tab| {
                tab.child(
                    div()
                        .absolute()
                        .left_1()
                        .top_2()
                        .bottom_2()
                        .w(px(1.))
                        .bg(cx.theme().border),
                )
            })
            .flex()
            .gap_2()
            .items_center()
            .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                cx.stop_propagation();
                let _ = middle_click_area.update(cx, |area, cx| {
                    area.remove_panel(middle_click_panel.clone(), window, cx)
                });
            })
            .child(IconName::Terminal)
            .child(name.clone())
            .child(
                Button::new(("close-sql-scratchpad", panel.entity_id()))
                    .icon(IconName::Close)
                    .ghost()
                    .xsmall()
                    .accessibility_label(format!("Close {name}"))
                    .m_0()
                    .p_0()
                    .tooltip(format!("Close {name}"))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let _ = area
                            .update(cx, |area, cx| area.remove_panel(panel.clone(), window, cx));
                    }),
            )
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}
impl Render for SqlScratchpad {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.explorer.read(cx);
        let has_selection = !self.editor.read(cx).selected_range().is_empty();
        let production = state.active_connection_tier() == Some(ConnectionTier::Production);
        let disabled = self.running
            || state.query_connection().is_none()
            || self.editor.read(cx).value().trim().is_empty();
        let target = execution_scope(state).unwrap_or_else(|| "No connection selected".to_owned());
        let status = if self.running {
            "Running SQL…"
        } else if production {
            "SQL execution is unavailable on Production"
        } else if state.loading() {
            "Waiting for connection selection…"
        } else if state.active_connection_tier().is_none() {
            "Connect to a database to run SQL"
        } else {
            ""
        };
        let show_status = production || state.loading() || state.active_connection_tier().is_none();
        let min_height = window.rem_size() * 8.;
        let count = self
            .result
            .as_ref()
            .map_or(0, |result| result.statements.len());
        let statement = self
            .result
            .as_ref()
            .and_then(|result| result.statements.get(self.selected_statement));
        let row_count = statement
            .and_then(|statement| statement.table.as_ref())
            .map_or(0, |table| table.rows.len());
        let summary =
            statement.map(
                |statement| match (statement.table.as_ref(), statement.rows_affected) {
                    (Some(table), Some(total)) if table.rows.len() as u64 == total => {
                        let count = table.rows.len();
                        format!("{count} {}", if count == 1 { "row" } else { "rows" })
                    }
                    (Some(table), Some(total)) => {
                        format!("{} shown · {total} returned or affected", table.rows.len())
                    }
                    (Some(table), None) => {
                        format!("{} shown · statement incomplete", table.rows.len())
                    }
                    (None, Some(total)) => format!("{total} rows returned or affected"),
                    (None, None) => "Statement incomplete".into(),
                },
            );
        let error = self.result_error.as_ref().or_else(|| {
            self.result
                .as_ref()
                .and_then(|result| result.error.as_ref())
        });
        let truncated = self.result.as_ref().is_some_and(|result| result.truncated);
        let empty = if self.running {
            "Running SQL…"
        } else if self.result.is_none() && error.is_none() {
            "Run SQL to see results"
        } else if count == 0 && error.is_none() {
            "No statement was executed"
        } else if self.table.is_none() {
            "No rows to display"
        } else {
            ""
        };
        div().key_context("SqlScratchpad")
            .capture_key_down(cx.listener(|this, event: &gpui_kit::KeyDownEvent, _, cx| {
                let modifiers = event.keystroke.modifiers;
                if this.running && event.keystroke.key == "."
                    && (modifiers.control || modifiers.platform) && !modifiers.shift && !modifiers.alt {
                    this.cancel_query(cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &RunSql, window, cx| this.run(RunMode::Statement, window, cx)))
            .on_action(cx.listener(|this, _: &RunAllSql, window, cx| this.run(RunMode::All, window, cx)))
            .on_action(cx.listener(|this, _: &CancelSql, _, cx| this.cancel_query(cx)))
            .on_action(cx.listener(|this, _: &ShowSqlCompletions, window, cx| {
                this.editor
                    .update(cx, |editor, cx| editor.show_completions(window, cx));
            }))
            .size_full().min_h_0().min_w_0().bg(cx.theme().background).text_color(cx.theme().foreground)
            .child(v_resizable("sql-scratchpad-split").with_state(&self.split)
                .child(resizable_panel().size_range(min_height..gpui_kit::Pixels::MAX).child(
                    div().size_full().flex().flex_col().min_h_0().min_w_0()
                        .child(div().flex().items_center().gap_3().px_3().py_2().min_w_0()
                            .child(Button::new("run-sql").small().success().icon(IconName::Play)
                                .accessibility_label(if has_selection { "Run selection" } else { "Run statement" })
                                .tooltip("Run selection or statement at cursor (Ctrl+Enter)")
                                .disabled(disabled).on_click(cx.listener(|this, _, window, cx| this.run(RunMode::Statement, window, cx))))
                            .child(Button::new("run-all-sql").small().ghost().icon(IconName::ListStart)
                                .accessibility_label("Run all statements")
                                .tooltip("Run all statements in order (Ctrl+Shift+Enter)")
                                .disabled(disabled).on_click(cx.listener(|this, _, window, cx| this.run(RunMode::All, window, cx))))
                            .child(Button::new("cancel-sql").small().danger().icon(IconName::Square)
                                .accessibility_label("Cancel running query")
                                .tooltip("Cancel running query (Ctrl+.)")
                                .disabled(!self.running || self.cancelling)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_query(cx))))
                            .child(div().flex_1())
                            .when(self.running, |bar| bar.child(div().text_xs().text_color(cx.theme().muted_foreground).child(if self.cancelling { "Cancelling SQL…" } else { "Running SQL…" })))
                            .when_some(self.run_error.as_ref(), |bar, error| bar.child(div().min_w_0().text_xs()
                                .text_color(cx.theme().danger).truncate().child(error.clone())))
                            .child(div().min_w_0().text_xs().text_color(cx.theme().muted_foreground).truncate().child(target)))
                        .when(show_status, |panel| panel.child(div().px_3().pb_2().text_xs().text_color(cx.theme().muted_foreground).child(status)))
                        .child(div().flex_1().min_h_0().min_w_0().child(Editor::new(&self.editor)
                            .appearance(false).bordered(false).rounded_none().h_full()
                            .font_family("JetBrains Mono").aria_label("SQL query")))
                ))
                .child(resizable_panel().size_range(min_height..gpui_kit::Pixels::MAX).child(
                    div().size_full().flex().flex_col().min_h_0().min_w_0()
                        .child(div().px_3().py_2().text_sm()
                            .child(div().flex().items_center().min_h_6().gap_2().child("Results")
                                .when(self.running && (self.result.is_some() || self.result_error.is_some()), |bar| bar.child(div().text_xs().text_color(cx.theme().muted_foreground).child("Updating…")))
                                .when_some(self.result_run, |bar, run| bar.child(div().text_xs().text_color(cx.theme().muted_foreground).child(run)))
                                .when_some(summary, |bar, summary| bar.child(div().text_xs().text_color(cx.theme().muted_foreground).child(summary)))
                                .when(truncated, |bar| bar.child(div().id("result-truncated").text_xs().text_color(cx.theme().warning)
                                    .tooltip(|_, cx| cx.new(|_| Tooltip::new("Display limits: 500 rows, 256 KiB total, 2 KiB per value, 512 columns, or 500 statements. SQL execution is not limited.")).into())
                                    .child("Display limited")))
                                .child(div().flex_1().min_w_0().text_xs().text_color(cx.theme().muted_foreground).truncate()
                                    .when_some(self.result_scope.as_ref(), |scope_label, scope| scope_label.child(format!("Executed on {scope}"))))
                                .when(count > 1, |bar| bar
                                    .child(Button::new("previous-result").small().ghost().icon(IconName::ChevronLeft).accessibility_label("Previous statement result").tooltip("Previous statement result").disabled(self.selected_statement == 0).on_click(cx.listener(|this, _, window, cx| this.select_statement(this.selected_statement.saturating_sub(1), window, cx))))
                                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child(format!("Statement {} of {count}", self.selected_statement + 1)))
                                    .child(Button::new("next-result").small().ghost().icon(IconName::ChevronRight).accessibility_label("Next statement result").tooltip("Next statement result").disabled(self.selected_statement + 1 >= count).on_click(cx.listener(|this, _, window, cx| this.select_statement(this.selected_statement + 1, window, cx))))))
                            .when_some(error, |bar, error| bar.child(div().text_color(cx.theme().danger).child(format!("{error} Earlier statements may already have committed.")))))
                        .when(self.table.is_none(), |panel| panel.child(div().flex_1().flex().items_center().justify_center().px_3().py_2().text_sm().text_color(cx.theme().muted_foreground).child(empty)))
                        .when_some(self.table.clone(), |panel, table| panel.child(
                            div().flex_1().flex().flex_col().min_h_0().min_w_0().child(
                            div().w_full().h(table_height(row_count)).max_h_full().min_h_0().min_w_0().font_family("JetBrains Mono").text_xs().key_context("WorkspaceTable")
                                .on_action({
                                    let table = table.clone();
                                    move |_: &super::CopySelection, _, cx| {
                                        let state = table.read(cx);
                                        if let Some(csv) = state.delegate().selection_csv(state.selection()) {
                                            cx.write_to_clipboard(ClipboardItem::new_string(csv));
                                        }
                                    }
                                })
                                .child(workspace_data_table(&table, "SQL results")))
                        ))
                )))
    }
}
