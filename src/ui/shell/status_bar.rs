use crate::session::{ConnectionTier, RequestTiming};
use crate::ui::connections::quality::ConnectionQuality;
use std::time::Duration;

use gpui_kit::{
    AppContext as _, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    StatefulInteractiveElement as _, Styled as _,
    component::{
        Sizable as _, spinner::Spinner, status_bar::StatusBar, tag::Tag, tooltip::Tooltip,
    },
    div,
    prelude::FluentBuilder as _,
};

pub fn status_bar(
    metadata_loading: bool,
    table_loading: Option<String>,
    connection_tier: Option<ConnectionTier>,
    connection_endpoint: Option<(String, u16)>,
    quality: ConnectionQuality,
    latest_request: Option<RequestTiming>,
) -> impl IntoElement {
    let message = loading_message(metadata_loading, table_loading.as_deref());
    StatusBar::new()
        .h_7()
        .flex_shrink_0()
        .when_some(connection_tier, |bar, tier| bar.left(tier_badge(tier)))
        .when_some(connection_endpoint, |bar, (host, port)| {
            let endpoint = format_endpoint(&host, port);
            let tooltip = format!("Connection: {endpoint}");
            bar.left(
                div()
                    .id("connection-endpoint")
                    .min_w_0()
                    .truncate()
                    .tooltip(move |_, cx| cx.new(|_| Tooltip::new(tooltip.clone())).into())
                    .child(endpoint),
            )
        })
        .left(
            div()
                .id("connection-quality")
                .role(Role::Status)
                .aria_label(quality.label())
                .child(quality.label()),
        )
        .when_some(latest_request, |bar, timing| {
            let label = format!(
                "{} · {}",
                timing.kind.label(),
                format_duration(timing.elapsed)
            );
            bar.right(
                div()
                    .id("request-duration")
                    .role(Role::Status)
                    .aria_label(format!("Latest request: {label}"))
                    .child(label),
            )
        })
        .when_some(message, |bar, message| {
            bar.right(
                div()
                    .id("loading-status")
                    .role(Role::Status)
                    .aria_label(message.clone())
                    .flex()
                    .items_center()
                    .gap_1()
                    .min_w_0()
                    .child(Spinner::new().xsmall())
                    .child(div().truncate().child(message)),
            )
        })
}

fn format_endpoint(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn format_duration(duration: Duration) -> String {
    if duration < Duration::from_millis(1) {
        "<1 ms".into()
    } else if duration < Duration::from_secs(1) {
        format!("{} ms", duration.as_millis())
    } else {
        format!("{:.2} s", duration.as_secs_f64())
    }
}

fn tier_badge(tier: ConnectionTier) -> Tag {
    let tag = match tier {
        ConnectionTier::Local => Tag::success(),
        ConnectionTier::Staging => Tag::warning(),
        ConnectionTier::Production => Tag::danger(),
    };
    tag.small().child(tier.label())
}

fn loading_message(metadata_loading: bool, table_loading: Option<&str>) -> Option<String> {
    match (metadata_loading, table_loading) {
        (true, Some(table)) => Some(format!(
            "Loading database metadata… · Loading rows: {table}"
        )),
        (true, None) => Some("Loading database metadata…".into()),
        (false, Some(table)) => Some(format!("Loading rows: {table}")),
        (false, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::shell::status_bar::{format_duration, format_endpoint, loading_message};
    use std::time::Duration;

    #[test]
    fn formats_connection_endpoints() {
        assert_eq!(format_endpoint("localhost", 35432), "localhost:35432");
        assert_eq!(format_endpoint("::1", 5432), "[::1]:5432");
        assert_eq!(format_endpoint("[::1]", 5432), "[::1]:5432");
    }

    #[test]
    fn formats_request_durations() {
        assert_eq!(format_duration(Duration::from_micros(450)), "<1 ms");
        assert_eq!(format_duration(Duration::from_millis(23)), "23 ms");
        assert_eq!(format_duration(Duration::from_millis(1234)), "1.23 s");
    }

    #[test]
    fn shows_all_active_loads_and_clears_when_idle() {
        assert_eq!(loading_message(false, None), None);
        assert_eq!(
            loading_message(true, None).as_deref(),
            Some("Loading database metadata…")
        );
        assert_eq!(
            loading_message(false, Some("db / public / orders")).as_deref(),
            Some("Loading rows: db / public / orders")
        );
        assert_eq!(
            loading_message(true, Some("db / public / orders")).as_deref(),
            Some("Loading database metadata… · Loading rows: db / public / orders")
        );
    }
}
