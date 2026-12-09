use gpui_kit::Context;

use crate::database::table::{EditSnapshot, StagedEdits};
use crate::ui::workspace::table::TableTab;
use crate::ui::workspace::table::delegate::CellRange;

// Parse the CSV written by the table, preserving quoted NULL as text.
fn parse_clipboard(text: &str) -> Result<Vec<Vec<Option<String>>>, &'static str> {
    let mut rows = vec![Vec::new()];
    let mut field = String::new();
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    let mut in_quotes = false;
    let mut closed = false;
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                    closed = true;
                }
            } else {
                field.push(ch);
            }
        } else if ch == ',' || ch == '\n' || ch == '\r' {
            let value = if !quoted && field == "NULL" {
                None
            } else {
                Some(std::mem::take(&mut field))
            };
            rows.last_mut().expect("at least one row").push(value);
            field.clear();
            quoted = false;
            closed = false;
            if ch != ',' {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                if chars.peek().is_some() {
                    rows.push(Vec::new());
                } else {
                    return validate_rows(rows);
                }
            }
        } else if ch == '"' && field.is_empty() && !closed {
            quoted = true;
            in_quotes = true;
        } else if closed {
            return Err("The clipboard contains invalid CSV.");
        } else {
            field.push(ch);
        }
    }
    if in_quotes {
        return Err("The clipboard contains an unclosed quoted value.");
    }
    rows.last_mut()
        .expect("at least one row")
        .push(if !quoted && field == "NULL" {
            None
        } else {
            Some(field)
        });
    validate_rows(rows)
}

fn validate_rows(rows: Vec<Vec<Option<String>>>) -> Result<Vec<Vec<Option<String>>>, &'static str> {
    if rows.iter().any(|row| row.len() != rows[0].len()) {
        return Err("The clipboard rows have different numbers of columns.");
    }
    Ok(rows)
}

fn stage_paste(
    snapshot: &EditSnapshot,
    edits: &mut StagedEdits,
    row_count: usize,
    range: CellRange,
    values: &[Vec<Option<String>>],
) -> Result<(), &'static str> {
    let first_row = range.anchor.0.min(range.end.0);
    let first_col = range
        .anchor
        .1
        .min(range.end.1)
        .checked_sub(1)
        .ok_or("Select a data cell to paste.")?;
    let selected_rows = range.anchor.0.max(range.end.0) - first_row + 1;
    let selected_cols = range.anchor.1.max(range.end.1) - first_col;
    let rows = values.len();
    let cols = values[0].len();
    let fill = rows == 1 && cols == 1;
    if !fill
        && (selected_rows != 1 || selected_cols != 1)
        && (selected_rows != rows || selected_cols != cols)
    {
        return Err("Select one destination cell or a range matching the copied cells.");
    }
    let height = if fill { selected_rows } else { rows };
    let width = if fill { selected_cols } else { cols };
    if first_row
        .checked_add(height)
        .is_none_or(|end| end > row_count)
        || first_col
            .checked_add(width)
            .is_none_or(|end| end > snapshot.columns.len())
    {
        return Err("The pasted cells extend beyond the preview.");
    }
    let mut staged = edits.clone();
    for row in 0..height {
        for col in 0..width {
            let target_row = first_row + row;
            if staged.deleted.contains(&target_row)
                || !staged.stage(
                    snapshot,
                    target_row,
                    first_col + col,
                    values[if fill { 0 } else { row }][if fill { 0 } else { col }].clone(),
                )
            {
                return Err(
                    "The destination contains a deleted row or a read-only cell; nothing was pasted.",
                );
            }
        }
    }
    *edits = staged;
    Ok(())
}

