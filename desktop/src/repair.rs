//! Rebuild a plaintext database into a fresh one, skipping tables/indexes that
//! SQLite cannot read (e.g. QQ's occasionally inconsistent message index).

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::path::Path;
use std::time::Duration;

/// Copy rows of a table whose b-tree is partially corrupt by walking the
/// INTEGER PRIMARY KEY (rowid) index in adaptive chunks.
fn salvage_table(dst: &Connection, name: &str) -> Result<u64, String> {
    let q = name.replace('"', "\"\"");
    let mut span: i64 = 1_000;
    let mut cursor: i64 = {
        let mut lo: i64 = i64::MIN;
        loop {
            let next: Option<i64> = dst
                .query_row(
                    &format!(
                        "SELECT rowid FROM src.\"{q}\" WHERE rowid >= ?1 ORDER BY rowid LIMIT 1"
                    ),
                    [lo],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            match next {
                Some(v) => break v,
                None => {
                    if lo == 0 {
                        return Ok(0);
                    }
                    lo = i64::MAX;
                }
            }
        }
    };
    let mut total: u64 = 0;
    loop {
        // Make sure cursor points at an existing row.
        let next: Option<i64> = dst
            .query_row(
                &format!("SELECT rowid FROM src.\"{q}\" WHERE rowid >= ?1 ORDER BY rowid LIMIT 1"),
                [cursor],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(cursor_row) = next else { break };
        cursor = cursor_row;
        let hi = cursor.saturating_add(span);
        let stmt = format!(
            "INSERT INTO main.\"{q}\" SELECT * FROM src.\"{q}\" WHERE rowid >= ?1 AND rowid <= ?2"
        );
        match dst.execute(&stmt, rusqlite::params![cursor, hi]) {
            Ok(n) => {
                total += n as u64;
                span = (span * 2).min(200_000);
                cursor = hi.saturating_add(1);
            }
            Err(_) => {
                if span <= 1 {
                    cursor = cursor.saturating_add(1);
                } else {
                    span = (span / 2).max(1);
                }
            }
        }
    }
    Ok(total)
}
/// Copy readable tables into `dst`, best-effort recreate indexes/views/triggers.
/// Returns `(tables_copied, objects_skipped)`.
pub fn repair_db(
    src: &Path,
    dst: &Path,
    log: &mut dyn FnMut(String),
) -> Result<(usize, usize), String> {
    let src_conn = Connection::open_with_flags(src, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("open {}: {}", src.display(), e))?;
    let _ = src_conn.busy_timeout(Duration::from_secs(10));

    let mut copied = 0usize;
    let mut skipped = 0usize;

    let tables: Vec<(String, String)> = {
        let mut stmt = src_conn
            .prepare(
                "SELECT name, COALESCE(sql, '') FROM sqlite_master \
                 WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;
        let out: Vec<(String, String)> = rows.filter_map(|r| r.ok()).collect();
        out
    };

    if dst.exists() {
        std::fs::remove_file(dst).map_err(|e| e.to_string())?;
    }
    let dst_conn = Connection::open(dst).map_err(|e| e.to_string())?;
    let _ = dst_conn.busy_timeout(Duration::from_secs(10));
    dst_conn
        .execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")
        .map_err(|e| e.to_string())?;
    dst_conn
        .execute(
            "ATTACH DATABASE ?1 AS src",
            rusqlite::params![src.to_string_lossy().to_string()],
        )
        .map_err(|e| e.to_string())?;

    for (name, sql) in &tables {
        let lname = name.to_lowercase();
        let schema = sql.to_uppercase();
        let virtual_like = schema.contains("VIRTUAL")
            || lname.contains("_fts")
            || lname.starts_with("fts")
            || lname.contains("_docsize")
            || lname.contains("_config")
            || lname.contains("_segments")
            || lname.contains("_segdir");
        if sql.is_empty() || virtual_like {
            log(format!("skip {} (virtual/unknown schema)", name));
            skipped += 1;
            continue;
        }
        if let Err(e) = dst_conn.execute_batch(sql) {
            log(format!("skip {} (create: {})", name, e));
            skipped += 1;
            continue;
        }
        let quoted = name.replace('"', "\"\"");
        let insert = format!(
            "INSERT INTO main.\"{q}\" SELECT * FROM src.\"{q}\"",
            q = quoted
        );
        match dst_conn.execute(&insert, []) {
            Ok(rows) => {
                copied += 1;
                log(format!("copied {} ({} rows)", name, rows));
            }
            Err(e) => {
                log(format!("chunked copy for {} ({})", name, e));
                match salvage_table(&dst_conn, name) {
                    Ok(n) => {
                        copied += 1;
                        log(format!("salvaged {} ({} rows total)", name, n));
                    }
                    Err(e2) => {
                        log(format!("skip {} (copy: {} / salvage: {})", name, e, e2));
                        skipped += 1;
                        let _ = dst_conn.execute(&format!("DROP TABLE main.\"{quoted}\""), []);
                    }
                }
            }
        }
    }

    let secondary: Vec<(String, String, String)> = {
        let mut stmt = src_conn
            .prepare(
                "SELECT type, name, COALESCE(sql, '') FROM sqlite_master \
                 WHERE type IN ('index', 'view', 'trigger') AND sql IS NOT NULL",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        let out: Vec<(String, String, String)> = rows.filter_map(|r| r.ok()).collect();
        out
    };
    for (kind, name, sql) in secondary {
        match dst_conn.execute_batch(&sql) {
            Ok(()) => log(format!("recreated {} {}", kind, name)),
            Err(e) => {
                log(format!("skip {} {}: {}", kind, name, e));
                skipped += 1;
            }
        }
    }

    let _ = dst_conn.execute_batch("DETACH DATABASE src");
    let check: String = dst_conn
        .query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))
        .unwrap_or_else(|e| format!("error: {e}"));
    log(format!("integrity_check: {}", check));
    Ok((copied, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repairs_simple_database() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.db");
        {
            let c = Connection::open(&src).unwrap();
            c.execute_batch(
                "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT);\
                 CREATE INDEX t_v ON t(v);",
            )
            .unwrap();
            c.execute("INSERT INTO t VALUES (1, 'x')", []).unwrap();
            c.execute("INSERT INTO t VALUES (2, 'y')", []).unwrap();
        }
        let dst = dir.path().join("b.db");
        let mut logs = Vec::new();
        let (copied, _) = repair_db(&src, &dst, &mut |s| logs.push(s)).unwrap();
        assert!(copied >= 1);
        let c = Connection::open(&dst).unwrap();
        let n: i64 = c
            .query_row("SELECT count(*) FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2);
        let idx: i64 = c
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='index' AND name='t_v'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 1);
    }
}
