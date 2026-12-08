use gpui_kit::{
    App, Context, IntoElement, ParentElement as _, Styled as _, Window,
    component::{ActiveTheme as _, Sizable as _, spinner::Spinner},
    div,
};

use crate::database::driver::{HypertableDetails, HypertableDimension};
use crate::ui::workspace::table::TableTab;

pub(crate) enum HypertableDetailsState {
    Loading,
    Ready(HypertableDetails),
    Error(String),
}

impl TableTab {
    pub(crate) fn toggle_hypertable_details(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hypertable_details_revision = self.hypertable_details_revision.wrapping_add(1);
        if self.hypertable_details.take().is_some() {
            self.hypertable_details_connection = None;
            cx.notify();
            return;
        }
        let state = self.session.read(cx);
        if !self.tab_target.is_current(state) {
            return;
        }
        let Some(connection) = state.table_connection(
            self.tab_target.database.name(),
            &self.tab_target.schema,
            &self.tab_target.name,
        ) else {
            return;
        };
        let connection_id = connection.id();
        let target = self.tab_target.clone();
        let revision = self.hypertable_details_revision;
        self.hypertable_details = Some(HypertableDetailsState::Loading);
        self.hypertable_details_connection = Some(connection_id);
        cx.notify();
        let task = self.runtime.spawn(async move {
            connection
                .hypertable_details(&target.schema, &target.name)
                .await
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task
                .await
                .unwrap_or_else(|_| Err("Could not load hypertable details.".into()));
            let _ = this.update_in(cx, |this, _, cx| {
                let state = this.session.read(cx);
                if this.hypertable_details_revision != revision
                    || !this.tab_target.is_current(state)
                    || state
                        .table_connection(
                            this.tab_target.database.name(),
                            &this.tab_target.schema,
                            &this.tab_target.name,
                        )
                        .is_none_or(|connection| connection.id() != connection_id)
                {
                    return;
                }
                this.hypertable_details = Some(match result {
                    Ok(details) => HypertableDetailsState::Ready(details),
                    Err(error) => HypertableDetailsState::Error(error),
                });
                cx.notify();
            });
        })
        .detach();
    }
}

pub(crate) fn render_details(details: &HypertableDetailsState, cx: &App) -> impl IntoElement {
    let panel = div()
        .flex()
        .flex_col()
        .gap_1()
        .px_3()
        .py_2()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .border_b_1()
        .border_color(cx.theme().border);
    match details {
        HypertableDetailsState::Loading => panel.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(Spinner::new().xsmall())
                .child("Loading hypertable details…"),
        ),
        HypertableDetailsState::Error(error) => panel.child(error.clone()),
        HypertableDetailsState::Ready(details) => {
            let chunks = details
                .chunks
                .map_or_else(|| "Unavailable".into(), |count| count.to_string());
            let compression = match details.compression_enabled {
                Some(true) => "Enabled",
                Some(false) => "Disabled",
                None => "Unavailable",
            };
            let panel = panel.child(format!("Chunks: {chunks} · Compression: {compression}"));
            match &details.dimensions {
                Some(dimensions) if !dimensions.is_empty() => panel.children(
                    dimensions
                        .iter()
                        .map(|dimension| div().child(dimension_label(dimension))),
                ),
                _ => panel.child("Dimensions: unavailable"),
            }
        }
    }
}

fn dimension_label(dimension: &HypertableDimension) -> String {
    let mut label = format!(
        "{}: {} · {}",
        dimension.kind, dimension.column, dimension.data_type
    );
    if let Some(interval) = &dimension.interval {
        label.push_str(&format!(" · Interval: {interval}"));
    }
    if let Some(partitions) = dimension.partitions {
        label.push_str(&format!(" · Partitions: {partitions}"));
    }
    label
}

#[cfg(test)]
mod tests {
    use crate::database::driver::HypertableDimension;
    use crate::ui::workspace::table::hypertable_details::dimension_label;

    #[test]
    fn describes_time_and_space_dimensions() {
        let time = HypertableDimension {
            kind: "Time".into(),
            column: "observed_at".into(),
            data_type: "timestamp with time zone".into(),
            interval: Some("7 days".into()),
            partitions: None,
        };
        assert_eq!(
            dimension_label(&time),
            "Time: observed_at · timestamp with time zone · Interval: 7 days"
        );
        let space = HypertableDimension {
            kind: "Space".into(),
            column: "device".into(),
            data_type: "integer".into(),
            interval: None,
            partitions: Some(4),
        };
        assert_eq!(
            dimension_label(&space),
            "Space: device · integer · Partitions: 4"
        );
    }
}