impl TableTab {
    pub(crate) fn paste_selection(&mut self, cx: &mut Context<Self>) {
        if self.edits.applying || self.edits.outcome_unknown || self.preview_load.target.is_some() {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let result = parse_clipboard(&text).and_then(|values| {
            let Some(table) = &self.table else {
                return Err("The table preview is unavailable.");
            };
            table.update(cx, |table, cx| {
                let selection = table.selection();
                let delegate = table.delegate_mut();
                let range = delegate
                    .selected_range(selection)
                    .ok_or("Select a destination cell to paste.")?;
                let snapshot = delegate
                    .edit_snapshot
                    .as_ref()
                    .ok_or("This table preview is read-only.")?;
                stage_paste(
                    snapshot,
                    &mut delegate.edits,
                    delegate.rows.len(),
                    range,
                    &values,
                )?;
                cx.notify();
                Ok(())
            })
        });
        self.error = result.err().map(str::to_owned);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use crate::database::table::{EditColumn, EditRow, EditSnapshot, StagedEdits};
    use crate::ui::workspace::table::delegate::CellRange;
    use crate::ui::workspace::table::paste::{parse_clipboard, stage_paste};

    #[test]
    fn copying_an_array_uses_its_database_input_value() {
        use crate::database::table::TablePreview;
        use crate::ui::workspace::table::WorkspaceTableDelegate;
        use gpui_kit::{
            component::table::{Column, TableSelection},
            px,
        };

        let displayed = r#"["sentinel-2","landsat-8","landsat-9","sentinel-1"]"#;
        let database_value = "{sentinel-2,landsat-8,landsat-9,sentinel-1}";
        let snapshot = EditSnapshot::new(
            vec![EditColumn {
                name: "sensors".into(),
                editable: true,
                has_default: false,
                nullable: true,
                kind: crate::database::table::EditValueKind::Other,
                enum_values: None,
            }],
            vec![
                EditRow {
                    originals: vec![Some(database_value.into())],
                },
                EditRow {
                    originals: vec![None],
                },
            ],
            (),
        );
        let mut delegate = WorkspaceTableDelegate::new(
            TablePreview {
                columns: vec!["sensors".into()],
                rows: vec![vec![Some(displayed.into())], vec![None]],
            },
            vec![Column::new("sensors", "sensors")],
            px(56.),
        );
        delegate.edit_snapshot = Some(snapshot.clone());
        let copied = delegate.selection_csv(TableSelection::Cell(0, 1)).unwrap();
        let values = parse_clipboard(&copied).unwrap();
        stage_paste(
            &snapshot,
            &mut delegate.edits,
            2,
            CellRange {
                anchor: (1, 1),
                end: (1, 1),
            },
            &values,
        )
        .unwrap();
        assert_eq!(delegate.edits.get(1, 0), Some(&Some(database_value.into())));
        assert_eq!(delegate.cell_text_at(0, 1), displayed);
    }

    #[test]
    fn clipboard_csv_preserves_values_and_nulls() {
        assert_eq!(
            parse_clipboard("NULL,\"NULL\",\"\",\"a,\"\"b\"\"\"\r\n\"two\nlines\",x,y,z").unwrap(),
            vec![
                vec![
                    None,
                    Some("NULL".into()),
                    Some("".into()),
                    Some("a,\"b\"".into())
                ],
                vec![
                    Some("two\nlines".into()),
                    Some("x".into()),
                    Some("y".into()),
                    Some("z".into())
                ]
            ]
        );
        assert!(parse_clipboard("a,b\nc").is_err());
        assert!(parse_clipboard("\"unfinished").is_err());
    }

    #[test]
    fn paste_stages_in_order_and_rejects_invalid_ranges_atomically() {
        let snapshot = EditSnapshot::new(
            vec![
                EditColumn {
                    name: "a".into(),
                    editable: true,
                    has_default: false,
                    nullable: true,
                    kind: crate::database::table::EditValueKind::Other,
                    enum_values: None,
                },
                EditColumn {
                    name: "b".into(),
                    editable: false,
                    has_default: false,
                    nullable: true,
                    kind: crate::database::table::EditValueKind::Other,
                    enum_values: None,
                },
            ],
            vec![
                EditRow {
                    originals: vec![None, None]
                };
                3
            ],
            (),
        );
        let mut edits = StagedEdits::default();
        let range = CellRange {
            anchor: (2, 1),
            end: (0, 1),
        };
        let values = parse_clipboard("one\ntwo\nthree").unwrap();
        stage_paste(&snapshot, &mut edits, 3, range, &values).unwrap();
        assert_eq!(edits.get(0, 0), Some(&Some("one".into())));
        assert_eq!(edits.get(2, 0), Some(&Some("three".into())));
        let bad = CellRange {
            anchor: (0, 1),
            end: (0, 1),
        };
        assert!(
            stage_paste(
                &snapshot,
                &mut edits,
                3,
                bad,
                &parse_clipboard("new,readonly").unwrap()
            )
            .is_err()
        );
        assert_eq!(edits.get(0, 0), Some(&Some("one".into())));
        assert!(
            stage_paste(
                &snapshot,
                &mut edits,
                3,
                CellRange {
                    anchor: (2, 1),
                    end: (2, 1)
                },
                &values
            )
            .is_err()
        );
    }
}
