use crate::model::{
    AlertRecord, ArtifactKind, ArtifactRecord, MetricSummary, RestartMarker, RunDetail, RunRecord,
    RunStatus, Severity, SqlResult,
};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const SCHEMA_VERSION: i64 = 1;

pub struct Store {
    path: PathBuf,
    conn: Connection,
}

#[derive(Debug, Clone)]
pub struct SyncState {
    pub remote_size: u64,
    pub remote_mtime: Option<i64>,
    pub local_offset: u64,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("opening sqlite db {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;

        let store = Self {
            path: path.to_path_buf(),
            conn,
        };
        store.migrate()?;
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn total_changes(&self) -> u64 {
        self.conn.total_changes()
    }

    fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS schema_meta (
                key TEXT PRIMARY KEY,
                val TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS runs (
                id TEXT PRIMARY KEY,
                source TEXT NOT NULL,
                name TEXT NOT NULL,
                relpath TEXT NOT NULL,
                uri TEXT NOT NULL,
                status TEXT NOT NULL,
                external_url TEXT,
                step_col TEXT NOT NULL DEFAULT 'step',
                last_step REAL,
                row_count INTEGER NOT NULL DEFAULT 0,
                restarts_json TEXT NOT NULL DEFAULT '[]',
                started_at TEXT,
                updated_at TEXT,
                last_sync_at TEXT,
                last_error TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_runs_source ON runs(source);
            CREATE INDEX IF NOT EXISTS idx_runs_status ON runs(status);
            CREATE INDEX IF NOT EXISTS idx_runs_updated ON runs(updated_at DESC);

            CREATE TABLE IF NOT EXISTS configs (
                run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
                key TEXT NOT NULL,
                val_json TEXT NOT NULL,
                val_num REAL,
                PRIMARY KEY (run_id, key)
            );
            CREATE INDEX IF NOT EXISTS idx_configs_key ON configs(key);

            CREATE TABLE IF NOT EXISTS latest_metrics (
                run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
                metric TEXT NOT NULL,
                last_step REAL NOT NULL,
                last_val REAL,
                min_val REAL,
                max_val REAL,
                ema_val REAL,
                has_nan INTEGER NOT NULL DEFAULT 0,
                count INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (run_id, metric)
            );
            CREATE INDEX IF NOT EXISTS idx_latest_metrics_run ON latest_metrics(run_id);

            CREATE TABLE IF NOT EXISTS artifacts (
                run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
                relpath TEXT NOT NULL,
                kind TEXT NOT NULL,
                size INTEGER NOT NULL,
                mtime INTEGER,
                inferred_step INTEGER,
                cached_path TEXT,
                PRIMARY KEY (run_id, relpath)
            );

            CREATE TABLE IF NOT EXISTS alerts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
                watcher TEXT NOT NULL,
                severity TEXT NOT NULL,
                dedupe_key TEXT NOT NULL,
                message TEXT NOT NULL,
                step REAL,
                created_at TEXT NOT NULL,
                acked INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_alerts_unacked ON alerts(acked, created_at DESC);

            CREATE TABLE IF NOT EXISTS sync_state (
                run_id TEXT NOT NULL,
                relpath TEXT NOT NULL,
                remote_size INTEGER NOT NULL DEFAULT 0,
                remote_mtime INTEGER,
                local_offset INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (run_id, relpath)
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS runs_fts USING fts5(
                run_id UNINDEXED,
                content
            );
            "#,
        )?;
        self.conn.execute(
            "INSERT OR REPLACE INTO schema_meta (key, val) VALUES ('version', ?1)",
            params![SCHEMA_VERSION.to_string()],
        )?;
        Ok(())
    }

    pub fn upsert_run(&self, r: &RunRecord) -> Result<()> {
        let restarts_json = serde_json::to_string(&r.restarts)?;
        self.conn.execute(
            r#"
            INSERT INTO runs (
                id, source, name, relpath, uri, status, external_url,
                step_col, last_step, row_count, restarts_json,
                started_at, updated_at, last_sync_at, last_error
            ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
            ON CONFLICT(id) DO UPDATE SET
                source=excluded.source,
                name=excluded.name,
                relpath=excluded.relpath,
                uri=excluded.uri,
                status=excluded.status,
                external_url=COALESCE(excluded.external_url, runs.external_url),
                step_col=excluded.step_col,
                last_step=COALESCE(excluded.last_step, runs.last_step),
                row_count=excluded.row_count,
                restarts_json=excluded.restarts_json,
                started_at=COALESCE(excluded.started_at, runs.started_at),
                updated_at=COALESCE(excluded.updated_at, runs.updated_at),
                last_sync_at=excluded.last_sync_at,
                last_error=excluded.last_error
            "#,
            params![
                r.id,
                r.source,
                r.name,
                r.relpath,
                r.uri,
                r.status.as_str(),
                r.external_url,
                r.step_col,
                r.last_step,
                r.row_count as i64,
                restarts_json,
                r.started_at.map(|d| d.to_rfc3339()),
                r.updated_at.map(|d| d.to_rfc3339()),
                r.last_sync_at.map(|d| d.to_rfc3339()),
                r.last_error,
            ],
        )?;
        Ok(())
    }

    pub fn replace_configs(&self, run_id: &str, cfg: &BTreeMap<String, Value>) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM configs WHERE run_id = ?1", params![run_id])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO configs (run_id, key, val_json, val_num) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (k, v) in cfg {
                let val_json = serde_json::to_string(v)?;
                let val_num = v.as_f64();
                stmt.execute(params![run_id, k, val_json, val_num])?;
            }
        }
        tx.commit()?;
        self.rebuild_fts_for_run(run_id)?;
        Ok(())
    }

