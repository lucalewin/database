# Potential features

## TimescaleDB and PostGIS

- **Time-aware hypertable browsing:** detection and recent-time shortcuts for `timestamp with time zone` are started. Add a custom range and support other time-dimension types. Consider indexed newest-first ordering without assuming all hypertables have the same schema.
- **Hypertable details:** show time and space dimensions, chunk count, and available compression information in Explorer or a table inspector.
- **PostGIS map view:** plot a bounded set of returned locations, with vessel identity and timestamp on selection. Preserve result scope and make any external map service explicit.
- **Continuous aggregates:** list and browse continuous aggregates alongside tables, with their source hypertable and available refresh information.

TimescaleDB and PostGIS are PostgreSQL extensions. Detect capabilities per connection and degrade gracefully when extensions, metadata views, permissions, or supported versions are unavailable. Avoid exact counts or unbounded geometry reads for large tables.
