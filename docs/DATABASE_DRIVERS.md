# Database drivers

`DatabaseDriver` opens a connection. `DatabaseConnection` owns backend-specific
metadata, query execution, table preview, and edit operations. The session owns
connection and schema state; workspace tabs do not construct database SQL.
The current profile and connection-configuration flow is PostgreSQL-specific;
adding another engine also requires extending that flow and driver selection.

## Table previews

Implement `DatabaseConnection::preview_table` using `PreviewRequest` and return
`PreviewPage`. Honor the requested sort, offset, and last-page request. Return up
to `PREVIEW_PAGE_SIZE + 1` rows; the extra row tells the workspace that another
page is available. If editing is supported, snapshot rows and columns must have
the same order as the preview. Return no snapshot for read-only connections or
unsupported tables.

Backends may expose table time dimensions through `DatabaseMetadata`. Only mark
`supports_recent_filter` when the backend implements the corresponding preview
filter. Resolve an unset filter end using the server clock, return the resolved
UTC time in `time_filter_end`, and preserve that fixed window across cursors and
pages. Reject unsupported filters rather than silently returning unfiltered rows.

`PreviewCursor` holds an opaque driver-owned value. A driver can put its own
continuation token in it and recover that token when loading a later page. The
connection manager binds cursors to the connection, schema, and table, and drops
cursors used outside that scope. The driver must also validate the token against
the current table metadata and requested sort. If a valid continuation is not
available, use the requested offset. Set `stable_order` only when pagination
has a deterministic ordering. Report unsupported operations explicitly.

An edit snapshot likewise contains a backend-owned token. A driver must check
that a snapshot matches the table and reject stale edits; `CommitUnknown` means
a commit might have occurred, while `Rejected` means none occurred.

## PostgreSQL preview

`postgres/table_preview.rs` coordinates the transaction, table identity checks,
row query, and snapshot construction. `table_preview/metadata.sql` fetches
catalog facts in a single round trip; `metadata.rs` decodes them and supplies the
same edit metadata to preview and update. `pagination.rs` owns PostgreSQL's
indexed ordering and cursor predicates. These are PostgreSQL implementation
details; other drivers should use their own queries and token types.

Recent-time filters support PostgreSQL `timestamptz` and `timestamp` time
dimensions. A timestamp without time zone is interpreted as UTC; the query
converts the range bounds rather than the column to preserve index use. This
interpretation is shown in the time-range control's tooltip.

The preview checks the exact relation name, takes an access-share lock, checks
identity again, reads the data, and verifies identity before committing. Keep
these checks and the optimistic row checks when modifying the queries. The
last-page operation counts rows, and unsupported or non-keyset sorts can use
an offset; neither is guaranteed to be fast on a large table.
