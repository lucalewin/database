use gpui_kit::component::{
    WindowExt as _,
    notification::Notification,
    table::{TableEvent, TableSelection, TableState},
};
use gpui_kit::{AppContext as _, Context, Window};
use std::time::Instant;
use tokio::task::AbortHandle;

use crate::database::table::{
    PREVIEW_PAGE_SIZE, PreviewRequest, PreviewSort, PreviewTimeFilter, RecentPeriod,
};
use crate::session::RequestKind;
use crate::ui::explorer::DatabaseTarget;
use crate::ui::workspace::TableTarget;
use crate::ui::workspace::table::{
    CellRange, TableTab, WorkspaceTableDelegate, columns_for_preview, remap_selection,
};

#[derive(Default)]
pub(crate) struct PreviewLoad {
    pub(crate) target: Option<TableTarget>,
    pub(crate) revision: u64,
    pub(crate) pending: Option<AbortHandle>,
}

impl PreviewLoad {
    fn cancel(&mut self) {
        self.target = None;
        self.revision = self.revision.wrapping_add(1);
        if let Some(task) = self.pending.take() {
            task.abort();
        }
    }
}

impl TableTab {
    pub(crate) fn loading_table(&self) -> Option<String> {
        self.preview_load.target.as_ref().map(|target| {
            format!(
                "{} / {} / {}",
                target.database.name(),
                target.schema,
                target.name
            )
        })
    }

    pub(crate) fn open_table(
        &mut self,
        database: DatabaseTarget,
        schema: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.load_table(database, schema, name, self.request.clone(), window, cx);
    }

    pub(crate) fn sort_by_column(
        &mut self,
        column: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_pending(cx) || self.preview_load.target.is_some() {
            return;
        }
        let descending = self
            .request
            .sort
            .as_ref()
            .is_some_and(|sort| sort.column == column && !sort.descending);
        let request = PreviewRequest {
            sort: Some(PreviewSort { column, descending }),
            offset: 0,
            last_page: false,
            cursor: None,
            time_filter: self.request.time_filter.clone(),
        };
        let target = self.tab_target.clone();
        self.load_table(
            target.database,
            target.schema,
            target.name,
            request,
            window,
            cx,
        );
    }

    pub(crate) fn set_recent_filter(
        &mut self,
        period: Option<RecentPeriod>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_pending(cx) || self.preview_load.target.is_some() {
            return;
        }
        let dimension = self
            .session
            .read(cx)
            .time_dimension(
                self.tab_target.database.name(),
                &self.tab_target.schema,
                &self.tab_target.name,
            )
            .cloned();
        let filter = match period {
            Some(period) => {
                let Some(dimension) =
                    dimension.filter(|dimension| dimension.supports_recent_filter)
                else {
                    return;
                };
                Some(PreviewTimeFilter {
                    column: dimension.column,
                    period,
                    end_millis: None,
                })
            }
            None => None,
        };
        let mut request = self.request.clone();
        request.time_filter = filter;
        request.offset = 0;
        request.last_page = false;
        request.cursor = None;
        let target = self.tab_target.clone();
        self.load_table(
            target.database,
            target.schema,
            target.name,
            request,
            window,
            cx,
        );
    }