    pub fn rebuild_fts_for_run(&self, run_id: &str) -> Result<()> {
        let meta: Option<(String, String, String)> = self
            .conn
            .query_row(
                "SELECT source, name, uri FROM runs WHERE id = ?1",
                params![run_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((source, name, uri)) = meta else {
            return Ok(());
        };
        let mut parts = vec![run_id.to_string(), source, name, uri];
        let mut stmt = self
            .conn
            .prepare("SELECT key, val_json FROM configs WHERE run_id = ?1")?;
        let rows = stmt.query_map(params![run_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (k, v) = row?;
            parts.push(format!("{k}={v}"));
        }
        let content = parts.join(" ");
        self.conn
            .execute("DELETE FROM runs_fts WHERE run_id = ?1", params![run_id])?;
        self.conn.execute(
            "INSERT INTO runs_fts (run_id, content) VALUES (?1, ?2)",
            params![run_id, content],
        )?;
        Ok(())
    }

    pub fn replace_latest_metrics(
        &self,
        run_id: &str,
        summaries: &BTreeMap<String, MetricSummary>,
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM latest_metrics WHERE run_id = ?1",
            params![run_id],
        )?;
        {
            let mut stmt = tx.prepare(
                r#"
                INSERT INTO latest_metrics (
                    run_id, metric, last_step, last_val, min_val, max_val, ema_val, has_nan, count
                ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
                "#,
            )?;
            for s in summaries.values() {
                stmt.execute(params![
                    run_id,
                    s.metric,
                    s.last_step,
                    opt_finite(s.last_val),
                    opt_finite(s.min_val),
                    opt_finite(s.max_val),
                    opt_finite(s.ema_val),
                    i64::from(s.has_nan),
                    s.count as i64,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn replace_artifacts(&self, run_id: &str, artifacts: &[ArtifactRecord]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let mut existing_cached: BTreeMap<String, String> = BTreeMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT relpath, cached_path FROM artifacts WHERE run_id = ?1 AND cached_path IS NOT NULL",
            )?;
            let rows = stmt.query_map(params![run_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (k, v) = row?;
                existing_cached.insert(k, v);
            }
        }
        tx.execute("DELETE FROM artifacts WHERE run_id = ?1", params![run_id])?;
        {
            let mut stmt = tx.prepare(
                r#"
                INSERT INTO artifacts (run_id, relpath, kind, size, mtime, inferred_step, cached_path)
                VALUES (?1,?2,?3,?4,?5,?6,?7)
                "#,
            )?;
            for a in artifacts {
                let cached = a
                    .cached_path
                    .as_ref()
                    .or_else(|| existing_cached.get(&a.relpath));
                stmt.execute(params![
                    run_id,
                    a.relpath,
                    a.kind.as_str(),
                    a.size as i64,
                    a.mtime,
                    a.inferred_step,
                    cached,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_artifact_cached(
        &self,
        run_id: &str,
        relpath: &str,
        cached_path: &str,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE artifacts SET cached_path = ?3 WHERE run_id = ?1 AND relpath = ?2",
            params![run_id, relpath, cached_path],
        )?;
        Ok(())
    }

    pub fn get_sync_state(&self, run_id: &str, relpath: &str) -> Result<Option<SyncState>> {
        self.conn
            .query_row(
                "SELECT remote_size, remote_mtime, local_offset FROM sync_state WHERE run_id = ?1 AND relpath = ?2",
                params![run_id, relpath],
                |r| {
                    Ok(SyncState {
                        remote_size: r.get::<_, i64>(0)? as u64,
                        remote_mtime: r.get(1)?,
                        local_offset: r.get::<_, i64>(2)? as u64,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn set_sync_state(&self, run_id: &str, relpath: &str, state: &SyncState) -> Result<()> {
        self.conn.execute(
            r#"
            INSERT INTO sync_state (run_id, relpath, remote_size, remote_mtime, local_offset)
            VALUES (?1,?2,?3,?4,?5)
            ON CONFLICT(run_id, relpath) DO UPDATE SET
                remote_size=excluded.remote_size,
                remote_mtime=excluded.remote_mtime,
                local_offset=excluded.local_offset
            "#,
            params![
                run_id,
                relpath,
                state.remote_size as i64,
                state.remote_mtime,
                state.local_offset as i64,
            ],
        )?;
        Ok(())
    }

    /// Insert an alert if no identical unacked `(run_id, watcher, dedupe_key)` exists within `dedupe_window_secs`.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_alert_deduped(
        &self,
        run_id: &str,
        watcher: &str,
        severity: Severity,
        dedupe_key: &str,
        message: &str,
        step: Option<f64>,
        dedupe_window_secs: i64,
    ) -> Result<Option<AlertRecord>> {
        let now = Utc::now();
        let cutoff = (now - chrono::Duration::seconds(dedupe_window_secs)).to_rfc3339();
        let existing: Option<i64> = self
            .conn
            .query_row(
                r#"
                SELECT id FROM alerts
                WHERE run_id = ?1 AND watcher = ?2 AND dedupe_key = ?3
                  AND acked = 0 AND created_at >= ?4
                LIMIT 1
                "#,
                params![run_id, watcher, dedupe_key, cutoff],
                |r| r.get(0),
            )
            .optional()?;
        if existing.is_some() {
            return Ok(None);
        }

        let created_str = now.to_rfc3339();
        self.conn.execute(
            r#"
            INSERT INTO alerts (run_id, watcher, severity, dedupe_key, message, step, created_at, acked)
            VALUES (?1,?2,?3,?4,?5,?6,?7,0)
            "#,
            params![
                run_id,
                watcher,
                severity.as_str(),
                dedupe_key,
                message,
                step,
                created_str,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        Ok(Some(AlertRecord {
            id,
            run_id: run_id.to_string(),
            watcher: watcher.to_string(),
            severity,
            dedupe_key: dedupe_key.to_string(),
            message: message.to_string(),
            step,
            created_at: now,
            acked: false,
        }))
    }

    pub fn ack_alert(&self, id: i64) -> Result<bool> {
        let changed = self
            .conn
            .execute("UPDATE alerts SET acked = 1 WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    pub fn list_alerts(
        &self,
        unacked_only: bool,
        run_id: Option<&str>,
    ) -> Result<Vec<AlertRecord>> {
        let mut sql = String::from(
            "SELECT id, run_id, watcher, severity, dedupe_key, message, step, created_at, acked FROM alerts WHERE 1=1",
        );
        let mut bind: Vec<String> = Vec::new();
        if unacked_only {
            sql.push_str(" AND acked = 0");
        }
        if let Some(rid) = run_id {
            bind.push(rid.to_string());
            sql.push_str(&format!(" AND run_id = ?{}", bind.len()));
        }
        sql.push_str(" ORDER BY created_at DESC LIMIT 200");

        let mut stmt = self.conn.prepare(&sql)?;
        let params_refs: Vec<&dyn rusqlite::ToSql> =
            bind.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
        let rows = stmt.query_map(params_refs.as_slice(), map_alert_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_runs(
        &self,
        source: Option<&str>,
        status: Option<RunStatus>,
        query: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RunRecord>> {
        let mut sql = String::from(
            r#"
            SELECT id, source, name, relpath, uri, status, external_url,
                   step_col, last_step, row_count, restarts_json,
                   started_at, updated_at, last_sync_at, last_error
            FROM runs
            WHERE 1=1
            "#,
        );
        let mut bind: Vec<String> = Vec::new();
        if let Some(s) = source {
            bind.push(s.to_string());
            sql.push_str(&format!(" AND source = ?{}", bind.len()));
        }
        if let Some(st) = status {
            bind.push(st.as_str().to_string());
            sql.push_str(&format!(" AND status = ?{}", bind.len()));
        }
        if let Some(q) = query {
            let trimmed = q.trim();
            if !trimmed.is_empty() {
                let fts_q = sanitize_fts_query(trimmed);
                bind.push(fts_q);
                sql.push_str(&format!(
                    " AND id IN (SELECT run_id FROM runs_fts WHERE runs_fts MATCH ?{})",
                    bind.len()
                ));
            }
        }
        sql.push_str(&format!(
            " ORDER BY (status = 'running') DESC, COALESCE(updated_at, last_sync_at, '') DESC LIMIT {}",
            limit.clamp(1, 1000)
        ));

        let mut stmt = self.conn.prepare(&sql)?;
        let params_refs: Vec<&dyn rusqlite::ToSql> =
            bind.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
        let rows = stmt.query_map(params_refs.as_slice(), map_run_row)?;
        let mut runs = Vec::new();
        for r in rows {
            let mut rec = r?;
            rec.latest_metrics = self.load_latest_metrics(&rec.id)?;
            runs.push(rec);
        }
        Ok(runs)
    }

    pub fn get_run(&self, id: &str) -> Result<Option<RunRecord>> {
        let rec = self
            .conn
            .query_row(
                r#"
                SELECT id, source, name, relpath, uri, status, external_url,
                       step_col, last_step, row_count, restarts_json,
                       started_at, updated_at, last_sync_at, last_error
                FROM runs WHERE id = ?1
                "#,
                params![id],
                map_run_row,
            )
            .optional()?;
        match rec {
            Some(mut r) => {
                r.latest_metrics = self.load_latest_metrics(&r.id)?;
                Ok(Some(r))
            }
            None => Ok(None),
        }
    }

    /// Resolve a run by exact ID, exact URI, or unique suffix (e.g. `mini2-clean`).
    pub fn resolve_run_id(&self, query: &str) -> Result<String> {
        if let Some(id) = self
            .conn
            .query_row(
                "SELECT id FROM runs WHERE id = ?1 OR uri = ?1 LIMIT 1",
                params![query],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return Ok(id);
        }

        let suffix = format!("%/{query}");
        let mut stmt = self.conn.prepare(
            "SELECT id FROM runs WHERE name = ?1 OR id LIKE ?2 ORDER BY updated_at DESC",
        )?;
        let matches: Vec<String> = stmt
            .query_map(params![query, suffix], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        match matches.len() {
            0 => bail!("run not found: {query}"),
            1 => Ok(matches.into_iter().next().unwrap()),
            _ => bail!("ambiguous run '{query}'; matches: {}", matches.join(", ")),
        }
    }

    pub fn get_run_detail(&self, id: &str) -> Result<Option<RunDetail>> {
        let Some(run) = self.get_run(id)? else {
            return Ok(None);
        };
        let config = self.load_config(id)?;
        let artifacts = self.load_artifacts(id)?;
        let alerts = self.list_alerts(false, Some(id))?;
        Ok(Some(RunDetail {
            run,
            config,
            artifacts,
            alerts,
        }))
    }

    pub fn load_config(&self, run_id: &str) -> Result<BTreeMap<String, Value>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, val_json FROM configs WHERE run_id = ?1 ORDER BY key")?;
        let rows = stmt.query_map(params![run_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut out = BTreeMap::new();
        for r in rows {
            let (k, raw) = r?;
            let val = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
            out.insert(k, val);
        }
        Ok(out)
    }

    pub fn load_latest_metrics(&self, run_id: &str) -> Result<BTreeMap<String, MetricSummary>> {
        let mut stmt = self.conn.prepare(
            r#"
            SELECT metric, last_step, last_val, min_val, max_val, ema_val, has_nan, count
            FROM latest_metrics WHERE run_id = ?1 ORDER BY metric
            "#,
        )?;
        let rows = stmt.query_map(params![run_id], |r| {
            Ok(MetricSummary {
                metric: r.get(0)?,
                last_step: r.get(1)?,
                last_val: r.get::<_, Option<f64>>(2)?.unwrap_or(f64::NAN),
                min_val: r.get::<_, Option<f64>>(3)?.unwrap_or(f64::NAN),
                max_val: r.get::<_, Option<f64>>(4)?.unwrap_or(f64::NAN),
                ema_val: r.get::<_, Option<f64>>(5)?.unwrap_or(f64::NAN),
                has_nan: r.get::<_, i64>(6)? != 0,
                count: r.get::<_, i64>(7)? as usize,
            })
        })?;
        let mut out = BTreeMap::new();
        for r in rows {
            let s = r?;
            out.insert(s.metric.clone(), s);
        }
        Ok(out)
    }

    pub fn load_artifacts(&self, run_id: &str) -> Result<Vec<ArtifactRecord>> {
        let mut stmt = self.conn.prepare(
            r#"
            SELECT relpath, kind, size, mtime, inferred_step, cached_path
            FROM artifacts WHERE run_id = ?1 ORDER BY kind, relpath
            "#,
        )?;
        let rows = stmt.query_map(params![run_id], |r| {
            Ok(ArtifactRecord {
                relpath: r.get(0)?,
                kind: ArtifactKind::parse(&r.get::<_, String>(1)?),
                size: r.get::<_, i64>(2)? as u64,
                mtime: r.get(3)?,
                inferred_step: r.get(4)?,
                cached_path: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Execute a safe read-only SQL query over `index.db`.
    pub fn query_readonly_sql(&self, sql: &str) -> Result<SqlResult> {
        let ro = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        ro.pragma_update(None, "query_only", "ON")?;
        let mut stmt = ro.prepare(sql).context("preparing sql query")?;
        let columns: Vec<String> = stmt
            .column_names()
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        let col_count = columns.len();
        let mut rows = Vec::new();
        let mut q = stmt.query([])?;
        while let Some(row) = q.next()? {
            let mut vals = Vec::with_capacity(col_count);
            for i in 0..col_count {
                let v = match row.get_ref(i)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(n) => Value::from(n),
                    ValueRef::Real(f) => serde_json::Number::from_f64(f)
                        .map(Value::Number)
                        .unwrap_or(Value::Null),
                    ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
                    ValueRef::Blob(b) => Value::String(format!("<blob {} bytes>", b.len())),
                };
                vals.push(v);
            }
            rows.push(vals);
            if rows.len() >= 1000 {
                break;
            }
        }
        Ok(SqlResult { columns, rows })
    }
}

fn opt_finite(v: f64) -> Option<f64> {
    if v.is_finite() { Some(v) } else { None }
}

fn parse_dt(s: Option<String>) -> Option<DateTime<Utc>> {
    s.and_then(|v| DateTime::parse_from_rfc3339(&v).ok())
        .map(|d| d.with_timezone(&Utc))
}

fn map_run_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RunRecord> {
    let restarts_json: String = r.get(10)?;
    let restarts: Vec<RestartMarker> = serde_json::from_str(&restarts_json).unwrap_or_default();
    Ok(RunRecord {
        id: r.get(0)?,
        source: r.get(1)?,
        name: r.get(2)?,
        relpath: r.get(3)?,
        uri: r.get(4)?,
        status: RunStatus::parse(&r.get::<_, String>(5)?),
        external_url: r.get(6)?,
        step_col: r.get(7)?,
        last_step: r.get(8)?,
        row_count: r.get::<_, i64>(9)? as usize,
        restarts,
        started_at: parse_dt(r.get(11)?),
        updated_at: parse_dt(r.get(12)?),
        last_sync_at: parse_dt(r.get(13)?),
        last_error: r.get(14)?,
        latest_metrics: BTreeMap::new(),
    })
}

fn map_alert_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AlertRecord> {
    let created: String = r.get(7)?;
    let created_at = DateTime::parse_from_rfc3339(&created)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    Ok(AlertRecord {
        id: r.get(0)?,
        run_id: r.get(1)?,
        watcher: r.get(2)?,
        severity: Severity::parse(&r.get::<_, String>(3)?),
        dedupe_key: r.get(4)?,
        message: r.get(5)?,
        step: r.get(6)?,
        created_at,
        acked: r.get::<_, i64>(8)? != 0,
    })
}

fn sanitize_fts_query(raw: &str) -> String {
    raw.split_whitespace()
        .map(|tok| {
            let clean = tok.replace('"', "");
            format!("\"{clean}\"*")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_round_trips_runs_fts_alerts_and_readonly_sql() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("index.db")).unwrap();
        let run = RunRecord {
            id: "athanor/mini2-clean".into(),
            source: "athanor".into(),
            name: "mini2-clean".into(),
            relpath: "mini2-clean".into(),
            uri: "local://athanor/mini2-clean".into(),
            status: RunStatus::Stopped,
            external_url: None,
            step_col: "update".into(),
            last_step: Some(2000.0),
            row_count: 2000,
            restarts: vec![],
            started_at: None,
            updated_at: Some(Utc::now()),
            last_sync_at: Some(Utc::now()),
            last_error: None,
            latest_metrics: BTreeMap::new(),
        };
        store.upsert_run(&run).unwrap();
        let mut cfg = BTreeMap::new();
        cfg.insert("hyper.lr".into(), Value::from(0.0003));
        store.replace_configs(&run.id, &cfg).unwrap();

        assert_eq!(
            store.resolve_run_id("mini2-clean").unwrap(),
            "athanor/mini2-clean"
        );
        let found = store.list_runs(None, None, Some("0.0003"), 10).unwrap();
        assert_eq!(found.len(), 1);

        let a1 = store
            .insert_alert_deduped(
                &run.id,
                "nan",
                Severity::Crit,
                "loss",
                "NaN in loss",
                Some(5.0),
                60,
            )
            .unwrap();
        assert!(a1.is_some());
        let a2 = store
            .insert_alert_deduped(
                &run.id,
                "nan",
                Severity::Crit,
                "loss",
                "NaN in loss",
                Some(6.0),
                60,
            )
            .unwrap();
        assert!(a2.is_none());

        let sql = store
            .query_readonly_sql("SELECT id, row_count FROM runs")
            .unwrap();
        assert_eq!(sql.rows.len(), 1);
        assert!(store.query_readonly_sql("DELETE FROM runs").is_err());
    }
}
