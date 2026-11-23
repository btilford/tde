//! Reading another program's SQLite store: read-only, by named column, tolerant of
//! columns that are missing (the Hermes and opencode schemas grow often).

use std::collections::HashSet;
use std::path::Path;

use rusqlite::{Connection, OpenFlags};

use crate::AdapterError;

/// Open `path` read-only (`?mode=ro`): tde never writes an agent's store.
pub(crate) fn open_ro(path: &Path) -> rusqlite::Result<Connection> {
    let mut uri = String::from("file:");
    for c in path.to_string_lossy().chars() {
        match c {
            '%' => uri.push_str("%25"),
            '?' => uri.push_str("%3f"),
            '#' => uri.push_str("%23"),
            '\\' => uri.push('/'),
            c => uri.push(c),
        }
    }
    uri.push_str("?mode=ro");
    let conn = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    // The agent may be writing; wait briefly rather than fail on a lock.
    conn.busy_timeout(std::time::Duration::from_millis(500))?;
    Ok(conn)
}

/// The columns of `table`; empty when it does not exist.
pub(crate) fn columns(conn: &Connection, table: &str) -> rusqlite::Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let names = stmt
        .query_map([table], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    Ok(names)
}

/// `col` when the table has it, else `NULL`, so a missing column reads as absent.
pub(crate) fn col<'a>(cols: &HashSet<String>, name: &'a str) -> &'a str {
    if cols.contains(name) { name } else { "NULL" }
}

/// A SQLite error as an adapter error of `adapter`.
pub(crate) fn error(adapter: &str, path: &Path, e: &rusqlite::Error) -> AdapterError {
    AdapterError::Parse {
        adapter: adapter.to_owned(),
        message: format!("{}: {e}", path.display()),
    }
}
