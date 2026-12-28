# sqlite3

One batch `SELECT` on an ordinary UTF-8 rowid table. Reads columns, literals, `*` and `COUNT`, with comparisons, `IS NULL`, `IN`, `LIKE`, `AND`, `OR`, rowid ordering and `LIMIT`/`OFFSET`. Seeks by rowid and single-column index. Records and buffered output are each limited to 16 MiB.

The reader takes SQLite's shared lock and rechecks the file, header and sidecars before releasing the result. Flags, terminal output, startup files, WAL, rollback journals, contention, unsupported schemas or values and uncertain query plans go to the original sqlite3 before reading stdin or writing anything. `BARE_ONLY=1` reports a handoff with status 125.
