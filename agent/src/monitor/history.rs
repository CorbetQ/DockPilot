//! Keep the existing samples and baseline schema so either generation of
//! collector can read the other's history after migration or rollback.
use super::measure;
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::path::Path;

const FIELDS: [&str; 11] = [
    "cpu",
    "ram",
    "ramTotal",
    "disk",
    "diskTotal",
    "rx",
    "tx",
    "read",
    "write",
    "temp",
    "uptime",
];
const AVG: &str = "avg(cpu),avg(ram),avg(ramTotal),avg(disk),avg(diskTotal),avg(rx),avg(tx),avg(read),avg(write),avg(temp),avg(uptime)";
const DAY: i64 = 86400;

// The absolute peak and number of valid readings are independent of AVG.
// In particular an absent reading must not become a zero or a successful sample.
fn summary_sql() -> String {
    let metric = |agg: &str| {
        let fields = FIELDS
            .iter()
            .map(|k| format!("'{k}',{agg}({k})"))
            .collect::<Vec<_>>()
            .join(",");
        format!("json_object({fields},'ramPercent',{agg}(100.0*ram/NULLIF(ramTotal,0)))")
    };
    format!(
        "json_object('peak',{},'valid',{},'count',COUNT(*))",
        metric("MAX"),
        metric("COUNT")
    )
}

fn reader(path: &Path) -> Result<Option<Connection>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    Ok(Some(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?))
}

pub(super) fn latest(path: &Path) -> Result<Option<i64>> {
    let Some(db) = reader(path)? else {
        return Ok(None);
    };
    Ok(
        db.query_row("SELECT MAX(ts)*1000 FROM samples WHERE id=''", [], |row| {
            row.get(0)
        })?,
    )
}

pub(super) fn read(path: &Path, hours: f64, id: &str, now: i64) -> Result<Value> {
    let Some(db) = reader(path)? else {
        return Ok(json!([]));
    };
    let step = if hours <= 24. {
        60
    } else if hours <= 168. {
        900
    } else {
        3600
    };
    // Pre-upgrade consolidated hours have no recoverable peaks. Never
    // display their stored average as an observed maximum.
    let has_rollups = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='sample_rollups' AND type='table')",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    let old_summary = if has_rollups {
        "(SELECT summary FROM sample_rollups WHERE id=?1 AND ts=grouped.stamp)"
    } else {
        "NULL"
    };
    let mut statement = db.prepare(&format!(
        "WITH grouped AS (SELECT MIN(ts) stamp,{AVG},{} summary FROM samples
        WHERE id=?1 AND ts BETWEEN ?2 AND ?3 GROUP BY ts/?4)
        SELECT *, CASE WHEN stamp < COALESCE((SELECT rollup FROM baseline LIMIT 1),0)
            THEN {old_summary} ELSE summary END FROM grouped ORDER BY stamp",
        summary_sql()
    ))?;
    let rows = statement.query_map(
        params![id, now - (hours * 3600.) as i64, now, step],
        |row| {
            let aggregate=row.get::<_,Option<String>>(FIELDS.len()+2)?;
            let summary:Option<Value> = aggregate.as_deref().and_then(|text|serde_json::from_str(text).ok());
            let mut sample = json!({"time":row.get::<_, i64>(0)?*1000,"expectedSamples":step/60,"statistics":summary});
            for (i, key) in FIELDS.iter().enumerate() {
                sample[*key] = json!(row.get::<_, Option<f64>>(i + 1)?);
            }
            Ok(sample)
        },
    )?;
    Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
}

pub(super) fn record(path: &Path, raw: &Value) -> Result<()> {
    let mut db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS samples (
        id TEXT, ts INTEGER, cpu REAL, ram REAL, ramTotal REAL, disk REAL, diskTotal REAL,
        rx REAL, tx REAL, read REAL, write REAL, temp REAL, uptime REAL,
        PRIMARY KEY(id, ts)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS by_time ON samples(ts);
        CREATE TABLE IF NOT EXISTS sample_rollups (
            id TEXT, ts INTEGER, summary TEXT NOT NULL, PRIMARY KEY(id,ts)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS rollup_by_time ON sample_rollups(ts);
        CREATE TABLE IF NOT EXISTS baseline (data TEXT, rollup INTEGER);",
    )?;
    let (data, cursor): (String, i64) = tx
        .query_row("SELECT data,rollup FROM baseline LIMIT 1", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?
        .unwrap_or_default();
    let previous = serde_json::from_str(&data).unwrap_or(Value::Null);
    let samples = measure(raw, &previous, 180.);
    let ts = raw[""]["time"].as_i64().context("Horodatage manquant.")? / 1000;
    {
        let mut statement =
            tx.prepare("INSERT OR REPLACE INTO samples VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)")?;
        for (id, sample) in samples.as_object().context("Relevé manquant.")? {
            let [
                cpu,
                ram,
                total,
                disk,
                space,
                rx,
                tx,
                read,
                write,
                temp,
                uptime,
            ] = FIELDS.map(|k| sample[k].as_f64());
            statement.execute(params![
                id, ts, cpu, ram, total, disk, space, rx, tx, read, write, temp, uptime
            ])?;
        }
    }
    // Only completed hours leave the seven-day window. Move the cursor in
    // the same transaction so a power loss cannot leave a partial rollup.
    let cutoff = (ts - 7 * DAY).div_euclid(3600) * 3600;
    if cutoff > cursor {
        tx.execute(
            &format!(
                "INSERT OR REPLACE INTO sample_rollups SELECT id,ts/3600*3600,{}
                     FROM samples WHERE ts>=?1 AND ts<?2 GROUP BY id,ts/3600",
                summary_sql()
            ),
            params![cursor, cutoff],
        )?;
        tx.execute(
            &format!(
                "CREATE TEMP TABLE hourly AS SELECT id,ts/3600*3600,{AVG} FROM samples
            WHERE ts >= ?1 AND ts < ?2 GROUP BY id,ts/3600"
            ),
            params![cursor, cutoff],
        )?;
        tx.execute(
            "DELETE FROM samples WHERE ts >= ?1 AND ts < ?2",
            params![cursor, cutoff],
        )?;
        tx.execute("INSERT INTO samples SELECT * FROM hourly", [])?;
    }
    tx.execute("DELETE FROM baseline", [])?;
    tx.execute(
        "INSERT INTO baseline VALUES(?1,?2)",
        params![raw.to_string(), cursor.max(cutoff)],
    )?;
    tx.execute("DELETE FROM samples WHERE ts < ?1", [ts - 30 * DAY])?;
    tx.execute("DELETE FROM sample_rollups WHERE ts < ?1", [ts - 30 * DAY])?;
    tx.commit()?;
    Ok(())
}
