use serde::Deserialize;
use sqlx::{Postgres, Transaction};

use crate::database::postgres::table_edits::EditColumn;
use crate::database::postgres::table_preview::quote_identifier;

type EditableMetadata = (Vec<EditColumn>, Vec<String>);

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct CursorColumn {
    pub(crate) name: String,
    pub(crate) type_schema: String,
    pub(crate) type_name: String,
}

#[derive(Deserialize)]
pub(crate) struct PreviewColumn {
    pub(crate) name: String,
    pub(crate) type_schema: String,
    pub(crate) type_name: String,
    pub(crate) writable: bool,
    pub(crate) has_default: bool,
    pub(crate) nullable: bool,
    pub(crate) enum_values: Option<Vec<String>>,
    pub(crate) primary_key: bool,
}

#[derive(Deserialize)]
pub(crate) struct PreviewMetadata {
    pub(crate) matches_relation: bool,
    pub(crate) relation_kind: Option<String>,
    pub(crate) columns: Vec<PreviewColumn>,
    pub(crate) cursor_columns: Vec<CursorColumn>,
    pub(crate) postgis_schema: Option<String>,
}

impl PreviewMetadata {
    pub(crate) fn read_only_reason(&self) -> Option<&'static str> {
        if self.relation_kind.as_deref() != Some("r") {
            Some("Editing this kind of PostgreSQL relation is not supported.")
        } else if !self.columns.iter().any(|column| column.primary_key) {
            Some("This table has no primary key; editing requires a primary key.")
        } else {
            None
        }
    }

    pub(crate) fn edit_metadata(&self) -> Result<Option<EditableMetadata>, String> {
        if self.read_only_reason().is_some() {
            return Ok(None);
        }
        let keys = self
            .columns
            .iter()
            .filter(|column| column.primary_key)
            .map(|column| column.name.clone())
            .collect::<Vec<_>>();
        let columns = self
            .columns
            .iter()
            .map(|column| {
                let editable_type = if column.writable {
                    Some(format!(
                        "{}.{}",
                        quote_identifier(&column.type_schema)?,
                        quote_identifier(&column.type_name)?
                    ))
                } else {
                    None
                };
                Ok(EditColumn {
                    name: column.name.clone(),
                    editable_type,
                    has_default: column.has_default,
                    nullable: column.nullable,
                    enum_values: column.enum_values.clone(),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Some((columns, keys)))
    }
}

/// Fetch catalog facts in one round trip. The caller first locks the relation;
/// matches_relation checks its name and identity after the lock is acquired.
pub(crate) async fn load_preview_metadata(
    transaction: &mut Transaction<'_, Postgres>,
    relation: i64,
    schema: &str,
    table: &str,
) -> Result<PreviewMetadata, String> {
    let encoded: String = sqlx::query_scalar(include_str!("metadata.sql"))
        .bind(relation)
        .bind(schema)
        .bind(table)
        .fetch_one(&mut **transaction)
        .await
        .map_err(|error| format!("Failed to load table metadata: {error}"))?;
    serde_json::from_str(&encoded)
        .map_err(|error| format!("Failed to decode table metadata: {error}"))
}

#[cfg(test)]
mod tests {
    use crate::database::postgres::table_preview::metadata::PreviewMetadata;

    #[test]
    fn shared_metadata_keeps_qualified_types_and_generated_columns_read_only() {
        let mut metadata: PreviewMetadata = serde_json::from_str(r#"{
            "matches_relation": true,
            "relation_kind": "r",
            "columns": [
                {"name":"id", "type_schema":"pg_catalog", "type_name":"int4", "writable":true, "has_default":true, "nullable":false, "primary_key":true},
                {"name":"generated", "type_schema":"some schema", "type_name":"a\"b", "writable":false, "has_default":false, "nullable":true, "primary_key":false},
                {"name":"custom", "type_schema":"some schema", "type_name":"a\"b", "writable":true, "has_default":false, "nullable":true, "primary_key":false}
            ],
            "cursor_columns": [{"name":"id", "type_schema":"pg_catalog", "type_name":"int4"}],
            "postgis_schema": null
        }"#).unwrap();
        let (columns, keys) = metadata.edit_metadata().unwrap().unwrap();
        assert_eq!(keys, ["id"]);
        assert_eq!(metadata.read_only_reason(), None);
        assert_eq!(
            columns[0].editable_type.as_deref(),
            Some("\"pg_catalog\".\"int4\"")
        );
        assert!(columns[0].has_default);
        assert!(!columns[2].has_default);
        assert_eq!(columns[1].editable_type, None);
        assert_eq!(
            columns[2].editable_type.as_deref(),
            Some("\"some schema\".\"a\"\"b\"")
        );
        metadata.columns[0].primary_key = false;
        assert!(
            metadata
                .read_only_reason()
                .unwrap()
                .contains("no primary key")
        );
        assert!(metadata.edit_metadata().unwrap().is_none());
        metadata.relation_kind = Some("p".into());
        assert!(metadata.read_only_reason().unwrap().contains("relation"));
    }
}
