# GPUI Database Client — UI/UX & Architecture Specification

**Target Stack:** Rust, `gpui`, `gpui-component` / `gpui-kit`, `tree-sitter-sql`  
**Design Philosophy:** Zed-inspired speed, keyboard-first navigation, shallow hierarchy, ambient production safety, and zero-friction SQL scratchpads.

---

## 1. Master Spatial Layout

The application uses a **Scoped Top Bar + 3-Column Dock Layout + Collapsible Bottom REPL/Log**. Deep relational trees (`Connection → Database → Schema → Object Type → Table`) are flattened by anchoring the connection/database/schema scope at the top of the workspace.

```text
+=========================================================================================+
| [1] TOP SCOPE & SAFETY BAR                                                              |
| [🔴 prod-eu ▾] > [core_db ▾] > [public ▾]   [🔒 Read-Only (Unlock ▾)]   [⌘P] [⌘K] [+SQL]|
+--------------------+-----------------------------------------------+--------------------+
| [2] LEFT DOCK (⌘B) | [3] MAIN WORKSPACE (Tabbed / Split Canvas)    | [4] RIGHT DOCK (⌘I)|
|                    | [📋 users] [📝 scratch_1*] [💾 rev.sql]       |                    |
| 🔍 Filter...       |-----------------------------------------------| [Row #42] [📌 Pin] |
|                    | MODE A: Table Tab                             | [Row] [● Diff (2)] |
| ▾ EXPLORER         |   Toolbar: [▦ Data (⌘1)] [📐 Struct (⌘2)] [DDL]|--------------------|
|   ▾ Tables (48)    |   Filter:  [WHERE status = 'active'      ]    | 🔍 Filter cols [∅] |
|     📋 users       |   Canvas:  Virtualized Data Grid              |                    |
|     📋 orders      |                                               | 🔑 id              |
|   ▸ Views (12)     | MODE B: SQL Tab (Scratchpad / Saved .sql)     | 🔗 org_id [↗]      |
|   ▸ Routines (4)   |   Top:     Tree-sitter SQL Editor + CodeLens  | ● status (Dirty)   |
|                    |   Divider: [Result 1] [⚡ Explain] [🕒 Run #4] | {} metadata [⤢]    |
| ▾ QUERIES          |   Bottom:  Results Grid OR Flame-Tree Explain |                    |
|   ▾ Scratchpads    |-----------------------------------------------|--------------------|
|     📝 scratch_1*  | [5] BOTTOM DOCK: REPL & LOG (Ctrl + ~)        | [Discard] [⌘S Save]|
|   ▾ Saved (.sql)   | [ >_ SQL Console ]  [ 📜 Query Log (142) ]    |                    |
|     💾 rev.sql     | > SELECT count(*) FROM users; ──> 42 (3ms)    |                    |
+--------------------+-----------------------------------------------+--------------------+
| [6] STATUS BAR: [⚡ 14ms] [⏳ Tx: Auto-Commit] [Rows: 1-100 of 1.2M] [Hints: ⏎ Edit ⌘S] |
+=========================================================================================+
```

---

## 2. Zone-by-Zone Functional Specification

### Zone 1: Top Scope & Safety Bar
* **Scoped Breadcrumb Picker (`Cmd + Shift + C`):** `[ Connection ▾ ] > [ Database ▾ ] > [ Schema ▾ ]`. Selecting a segment opens a fuzzy popover list.
* **Per-Tab Context Binding:** Every workspace tab owns its `ConnectionContext`. Switching tabs updates the Top Bar and shifts ambient UI chrome based on the connection's `EnvironmentTier`:
  * **Local / Dev (`Emerald`):** Full read/write by default.
  * **Staging (`Amber`):** Writable; warns on destructive DDL or bulk writes.
  * **Production (`Crimson`):** Boots in `🔒 Read-Only` on every launch; renders a crimson accent strip across the active tab and editor gutter.
* **Timed Write Unlock (`Cmd + Shift + L`):** Clicking `[🔒 Read-Only ▾]` on a Production connection presents timed leases:
  * `Unlock for 15 minutes`
  * `Unlock for 1 hour`
  * `Unlock for Single Statement / Save`
  * While active, displays a live countdown (`[🔓 WRITABLE — 14:22] [Lock Now]`) and auto-locks on expiration or window inactivity.

