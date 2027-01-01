//! Untrusted databases are opened only on a worker. No SQL from the UI,
//! extensions, attach, views, virtual tables or permanent writes.
use anyhow::{Context, Result, ensure};
mod export;
pub use export::export;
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
    pub named: Option<String>,
    pub filter: String,
    pub schema: bool,
    pub offset: usize,
    pub column: usize,
    pub sort: Option<(usize, bool)>,
}
#[derive(Default)]
pub struct Page {
    pub tables: Vec<String>,
    pub table: usize,
    pub schema: Option<Schema>,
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
pub fn extension(ext: &str) -> bool {
    matches!(
        ext,
        "sqlite" | "sqlite3" | "db" | "db3" | "gpkg" | "mbtiles" | "s3db" | "sl3"
    )
}
fn open(
    path: &Path,
    deadline: Duration,
    live: impl Fn() -> bool + Send + 'static,
) -> Result<Connection> {
    ensure!(live(), "Cancelled");
    ensure!(
        path.symlink_metadata()?.is_file(),
        "Select a regular SQLite database"
    );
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
    c.progress_handler(2048, Some(move || !live() || start.elapsed() > deadline))?;
    c.execute_batch("PRAGMA query_only=ON; PRAGMA cache_size=-1024; PRAGMA mmap_size=0; BEGIN;")?;
    Ok(c)
}
fn tables(c: &Connection) -> Result<Vec<String>> {
    // Read the built-in pragma directly. A table with a pragma_* name must
    // never shadow the table-valued function used to select trusted objects.
    let mut stmt = c.prepare("PRAGMA main.table_list")?;
    let mut rows = stmt.query([])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        if row.get_ref(0)?.as_str()? != "main" || row.get_ref(2)?.as_str()? != "table" {
            continue;
        }
        let name = row.get_ref(1)?.as_str()?;
        if name.starts_with("sqlite_") || name.len() > 1024 {
            continue;
        }
        result.push(name.to_owned());
        if result.len() == 4096 {
            break;
        }
    }
    result.sort_by_cached_key(|s| s.to_ascii_lowercase());
    Ok(result)
}
pub fn names(path: &Path) -> Result<Vec<String>> {
    let c = open(path, Duration::from_millis(750), || true)?;
    tables(&c)
}
#[derive(Default)]
pub struct Schema {
    pub fields: Vec<(String, String)>,
    pub indexes: Vec<(String, String)>,
    pub links: Vec<(String, String)>,
    pub sql: String,
}
struct Column {
    name: String,
    kind: String,
    pk: i64,
    required: bool,
    default: Option<String>,
}
fn columns(c: &Connection, table: &str) -> Result<Vec<Column>> {
    let mut stmt = c.prepare(&format!("PRAGMA main.table_xinfo({})", ident(table)))?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        if row.get::<_, i64>(6)? != 0 {
            continue;
        }
        let col = Column {
            name: row.get(1)?,
            kind: row.get(2)?,
            required: row.get(3)?,
            default: row.get(4)?,
            pk: row.get(5)?,
        };
        ensure!(
            col.name.len() <= 2048 && col.kind.len() <= 2048,
            "Unusually long column name or type"
        );
        out.push(col);
    }
    ensure!(!out.is_empty(), "No ordinary columns");
    Ok(out)
}
fn schema(c: &Connection, table: &str, cols: &[Column]) -> Result<Schema> {
    let mut s = Schema::default();
    for col in cols {
        let mut label = if col.kind.is_empty() {
            "Any".to_owned()
        } else {
            col.kind.clone()
        };
        if col.pk > 0 {
            label.push_str("  ·  Primary key");
        }
        if col.required {
            label.push_str("  ·  Required");
        }
        if let Some(v) = &col.default {
            label.push_str(&format!(
                "  ·  Default {}",
                v.chars().take(256).collect::<String>()
            ));
        }
        s.fields.push((col.name.clone(), label));
    }
    let mut stmt = c.prepare(&format!("PRAGMA main.index_list({})", ident(table)))?;
    let mut cursor = stmt.query([])?;
    while let Some(row) = cursor.next()? {
        let mut summary = if row.get::<_, bool>(2)? {
            "Unique"
        } else {
            "Index"
        }
        .to_owned();
        if row.get::<_, bool>(4)? {
            summary.push_str("  ·  Partial");
        }
        s.indexes.push((row.get(1)?, summary));
        if s.indexes.len() >= 256 {
            break;
        }
    }
    let mut stmt = c.prepare(&format!("PRAGMA main.foreign_key_list({})", ident(table)))?;
    let mut cursor = stmt.query([])?;
    while let Some(row) = cursor.next()? {
        let target: String = row.get(2)?;
        let from: String = row.get(3)?;
        let to: Option<String> = row.get(4)?;
        s.links.push((
            target,
            format!("{}  →  {}", from, to.as_deref().unwrap_or("Primary key")),
        ));
        if s.links.len() >= 256 {
            break;
        }
    }
    s.sql = c.query_row(
        "SELECT sql FROM main.sqlite_schema WHERE type='table' AND name=?1",
        [table],
        |r| r.get(0),
    )?;
    ensure!(s.sql.len() <= 1 << 20, "Unusually large table definition");
    Ok(s)
}
fn predicate(cols: &[Column], filter: &str) -> Result<String> {
    if filter.is_empty() {
        return Ok("1".to_owned());
    }
    ensure!(filter.len() <= 4096, "Shorten the filter");
    ensure!(
        cols.len() <= 256,
        "Row filtering supports up to 256 columns"
    );
    // Build a balanced expression to stay below the defensive depth limit.
    // Only identifiers from table_xinfo are quoted. User text is always bound.
    let mut tests = cols.iter().map(|col| {
        let name = ident(&col.name);
        format!("CASE WHEN typeof({name}) IN ('integer','real','text') THEN instr(lower({name}), lower(?3))>0 END")
    }).collect::<Vec<_>>();
    while tests.len() > 1 {
        tests = tests
            .chunks(2)
            .map(|chunk| format!("({})", chunk.join(" OR ")))
            .collect()
    }
    tests.pop().context("No columns to search")
}
pub fn read(
    path: &Path,
    request: &Request,
    live: impl Fn() -> bool + Send + 'static,
) -> Result<Page> {
    let c = open(path, Duration::from_millis(750), live)?;
    let mut page = Page {
        tables: tables(&c)?,
        ..Default::default()
    };
    if page.tables.is_empty() {
        return Ok(page);
    }
    page.table = match request.named.as_ref() {
        Some(name) => page
            .tables
            .iter()
            .position(|t| t == name)
            .context("Table no longer exists")?,
        None => request.table,
    };
    let name = page
        .tables
        .get(page.table)
        .context("Table changed, refresh to continue")?;
    let cols = columns(&c, name)?;
    if request.schema {
        page.schema = Some(schema(&c, name, &cols)?);
        return Ok(page);
    }
    let condition = predicate(&cols, &request.filter)?;
    page.columns = cols
        .into_iter()
        .skip(request.column)
        .take(COLUMNS + 1)
        .map(|col| (col.name, col.kind))
        .collect();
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
        "SELECT {fields} FROM main.{} WHERE {condition}{sort} LIMIT ?1 OFFSET ?2",
        ident(name)
    ))?;
    ensure!(stmt.readonly());
    stmt.raw_bind_parameter(1, (ROWS + 1) as i64)?;
    stmt.raw_bind_parameter(2, i64::try_from(request.offset)?)?;
    if !request.filter.is_empty() {
        stmt.raw_bind_parameter(3, &request.filter)?;
    }
    let mut cursor = stmt.raw_query();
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
    fn structure_and_literal_filter_across_column_pages() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("sample.db");
        let c = Connection::open(&path)?;
        let fields = (0..96)
            .map(|j| format!("field{j} TEXT"))
            .collect::<Vec<_>>()
            .join(",");
        c.execute_batch(&format!(r#"CREATE TABLE tracks(id INTEGER PRIMARY KEY, name TEXT NOT NULL DEFAULT 'Unknown', {fields}, album REFERENCES albums(id));
        CREATE INDEX by_name ON tracks(name);
        CREATE TABLE albums(id INTEGER PRIMARY KEY);
        INSERT INTO tracks(id,name,field95) VALUES (1,'Song','%_ special'),(2,'Other','match');
        CREATE TABLE pragma_table_list(dummy TEXT);"#))?;
        drop(c);
        let mut request = Request {
            named: Some("tracks".to_owned()),
            schema: true,
            ..Default::default()
        };
        let page = read(&path, &request, || true)?;
        let schema = page.schema.unwrap();
        assert_eq!(schema.fields.len(), 99);
        assert!(schema.fields[0].1.contains("Primary key"));
        assert!(schema.fields[1].1.contains("Required"));
        assert!(schema.sql.contains("CREATE TABLE"));
        assert_eq!(schema.indexes[0].0, "by_name");
        assert_eq!(schema.links[0].0, "albums");
        request.schema = false;
        request.filter = "%_ SpEciAL".into();
        let page = read(&path, &request, || true)?;
        assert!(page.more_columns);
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0][1].value, "Song");
        request.filter = "irrelevant' OR 1=1 --".into();
        assert!(read(&path, &request, || true)?.rows.is_empty());
        assert!(read(&path, &request, || false).is_err());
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
