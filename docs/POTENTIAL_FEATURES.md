# Potential features

## TimescaleDB and PostGIS

- **Time-aware hypertable browsing:** detection and recent-time shortcuts support `timestamp with time zone` and UTC-interpreted `timestamp without time zone`. Add a custom range and consider support for date and integer time dimensions without assuming their units or time zone. Consider indexed newest-first ordering without assuming all hypertables have the same schema.
- **Hypertable details:** the table inspector shows time and space dimensions, chunk count, and whether compression is enabled on demand. Consider optional chunk-level compression details and policies if they prove useful.
- **PostGIS map view:** plot a bounded set of returned locations, with vessel identity and timestamp on selection. Preserve result scope and make any external map service explicit.
- **Continuous aggregates:** list and browse continuous aggregates alongside tables, with their source hypertable and available refresh information.

TimescaleDB and PostGIS are PostgreSQL extensions. Detect capabilities per connection and degrade gracefully when extensions, metadata views, permissions, or supported versions are unavailable. Avoid exact counts or unbounded geometry reads for large tables.