---

### Zone 2: Left Dock (`Cmd + B`)
Keep maximum tree depth at **2 levels** to avoid horizontal scrolling:
1. **Quick Filter Input:** Instant keyboard-driven filtering across visible objects.
2. **Explorer Section:** Lists `Tables (N)`, `Views (N)`, `Materialized Views`, and `Routines` for the currently selected `Connection > Database > Schema`.
3. **Queries Section:**
   * **Scratchpads:** Auto-persisted temporary buffers stored in local app SQLite state.
   * **Saved Queries (`.sql`):** Workspace-saved queries plus mounted local filesystem directories (e.g., `./db/queries/`).

---

### Zone 3A: Table Tab (`Data` | `Structure` | `DDL`)
Each Table Tab contains a segmented mode switcher in its top toolbar (`Cmd+1`, `Cmd+2`, `Cmd+3`) rather than spawning extra tabs.

#### Mode 1: Data View (`Cmd + 1`)
* **Declarative Filter & Sort Bar (`/` or `Cmd + F`):** Supports raw SQL `WHERE` clauses with autocomplete for column names and enum values.
* **Virtualized 2D Grid:** Smooth scrolling over 100k+ rows with sticky primary key columns.
* **Two-State Focus Model (Prevents Arrow-Key Trapping):**
  * **Grid Navigation Mode (Default):** Selection box highlights a cell without an active text cursor.
    * `Arrows` / `h j k l`: Move selection.
    * `Enter` / `F2` / `i`: Enter **Cell Edit Mode**.
    * `Space`: Open/focus cell in Right Dock Value Editor (ideal for `JSONB` / long text).
    * `Shift + Backspace`: Set cell value to `NULL` (distinct visual badge from empty string `""`).
    * `Cmd + Shift + F`: Append `WHERE <col> = <val>` to filter bar.
    * `Cmd + Right`: Follow Foreign Key to target table/row.
  * **Cell Edit Mode:**
    * `Left` / `Right`: Move text cursor within cell.
    * `Enter`: Stage edit locally and return to Grid Navigation Mode.
    * `Tab` / `Shift + Tab`: Stage edit and move directly to next/previous cell in Edit Mode.
    * `Escape`: Discard current cell input and return to Grid Navigation Mode.
* **Local Change Staging (`TableChangeSet`):**
  * Edits are buffered locally with visual diffs: **Amber border** (dirty cell), **Green row** (staged insert), **Red strikethrough** (staged delete).
  * `Cmd + S` commits all staged changes inside a single `BEGIN ... COMMIT` transaction using optimistic concurrency checks (`WHERE id = $1 AND <changed_col> = $old_val`).

#### Mode 2: Structure View (`Cmd + 2`)
A single unified scrollable canvas displaying the complete anatomy of the table:
* **Columns Section:** Displays column name, data type (clickable dropdown for `ENUM` types), nullability, default value, and **cross-referenced badges**: `[PK]`, `[FK -> target(col) ON DELETE ...]`, and `[⚡ index_name]`.
* **Indexes Section:** Queries `pg_stat_user_indexes` and `pg_relation_size` to display index method (`btree`, `gin`, `gist`), columns/expressions, disk size, and `idx_scan` count.
  * **Automated Diagnostics:** Flags unused indexes (`0 scans`) and unindexed Foreign Key columns with a 1-click `[Create Index ⚡]` action.
* **Bidirectional Foreign Keys:**
  * `↗ Outgoing References`: Columns in this table referencing other tables.
  * `↙ Incoming References`: External tables referencing this table.
* **Staged DDL & Migration Generator:** Structural edits stage locally into a bottom diff drawer showing generated `ALTER TABLE` / `CREATE INDEX CONCURRENTLY` SQL, lock severity level (`Safe Metadata` vs `Exclusive Lock`), and a `[Copy Migration SQL]` button alongside `[⌘S Apply DDL]`.

#### Mode 3: DDL View (`Cmd + 3`)
* Read-only syntax-highlighted `CREATE TABLE` definition (including constraints, indexes, and triggers) with a `[Compare Schema...]` button to diff against another connection/environment.

---

