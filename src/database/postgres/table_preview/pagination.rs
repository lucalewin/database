use crate::database::postgres::table_preview::metadata::CursorColumn;
use crate::database::postgres::table_preview::{MAX_PREVIEW_ROWS, quote_identifier};
use crate::database::table::PreviewRequest;

pub(crate) fn last_page_offset(count: i64) -> i64 {
    count.saturating_sub(1).max(0) / MAX_PREVIEW_ROWS * MAX_PREVIEW_ROWS
}

pub(crate) fn supports_keyset(keys: &[CursorColumn], request: &PreviewRequest) -> bool {
    !keys.is_empty()
        && request
            .sort
            .as_ref()
            .is_none_or(|sort| sort.column == keys[0].name)
}

pub(crate) fn cursor_predicate(
    keys: &[CursorColumn],
    descending: bool,
    first_parameter: usize,
) -> Result<String, String> {
    let columns = keys
        .iter()
        .map(|key| quote_identifier(&key.name).map(|name| format!("t.{name}")))
        .collect::<Result<Vec<_>, _>>()?
        .join(", ");
    let parameters = keys
        .iter()
        .enumerate()
        .map(|(index, key)| {
            Ok(format!(
                "${}::text::{}.{}",
                index + first_parameter,
                quote_identifier(&key.type_schema)?,
                quote_identifier(&key.type_name)?
            ))
        })
        .collect::<Result<Vec<_>, String>>()?
        .join(", ");
    Ok(format!(
        " AND ROW({columns}) {} ROW({parameters})",
        if descending { "<" } else { ">" }
    ))
}

pub(crate) fn preview_order(
    columns: &[String],
    relation_kind: &str,
    keys: &[CursorColumn],
    request: &PreviewRequest,
) -> Result<String, String> {
    let mut order = match &request.sort {
        Some(sort) if columns.contains(&sort.column) => format!(
            "t.{} {}",
            quote_identifier(&sort.column)?,
            if sort.descending { "DESC" } else { "ASC" }
        ),
        Some(_) => return Err("The sorted column no longer exists.".into()),
        None => String::new(),
    };
    let descending = request.sort.as_ref().is_some_and(|sort| sort.descending);
    for key in keys {
        if request
            .sort
            .as_ref()
            .is_some_and(|sort| sort.column == key.name)
        {
            continue;
        }
        if !order.is_empty() {
            order.push_str(", ");
        }
        order.push_str(&format!(
            "t.{} {}",
            quote_identifier(&key.name)?,
            if descending { "DESC" } else { "ASC" }
        ));
    }
    // Explicit sorts without a unique key still require a stable tie breaker.
    if keys.is_empty() && request.sort.is_some() && matches!(relation_kind, "r" | "p") {
        if !order.is_empty() {
            order.push_str(", ");
        }
        order.push_str("t.tableoid, t.ctid");
    }
    if !order.is_empty() {
        order = format!(" ORDER BY {order}");
    }
    Ok(order)
}