    pub(crate) fn refresh_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(filter) = &self.request.time_filter {
            self.set_recent_filter(Some(filter.period), window, cx);
        } else {
            let target = self.tab_target.clone();
            self.open_table(target.database, target.schema, target.name, window, cx);
        }
    }

    pub(crate) fn change_page(&mut self, next: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_pending(cx) || self.preview_load.target.is_some() {
            return;
        }
        let mut request = self.request.clone();
        request.offset = if next {
            request.offset.saturating_add(PREVIEW_PAGE_SIZE as u64)
        } else {
            request.offset.saturating_sub(PREVIEW_PAGE_SIZE as u64)
        };
        request.cursor = self.page_cursors.get(&request.offset).cloned();
        let target = self.tab_target.clone();
        self.load_table(
            target.database,
            target.schema,
            target.name,
            request,
            window,
            cx,
        );
    }

    pub(crate) fn edge_page(&mut self, last: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_pending(cx) || self.preview_load.target.is_some() {
            return;
        }
        let mut request = self.request.clone();
        request.offset = 0;
        request.last_page = last;
        request.cursor = None;
        let target = self.tab_target.clone();
        self.load_table(
            target.database,
            target.schema,
            target.name,
            request,
            window,
            cx,
        );
    }

    fn load_table(
        &mut self,
        database: DatabaseTarget,
        schema: String,
        name: String,
        mut request: PreviewRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = TableTarget {
            database,
            schema,
            name,
        };
        if self.has_pending(cx) {
            self.error =
                Some("Apply or discard staged changes before refreshing this preview.".into());
            cx.notify();
            return;
        }
        let state = self.session.read(cx);
        if !target.database.is_live() || !target.is_current(state) {
            return;
        }
        let connection =
            state.table_connection(target.database.name(), &target.schema, &target.name);
        self.cancel_pending();
        let revision = self.preview_load.revision;
        self.error = None;
        let Some(connection) = connection else {
            self.error = Some(format!(
                "Table {:?}.{:?} is no longer available. Refresh the Explorer.",
                target.schema, target.name
            ));
            cx.notify();
            return;
        };

        let connection_id = connection.id();
        if self
            .preview_connection_id
            .is_some_and(|id| id != connection_id)
        {
            self.page_cursors.clear();
            request.cursor = None;
        }
        self.preview_load.target = Some(target.clone());
        cx.notify();
        let query_request = request.clone();
        let started = Instant::now();
        let task = self.runtime.spawn(async move {
            let result = connection
                .preview_table_with_request(&target.schema, &target.name, query_request)
                .await;
            (result, Instant::now())
        });
        self.preview_load.pending = Some(task.abort_handle());
        cx.spawn_in(window, async move |this, cx| {
            let (result, finished) = task
                .await
                .unwrap_or_else(|error| (Err(format!("Table preview task failed: {error}")), Instant::now()));
            let _ = this.update_in(cx, |this, window, cx| {
                if this.preview_load.revision != revision {
                    return;
                }
                if this
                    .preview_load.target
                    .as_ref()
                    .is_none_or(|target| !target.is_current(this.session.read(cx)))
                    || this.session.read(cx).table_connection(
                        this.preview_load.target.as_ref().map_or("", |target| target.database.name()),
                        this.preview_load.target.as_ref().map_or("", |target| target.schema.as_str()),
                        this.preview_load.target.as_ref().map_or("", |target| target.name.as_str()),
                    ).is_none_or(|connection| connection.id() != connection_id)
                {
                    this.cancel_pending();
                    this.error = Some("Preview interrupted because the connection or scope changed. Select the table again to retry.".into());
                    cx.notify();
                    return;
                }
                this.session.update(cx, |session, cx| session.record_request(RequestKind::Table, started, finished, cx));
                this.preview_load.pending = None;
                let target = this.preview_load.target.take();
                match result {
                    Ok(page) => {
                        if this.request.sort != request.sort || this.request.time_filter != request.time_filter { this.page_cursors.clear(); }
                        let mut preview = page.preview;
                        let mut edit_snapshot = page.snapshot;
                        let offset = page.offset;
                        this.page_cursors.retain(|page_offset, _| *page_offset <= offset);
                        if let Some(cursor) = page.next_cursor {
                            this.page_cursors.insert(offset.saturating_add(PREVIEW_PAGE_SIZE as u64), cursor);
                        }
                        this.stable_order = page.stable_order;
                        this.read_only_reason = page.read_only_reason;
                        this.request = request;
                        if let Some(filter) = &mut this.request.time_filter { filter.end_millis = page.time_filter_end; }
                        this.request.offset = offset;
                        this.request.last_page = false;
                        this.has_more = preview.rows.len() > PREVIEW_PAGE_SIZE;
                        preview.rows.truncate(PREVIEW_PAGE_SIZE);
                        if let Some(snapshot) = &mut edit_snapshot {
                            snapshot.rows = snapshot.rows.iter().take(PREVIEW_PAGE_SIZE).cloned().collect();
                        }
                        this.edits.outcome_unknown = false;
                        this.preview_connection_id = Some(connection_id);
                        this.target = target;
                        this.column_count = preview.columns.len();
                        let mut columns = columns_for_preview(&preview, window, cx);
                        for column in &mut columns {
                            // Reserve room for the active sort indicator beside the label.
                            column.width += window.rem_size();
                        }
                        let mut delegate = WorkspaceTableDelegate::new(
                            preview, columns, window.rem_size() * 3.5,
                        );
                        delegate.edit_snapshot = edit_snapshot;
                        delegate.editor = Some(this.editor.clone());
                        delegate.sort_target = Some(cx.entity().downgrade());
                        delegate.sort = this.request.sort.clone();
                        delegate.row_offset = this.request.offset;
                        let table = cx.new(|cx| {
                            TableState::new(delegate, window, cx)
                                .cell_selectable(true)
                                .row_header(false)
                                .row_selectable(true)
                                .col_selectable(true)
                                .col_movable(false)
                        });
                        this.table_subscription =
                            Some(cx.subscribe_in(&table, window, |this, table, event, window, cx| {
                                cx.notify();
                                match event {
                                    TableEvent::DoubleClickedCell(row, col) if *col > 0 => {
                                        this.begin_edit_at(*row, *col - 1, window, cx);
                                    }
                                    TableEvent::MoveColumn(from, to) => {
                                        table.update(cx, |table, cx| {
                                            table.delegate_mut().selection = None;
                                            let selection = table.selection();
                                            let updated = remap_selection(selection, *from, *to);
                                            if updated != selection {
                                                table.set_selection(updated, cx);
                                            }
                                        });
                                    }
                                    TableEvent::SelectCell(..)
                                    | TableEvent::SelectRow(..)
                                    | TableEvent::SelectColumn(..)
                                    | TableEvent::ClearSelection => {
                                        table.update(cx, |table, cx| {
                                            let selection = table.selection();
                                            if this.edits.editing.is_some() {
                                                if selection != TableSelection::None {
                                                    table.clear_selection(cx);
                                                }
                                                return;
                                            }
                                            let delegate = table.delegate_mut();
                                            match selection {
                                                TableSelection::Cell(row, col) if col > 0 => {
                                                    let point = (row, col);
                                                    if delegate.selection.is_none_or(|range| range.end != point) {
                                                        delegate.selection = Some(CellRange { anchor: point, end: point });
                                                        delegate.selecting = false;
                                                        cx.notify();
                                                    }
                                                }
                                                _ => {
                                                    if delegate.selection.take().is_some() {
                                                        delegate.selecting = false;
                                                        cx.notify();
                                                    }
                                                }
                                            }
                                        });
                                    }
                                    _ => {}
                                }
                            }));
                        this.table = Some(table);
                    }
                    Err(error) => {
                        let notification = match &target {
                            Some(target) => format!(
                                "Could not load {} / {} / {}. See the table for details.",
                                target.database.name(), target.schema, target.name
                            ),
                            None => "Could not load the table. See the table for details.".to_owned(),
                        };
                        window.push_notification(Notification::error(notification), cx);
                        this.error = Some(match target {
                            Some(target) => format!(
                                "Failed to load {} / {} / {}: {error}",
                                target.database.name(),
                                target.schema,
                                target.name
                            ),
                            None => error,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn cancel_pending(&mut self) {
        self.preview_load.cancel();
    }
}
