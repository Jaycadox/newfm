//! Stream an ordinary table using one read transaction. The converter owns
//! the temporary file, cancellation, final sync and no-replace publication.
use super::*;
use crate::job::Progress;
use std::{
    fs::File,
    io::{BufWriter, Write},
};

fn hex(blob: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    let mut text = String::with_capacity(2 * blob.len());
    for &b in blob {
        text.push(DIGITS[(b >> 4) as usize] as char);
        text.push(DIGITS[(b & 15) as usize] as char);
    }
    text
}

fn json(v: ValueRef<'_>) -> Result<serde_json::Value> {
    use serde_json::{Value, json};
    Ok(match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(v) => v.into(),
        ValueRef::Real(v) if v.is_finite() => v.into(),
        ValueRef::Real(v) => v.to_string().into(),
        ValueRef::Text(v) => std::str::from_utf8(v)
            .context("Invalid UTF-8 text in SQLite")?
            .into(),
        ValueRef::Blob(v) => json!({"$hex":hex(v)}),
    })
}

pub fn export(
    input: &Path,
    output: &Path,
    table: &str,
    filter: &str,
    format: &str,
    progress: &Progress,
) -> Result<()> {
    let cancel = progress.clone();
    let c = open(input, Duration::from_secs(3600), move || {
        !cancel.cancelled()
    })?;
    ensure!(
        tables(&c)?.iter().any(|s| s == table),
        "Select an ordinary table in this database"
    );
    let cols = columns(&c, table)?;
    let fields = cols
        .iter()
        .map(|v| ident(&v.name))
        .collect::<Vec<_>>()
        .join(",");
    let mut query = c.prepare(&format!(
        "SELECT {fields} FROM main.{} WHERE {}",
        ident(table),
        predicate(&cols, filter)?
    ))?;
    ensure!(query.readonly());
    if !filter.is_empty() {
        query.raw_bind_parameter(3, filter)?;
    }
    let mut cursor = query.raw_query();
    let mut count = 0u64;
    let mut tick = Instant::now();
    let mut update = |n: u64| -> Result<()> {
        if n % 128 == 0 {
            progress.check()?;
            if tick.elapsed() > Duration::from_millis(125) {
                tick = Instant::now();
                progress.set(format!("Exporting · {n} rows"), 0.2)
            }
        }
        Ok(())
    };
    progress.set(format!("Reading {table}"), 0.1);
    let out = File::create_new(output)?;
    match format {
        "csv" | "tsv" => {
            let mut w = csv::WriterBuilder::new()
                .delimiter(if format == "tsv" { b'\t' } else { b',' })
                .from_writer(out);
            w.write_record(cols.iter().map(|col| &col.name))?;
            while let Some(row) = cursor.next()? {
                update(count)?;
                for i in 0..cols.len() {
                    match row.get_ref(i)? {
                        ValueRef::Null => w.write_field("")?,
                        ValueRef::Text(v) => w.write_field(v)?,
                        ValueRef::Integer(v) => w.write_field(v.to_string())?,
                        ValueRef::Real(v) => w.write_field(v.to_string())?,
                        ValueRef::Blob(b) => w.write_field(format!("0x{}", hex(b)))?,
                    }
                }
                w.write_record(None::<&[u8]>)?;
                count += 1;
            }
            w.flush()?;
        }
        "json" | "jsonl" => {
            let mut w = BufWriter::with_capacity(64 << 10, out);
            let array = format == "json";
            if array {
                w.write_all(b"[")?;
            }
            // Encode names once. Values are serialized one at a time, even on
            // a table with millions of records.
            let keys = cols
                .iter()
                .map(|c| serde_json::to_vec(&c.name))
                .collect::<serde_json::Result<Vec<_>>>()?;
            while let Some(row) = cursor.next()? {
                update(count)?;
                if array && count != 0 {
                    w.write_all(b",")?;
                }
                w.write_all(b"{")?;
                for (i, key) in keys.iter().enumerate() {
                    if i > 0 {
                        w.write_all(b",")?;
                    }
                    w.write_all(key)?;
                    w.write_all(b":")?;
                    serde_json::to_writer(&mut w, &json(row.get_ref(i)?)?)?;
                }
                w.write_all(b"}\n")?;
                count += 1;
            }
            if array {
                w.write_all(b"]\n")?;
            }
            w.flush()?;
        }
        _ => anyhow::bail!("Unsupported database export format"),
    }
    progress.check()?;
    progress.set(format!("Exported {count} rows"), 0.96);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn filtered_table_export_keeps_types_quotes_and_blob_bytes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let src = tmp.path().join("db.sqlite");
        let c = Connection::open(&src)?;
        c.execute_batch(
            r#"CREATE TABLE "a""b"("a""key" INTEGER UNIQUE, label TEXT, payload BLOB, num);
        INSERT INTO "a""b" VALUES (1,'Test,%_ item',X'00FA12',NULL),(2,'other',NULL,3.0);
        CREATE VIEW bad AS SELECT * FROM "a""b";"#,
        )?;
        drop(c);
        let initial = fs::read(&src)?;
        let json = tmp.path().join("out.json");
        let csv = tmp.path().join("out.csv");
        let progress = Progress::default();
        export(&src, &json, "a\"b", "%_", "json", &progress)?;
        let rows: serde_json::Value = serde_json::from_slice(&fs::read(json)?)?;
        assert_eq!(
            rows,
            serde_json::json!([{"a\"key":1,"label":"Test,%_ item","payload":{"$hex":"00fa12"},"num":null}])
        );
        export(&src, &csv, "a\"b", "", "csv", &progress)?;
        let rows = csv::Reader::from_path(csv)?
            .records()
            .collect::<csv::Result<Vec<_>>>()?;
        assert_eq!(rows.len(), 2);
        assert_eq!(&rows[0][2], "0x00fa12");
        let other = tmp.path().join("other");
        assert!(export(&src, &other, "bad", "", "csv", &progress).is_err());
        assert!(!other.exists());
        assert_eq!(initial, fs::read(src)?);
        Ok(())
    }
}