### Zone 3B: SQL Tab — Scratchpads & Saved `.sql` (`Cmd + N`)
* **Zero-Friction Persistence:** `Cmd + N` opens an unnamed scratchpad bound to the active connection. Keystrokes auto-save to local SQLite; closing a tab never prompts to save. Auto-titles from the first `-- comment` or primary `FROM` table. `Cmd + S` graduates a scratchpad to a named `.sql` file.
* **Tree-Sitter Statement Scoping:** Uses `tree-sitter-sql` to detect semicolon boundaries. Draws an active accent bar in the gutter around the statement under the cursor and renders an inline CodeLens (`▶ Run (⌘↵) | Explain (⌘E)`).
* **Adaptive Split Layout (`Cmd + \`):**
  * Hidden results pane on initial open (100% editor).
  * Opens **Top Editor / Bottom Results** on first execution; `Cmd + \` toggles to **Left Editor / Right Results**.
  * `Cmd + J` bounces keyboard focus between the Editor and Results Grid.
* **Smart Divider Bar:**
  * Left: Result set tabs named after target tables (`[Result 1: orders (142)]`), `[⚡ Explain Plan]`, `[Messages]`. Supports pinning (`📌`) a result tab to compare subsequent runs.
  * Right: Local run history dropdown (`[🕒 Run #4 ▾]` with cached result snapshots and inline SQL diffing), execution mode pill (`Auto-Commit` | `Dry-Run Rollback` | `Manual Tx`), and export menu.
* **Editable Query Results:** If `tree-sitter-sql` detects a single-table `SELECT` that includes the table's Primary Key, enable inline cell editing directly in the Scratchpad results grid (`[✏️ Editable: public.users]`).

#### Flame-Tree `EXPLAIN ANALYZE` View (`Cmd + E`)
Executes `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` and renders an interactive 4-column Tree-Table (replacing 2D node graphs):
1. **Top Bottlenecks Jump Bar:** 1–3 clickable pills highlighting the slowest nodes, disk spills, or row-estimate mismatches. Clicking scrolls to the node and highlights the corresponding SQL clause in the editor above.
2. **Columns:**
   * `Operation (Tree)`: Collapsible execution hierarchy with inline `Filter:`, `Index Cond:`, and `Rows Removed by Filter:` details (never hidden in tooltips).
   * `Exclusive Time`: Self-time (`Node Total - Children Total`) with a horizontal heat bar (`<10%` gray, `10-40%` amber, `>40%` red).
   * `Rows (Actual vs Est)`: Highlights in amber/red if actual rows differ from planner estimates by `>10x`.
   * `Buffers`: RAM hits (`shared hit`) vs disk reads (`shared read`).

---

### Zone 4: Right Dock — Row Inspector & Diff Station (`Cmd + I`)
Tracks the selected row in the active Data Grid (unless locked via `[📌 Pin]`):
1. **Row Form Mode (Default):** Vertical key-value list of all fields in the selected row. Includes field search, `[Hide NULLs (∅)]` toggle, clickable Foreign Key pills, and inline dirty indicators (`Was: "active"` + single-field revert).
2. **Focused Value Mode (`Space` on `JSONB` / `TEXT` / `ARRAY`):** Expands a dedicated buffer with syntax highlighting, live JSON validation, tree/code view toggle, line-level git-style diffs against the original DB value, and right-click `Copy SQL JSON Path`.
3. **Staged Changes Summary Tab (`[● Staged Changes (N)]`):** Lists all uncommitted edits/inserts/deletes across the active table, allows jumping to or discarding individual row changes, and previews the exact `BEGIN ... COMMIT` SQL statement.

---

### Zone 5: Bottom Dock — Interactive Console & Query Log (`` Ctrl + ` ``)
* **`>_ SQL Console`:** Terminal-style REPL for running quick one-liners while keeping the main table visible. Scalar/small outputs (`<5 rows`) render inline; larger outputs render a summary with `[View in Main Grid ↗]` (`Cmd + Shift + O`).
* **`📜 Query Log`:** Streams all executed queries (GUI-generated and user-written) with source badges (`[GUI]`, `[Console]`, `[Scratchpad]`), filter toggle to hide schema introspection queries, and one-click actions (`Re-run`, `Copy to Console`, `Open in Scratchpad`).

---

## 3. Safety Guardrails & Transaction Rules

1. **AST Pre-Flight Linter (`tree-sitter-sql`):**
   * Intercepts `UPDATE` or `DELETE` statements lacking a `WHERE` clause (or containing tautologies like `WHERE 1=1`) and blocks execution behind an explicit confirmation banner.
   * For mutations on Production, runs a silent background `EXPLAIN (FORMAT JSON)` to display estimated affected row counts on the Run button (`▶ Run DELETE (~420,000 rows est.)`).
2. **Transaction Watchdog:**
   * Entering a `BEGIN` block transforms the Scratchpad Divider and Bottom Status Bar into an active lock tracker (`⏳ IN TRANSACTION (00:42) | [⎌ Rollback] [✓ Commit]`).
   * Idle manual transactions on Production trigger a warning after 60s and auto-rollback if left abandoned; closing a tab or quitting always issues `ROLLBACK`.

---

## 4. Master Keyboard Shortcut Map

| Category | macOS | Linux / Windows | Action |
| :--- | :--- | :--- | :--- |
| **Navigation & Docks** | `Cmd + P` | `Ctrl + P` | Omni-Picker (Tables, Views, Scratchpads, `.sql`) |
| | `Cmd + K` | `Ctrl + K` | Command Palette |
| | `Cmd + Shift + C` | `Ctrl + Shift + C` | Switch Connection / Database / Schema Scope |
| | `Cmd + B` | `Ctrl + B` | Toggle Left Dock (Explorer & Queries) |
| | `Cmd + I` | `Ctrl + I` | Toggle Right Dock (Inspector & Staged Diffs) |
| | `` Ctrl + ` `` | `` Ctrl + ` `` | Toggle Bottom Dock (SQL Console & Query Log) |
| | `Escape` | `Escape` | Focus Main Canvas / Cancel cell edit |
| **Tabs & Splits** | `Cmd + N` | `Ctrl + N` | New auto-persisted SQL Scratchpad |
| | `Cmd + 1 / 2 / 3` | `Ctrl + 1 / 2 / 3` | Switch Table Mode: `Data` / `Structure` / `DDL` |
| | `Cmd + J` | `Ctrl + J` | Bounce focus between SQL Editor & Results Grid |
| | `Cmd + \` | `Ctrl + \` | Toggle Scratchpad Split (Top/Bottom ↔ Left/Right) |
| **Execution** | `Cmd + Enter` | `Ctrl + Enter` | Run statement under cursor / Submit Console |
| | `Cmd + Shift + Enter` | `Ctrl + Shift + Enter` | Run all statements / Commit active transaction |
| | `Cmd + E` | `Ctrl + E` | Run `EXPLAIN (ANALYZE, BUFFERS)` Flame-Tree |
| | `Cmd + .` | `Ctrl + .` | Cancel active running query |
| **Data Grid** | `Arrows` / `h j k l` | `Arrows` / `h j k l` | Navigate cells (Navigation Mode) |
| | `Enter` / `i` | `Enter` / `i` | Enter Inline Cell Edit Mode |
| | `Space` | `Space` | Inspect/Edit cell in Right Dock (JSONB / Text) |
| | `Shift + Backspace` | `Shift + Backspace` | Set selected cell to `NULL` |
| | `Cmd + Shift + F` | `Ctrl + Shift + F` | Filter table by selected cell value |
| | `Cmd + S` | `Ctrl + S` | Commit staged row edits / Apply DDL / Save `.sql` |

---

## 5. Rust / GPUI Module & Entity Architecture

### Directory Layout

```text
src/
├── main.rs
├── app_state.rs          // Global pools, local SQLite store (scratchpads, history, connections)
├── connection/
│   ├── manager.rs        // ConnectionPool, EnvironmentTier, WriteProtection lease timer
│   └── driver.rs         // Async DB traits (Postgres/MySQL/SQLite), query cancellation
├── sql_ast/
│   └── linter.rs         // tree-sitter-sql statement splitter, unbounded DELETE/UPDATE detector
├── workspace/
│   ├── mod.rs            // Root DatabaseWorkspace (Top Scope Bar + Docks + Center PaneGroup)
│   ├── omni_picker.rs    // Cmd+P modal picker
│   ├── left_dock.rs      // SchemaObjectTree + Scratchpad/SavedQuery list
│   ├── right_dock.rs     // RowInspectorView + FocusedJsonEditor + StagedDiffReview
│   └── bottom_dock.rs    // SqlReplConsole + ActionableQueryLog
└── tabs/
    ├── table_tab/
    │   ├── mod.rs        // TableTab container (Mode: Data | Structure | DDL)
    │   ├── data_grid.rs  // Virtualized 2D grid, two-state focus, TableChangeSet buffer
    │   └── structure.rs  // Unified Columns/Indexes/FKs canvas + DDL migration generator
    └── sql_tab/
        ├── mod.rs        // Scratchpad / Saved SQL container (Adaptive split)
        ├── editor.rs     // Code editor with statement gutter bars & inline CodeLens
        ├── divider.rs    // Smart Divider (Result tabs, Run History dropdown, Tx controls)
        └── explain.rs    // Flame-Tree table for EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)
```

### Core GPUI State Models (`Entity<T>`)

```rust
use gpui::*;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EnvironmentTier {
    Local,
    Staging,
    Production,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WriteProtection {
    Unlocked,
    ReadOnly,
    TimedLease { expires_at: Instant },
}

pub struct TransactionState {
    pub started_at: Instant,
    pub statements_run: usize,
    pub idle_warning_active: bool,
}

pub struct ConnectionContext {
    pub connection_id: String,
    pub database: String,
    pub schema: String,
    pub tier: EnvironmentTier,
    pub write_protection: WriteProtection,
    pub active_tx: Option<TransactionState>,
}

pub struct StagedCellEdit {
    pub original_value: DbValue,
    pub new_value: DbValue,
}

pub struct TableChangeSet {
    pub schema: String,
    pub table_name: String,
    pub primary_key_cols: Vec<String>,
    pub updated_cells: HashMap<(RowId, ColumnId), StagedCellEdit>,
    pub inserted_rows: Vec<HashMap<ColumnId, DbValue>>,
    pub deleted_rows: HashSet<RowId>,
}

pub enum InspectorMode {
    RowForm { hide_nulls: bool, filter_query: String },
    FocusedValue { column_id: ColumnId, view_type: ValueViewType },
    StagedChangesSummary,
}

pub struct RightDock {
    pub is_open: bool,
    pub is_pinned: bool,
    pub mode: InspectorMode,
    pub bound_changeset: Option<Entity<TableChangeSet>>,
    pub selected_row: Option<RowData>,
}

pub struct DatabaseWorkspace {
    pub active_scope: Entity<ConnectionContext>,
    pub left_dock: Entity<LeftDock>,
    pub center_pane: Entity<PaneGroup>,
    pub right_dock: Entity<RightDock>,
    pub bottom_dock: Entity<BottomDock>,
    pub query_log: Entity<QueryLogStore>,
}
```

---

## 6. Phased Implementation Plan

1. **Phase 1 — Workspace Shell & Scoped Explorer:** Build `DatabaseWorkspace`, Top Scope Bar (`Connection > DB > Schema`), 2-level `LeftDock`, and `Cmd + P` `OmniPicker`.
2. **Phase 2 — Virtualized Data Grid & Staging:** Build `TableTab` Data View with virtualized rendering, Two-State keyboard focus (`Navigation` vs `CellEdit`), and `TableChangeSet` transactional commits (`Cmd + S`).
3. **Phase 3 — Contextual Right Dock Inspector:** Bind `RightDock` to active grid selection; implement `RowForm` (`[Hide NULLs]`), `FocusedValue` (`JSONB` editor on `Space`), and `StagedChangesSummary`.
4. **Phase 4 — SQL Scratchpads & `tree-sitter-sql`:** Build `SqlTab` with local SQLite auto-persistence, statement boundary detection (`Cmd + Enter`), adaptive split (`Cmd + \`), and Smart Divider run history.
5. **Phase 5 — Structure View, Flame-Tree Explain & Guardrails:** Implement `Structure` mode (`pg_stat_user_indexes` telemetry + DDL migration diffing), `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` Flame-Tree view (`Cmd + E`), Timed Write Unlock, and AST pre-flight safety checks.