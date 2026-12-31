//! Untrusted databases are opened only on a worker. No SQL from the UI,
//! extensions, attach, views, virtual tables or permanent writes.
use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags, config::DbConfig, limits::Limit, types::ValueRef};
use std::{
    path::Path,
    time::{Duration, Instant},
};
pub const ROWS: usize = 96;
pub const COLUMNS: usize = 32;
pub const MAX_CELL: usize = 512;
#[derive(Clone, Default)]
pub struct Request {
    pub table: usize,
    pub offset: usize,
    pub column: usize,
    pub sort: Option<(usize, bool)>,
}
#[derive(Default)]
pub struct Page {
    pub tables: Vec<String>,
    pub columns: Vec<(String, String)>,
    pub rows: Vec<Vec<Cell>>,
    pub more: bool,
    pub more_columns: bool,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Cell {
    pub value: String,
    pub dim: bool,
}
fn ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
pub fn read(
    path: &Path,
    request: &Request,
    live: impl Fn() -> bool + Send + 'static,
) -> Result<Page> {
    let start = Instant::now();
    let c = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    c.busy_timeout(Duration::from_millis(60))?;
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false)?;
    c.set_limit(Limit::SQLITE_LIMIT_LENGTH, 16 * 1024 * 1024)?;
    c.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
    c.set_limit(Limit::SQLITE_LIMIT_SQL_LENGTH, 1 << 20)?;
    c.set_limit(Limit::SQLITE_LIMIT_EXPR_DEPTH, 64)?;
    c.progress_handler(
        2048,
        Some(move || !live() || start.elapsed() > Duration::from_millis(750)),
    )?;
    c.execute_batch("PRAGMA query_only=ON; PRAGMA cache_size=-1024; PRAGMA mmap_size=0; BEGIN;")?;
    let mut page = Page::default();
    let mut stmt=c.prepare("SELECT name FROM pragma_table_list WHERE schema = 'main' AND type='table' AND name NOT GLOB 'sqlite_*' AND length(name) <= 1024 ORDER BY name COLLATE NOCASE LIMIT 4096")?;
    page.tables = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<_>>()?;
    if page.tables.is_empty() {
        return Ok(page);
    }
    let name = page
        .tables
        .get(request.table)
        .ok_or_else(|| anyhow::anyhow!("Table changed, refresh to continue"))?;
    let mut stmt=c.prepare("SELECT name,type FROM pragma_table_xinfo(?1,'main') WHERE hidden=0 ORDER BY cid LIMIT ?2 OFFSET ?3")?;
    page.columns = stmt
        .query_map(
            rusqlite::params![name, (COLUMNS + 1) as i64, request.column as i64],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )?
        .collect::<rusqlite::Result<_>>()?;
    page.more_columns = page.columns.len() > COLUMNS;
    page.columns.truncate(COLUMNS);
    ensure!(!page.columns.is_empty(), "No ordinary columns");
    // Limit text in SQLite. length(blob) uses the record header even for a
    // multi-GB value, so we never copy a blob into the preview.
    let fields=page.columns.iter().map(|(name,_)|{
        let col=ident(name);
        format!("typeof({col}), CASE typeof({col}) WHEN 'blob' THEN length({col}) WHEN 'text' THEN substr({col},1,{}) ELSE {col} END",MAX_CELL+1)
    }).collect::<Vec<_>>().join(",");
    let sort = if let Some((col, down)) = request.sort
        && let Some((name, _)) = page.columns.get(col)
    {
        format!(
            " ORDER BY {} {}",
            ident(name),
            if down { "DESC" } else { "ASC" }
        )
    } else {
        String::new()
    };
    let mut stmt = c.prepare(&format!(
        "SELECT {fields} FROM main.{}{sort} LIMIT ?1 OFFSET ?2",
        ident(name)
    ))?;
    ensure!(stmt.readonly());
    let mut cursor = stmt.query([(ROWS + 1) as i64, request.offset as i64])?;
    while let Some(row) = cursor.next()? {
        if page.rows.len() == ROWS {
            page.more = true;
            break;
        }
        let mut cells = vec![];
        for j in 0..page.columns.len() {
            let ty = row.get_ref(2 * j)?.as_str()?;
            let v = row.get_ref(2 * j + 1)?;
            let value = match v {
                ValueRef::Null => "NULL".into(),
                ValueRef::Integer(size) if ty == "blob" => {
                    format!("BLOB · {}", crate::files::bytes(size as u64))
                }
                ValueRef::Integer(n) => n.to_string(),
                ValueRef::Real(v) => v.to_string(),
                ValueRef::Text(b) => {
                    let t = String::from_utf8_lossy(b);
                    let mut s: String = t.chars().take(MAX_CELL).collect();
                    if s.len() < t.len() {
                        s.push('…')
                    }
                    s
                }
                ValueRef::Blob(_) => "BLOB".into(),
            };
            cells.push(Cell {
                value,
                dim: matches!(ty, "null" | "blob"),
            });
        }
        page.rows.push(cells);
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_pages_and_quoted_names() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("data.db");
        let c = Connection::open(&file)?;
        c.execute_batch(r#"
          CREATE TABLE "one""table"("odd""name" INTEGER, bytes BLOB, note TEXT);
          INSERT INTO "one""table" VALUES (4,zeroblob(4000000),NULL),(3,NULL,'hi');
          CREATE VIEW not_run AS SELECT * FROM "one""table";
          CREATE TABLE two AS WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<105) SELECT x FROM n;
        "#)?;
        drop(c);
        let original = std::fs::read(&file)?;
        let p = read(
            &file,
            &Request {
                sort: Some((0, false)),
                ..Default::default()
            },
            || true,
        )?;
        assert_eq!(p.tables, ["one\"table", "two"]);
        assert_eq!(p.rows[0][0].value, "3");
        assert_eq!(p.rows[1][2].value, "NULL");
        assert!(p.rows[1][1].value.starts_with("BLOB"));
        let mut request = Request {
            table: 1,
            ..Default::default()
        };
        let p = read(&file, &request, || true)?;
        assert!(p.more);
        assert_eq!(p.rows.len(), ROWS);
        request.offset = ROWS;
        let p = read(&file, &request, || true)?;
        assert!(!p.more);
        assert_eq!(p.rows.len(), 105 - ROWS);
        assert_eq!(std::fs::read(&file)?, original);
        Ok(())
    }
    #[test]
    fn missing_path_is_not_created() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("missing.db");
        assert!(read(&path, &Request::default(), || true).is_err());
        assert!(!path.exists())
    }
}
