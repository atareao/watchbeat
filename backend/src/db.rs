use std::path::Path;

use anyhow::{Context, Result};
use chrono::Utc;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;

use crate::attribution;
use crate::models::{
    ApiKey, ApiKeyRow, CheckResult, DashboardStatus, Monitor, MonitorRow, MonitorSummary,
    MonitorWithSummaryRow, Notifier, NotifierRow, StatusPage, StatusPageRow, TimelineBucket,
    TimelinePoint, TimelinePointRow,
};

#[derive(Clone)]
pub struct Database {
    pool: SqlitePool,
    db_path: String,
}

/// Run an additive `ALTER TABLE ... ADD COLUMN` migration.
///
/// `duplicate column name` is the normal state from the second start onwards,
/// so it is only worth a debug line. Anything else is a real migration problem
/// and is logged instead of being silently swallowed.
async fn add_column_if_missing(pool: &SqlitePool, sql: &'static str, column: &str) {
    match sqlx::raw_sql(sql).execute(pool).await {
        Ok(_) => tracing::debug!(column, "added missing column"),
        Err(e) => {
            let message = e.to_string();
            if message.contains("duplicate column name") {
                tracing::debug!(column, "column already present");
            } else {
                tracing::warn!(column, error = %message, "additive migration failed");
            }
        }
    }
}

impl Database {
    pub async fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .context("Failed to create data directory")?;
        }

        let conn_opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
            .foreign_keys(true)
            .pragma("journal_size_limit", "65536")
            .pragma("cache_size", "-8000")
            .pragma("busy_timeout", "5000")
            .pragma("temp_store", "memory");

        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(conn_opts)
            .await
            .context("Failed to open SQLite database")?;

        // Tables (individual statements for SQLite compatibility)
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS monitors (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, monitor_type TEXT NOT NULL,
                target TEXT NOT NULL, config_json TEXT NOT NULL DEFAULT '{}',
                interval_seconds INTEGER NOT NULL DEFAULT 300, timeout_seconds INTEGER NOT NULL DEFAULT 30,
                enabled INTEGER NOT NULL DEFAULT 1, notifier_id TEXT,
                 confirmations_required INTEGER NOT NULL DEFAULT 0, failed_checks INTEGER NOT NULL DEFAULT 0,
                 tags TEXT NOT NULL DEFAULT '[]',
                 latency_threshold_ms INTEGER,
                 message_template_down TEXT,
                 message_template_latency TEXT,
                 message_template_up TEXT,
                 created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            )",
        )
        .execute(&pool)
        .await
        .context("Failed to create monitors table")?;

        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS checks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                monitor_id TEXT NOT NULL REFERENCES monitors(id) ON DELETE CASCADE,
                status TEXT NOT NULL, status_code INTEGER,
                response_time_ms INTEGER NOT NULL DEFAULT 0, error_message TEXT, checked_at TEXT NOT NULL,
                tls_cert_expires_at TEXT, tls_cert_days_left INTEGER, error_kind TEXT, network_health TEXT
            )",
        )
        .execute(&pool)
        .await
        .context("Failed to create checks table")?;
        // Idempotent migration: ensure network_health column exists for pre-existing DBs.
        // SQLite no soporta ALTER TABLE ... ADD COLUMN IF NOT EXISTS, así que comprobamos
        // la existencia mediante PRAGMA y añadimos la columna solo si falta.
        // Idempotent migration: ensure network_health column exists for pre-existing DBs.
        // SQLite no soporta ALTER TABLE ... ADD COLUMN IF NOT EXISTS, así que comprobamos
        // la existencia mediante PRAGMA y añadimos la columna solo si falta.
        let rows: Vec<(i64, String)> =
            sqlx::query_as("SELECT cid, name FROM pragma_table_info('checks') ORDER BY cid")
                .fetch_all(&pool)
                .await
                .unwrap();
        let columns: Vec<String> = rows.into_iter().map(|(_, name)| name).collect();
        if !columns.contains(&"network_health".to_string()) {
            sqlx::raw_sql("ALTER TABLE checks ADD COLUMN network_health TEXT")
                .execute(&pool)
                .await
                .context("Failed to add network_health column via migration")?;
        } else {
            tracing::debug!(
                column = "network_health",
                "column already present, skipping migration"
            );
        }

        // Single covering index for every per-monitor query (#33):
        //   - `get_checks` / `get_latest_check` / `get_timeline` (prefix + DESC order)
        //   - `get_checks_filtered` (status filter, no sort thanks to the DESC order)
        //   - `get_timeline_buckets` / `calculate_uptime` (covering: status + response_time_ms)
        // It subsumes the former `idx_checks_monitor` and `idx_checks_uptime`, which are
        // dropped below to avoid redundant write amplification.
        let timeline_index_created = sqlx::raw_sql(
            "CREATE INDEX IF NOT EXISTS idx_checks_timeline
             ON checks(monitor_id, checked_at DESC, status, response_time_ms)",
        )
        .execute(&pool)
        .await
        .is_ok();
        if timeline_index_created {
            // Only drop the legacy indexes once the replacement exists: dropping
            // them after a failed CREATE would leave the table without any
            // per-monitor index.
            let _ = sqlx::raw_sql("DROP INDEX IF EXISTS idx_checks_monitor")
                .execute(&pool)
                .await;
            let _ = sqlx::raw_sql("DROP INDEX IF EXISTS idx_checks_uptime")
                .execute(&pool)
                .await;
        } else {
            tracing::warn!("Failed to create idx_checks_timeline; keeping legacy checks indexes");
        }
        let _ =
            sqlx::raw_sql("CREATE INDEX IF NOT EXISTS idx_checks_checked_at ON checks(checked_at)")
                .execute(&pool)
                .await;
        let _ = sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS notifiers (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, notifier_type TEXT NOT NULL,
                config_json TEXT NOT NULL DEFAULT '{}', enabled INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            )",
        )
        .execute(&pool)
        .await;
        let _ = sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY, value TEXT NOT NULL
            )",
        )
        .execute(&pool)
        .await;
        let _ = sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS status_pages (
                id TEXT PRIMARY KEY, slug TEXT NOT NULL UNIQUE, title TEXT NOT NULL,
                description TEXT, monitors TEXT NOT NULL DEFAULT '[]',
                public INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            )",
        )
        .execute(&pool)
        .await;
        let _ = sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS monitor_notifiers (
                monitor_id TEXT NOT NULL REFERENCES monitors(id) ON DELETE CASCADE,
                notifier_id TEXT NOT NULL REFERENCES notifiers(id) ON DELETE CASCADE,
                PRIMARY KEY (monitor_id, notifier_id)
            )",
        )
        .execute(&pool)
        .await;
        let _ = sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS api_keys (
                id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, api_key TEXT NOT NULL UNIQUE,
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            )",
        )
        .execute(&pool)
        .await;

        // ALTER TABLE for existing DBs (ignore errors if columns already exist)
        let _ = sqlx::raw_sql(
            "ALTER TABLE monitors ADD COLUMN confirmations_required INTEGER NOT NULL DEFAULT 0",
        )
        .execute(&pool)
        .await;
        let _ = sqlx::raw_sql(
            "ALTER TABLE monitors ADD COLUMN failed_checks INTEGER NOT NULL DEFAULT 0",
        )
        .execute(&pool)
        .await;
        let _ = sqlx::raw_sql("ALTER TABLE monitors ADD COLUMN tags TEXT NOT NULL DEFAULT '[]'")
            .execute(&pool)
            .await;
        let _ = sqlx::raw_sql("ALTER TABLE monitors ADD COLUMN latency_threshold_ms INTEGER")
            .execute(&pool)
            .await;
        let _ = sqlx::raw_sql("ALTER TABLE monitors ADD COLUMN message_template_down TEXT")
            .execute(&pool)
            .await;
        let _ = sqlx::raw_sql("ALTER TABLE monitors ADD COLUMN message_template_latency TEXT")
            .execute(&pool)
            .await;
        let _ = sqlx::raw_sql("ALTER TABLE monitors ADD COLUMN message_template_up TEXT")
            .execute(&pool)
            .await;
        let _ = sqlx::raw_sql("ALTER TABLE monitors ADD COLUMN message_template_expiry TEXT")
            .execute(&pool)
            .await;

        // Heartbeat fields for monitors
        let _ = sqlx::raw_sql("ALTER TABLE monitors ADD COLUMN token TEXT")
            .execute(&pool)
            .await;
        let _ = sqlx::raw_sql("ALTER TABLE monitors ADD COLUMN grace_seconds INTEGER")
            .execute(&pool)
            .await;
        let _ = sqlx::raw_sql("ALTER TABLE monitors ADD COLUMN last_seen_at TEXT")
            .execute(&pool)
            .await;

        // Migrate heartbeats → monitors (idempotent: ignores if no heartbeats table)
        let _ = sqlx::raw_sql(
            "INSERT OR IGNORE INTO monitors (id, name, monitor_type, target, config_json, interval_seconds, timeout_seconds, enabled, notifier_id, token, grace_seconds, last_seen_at, created_at, updated_at) SELECT id, name, 'heartbeat', '', '{}', 300, 30, 1, notifier_id, token, grace_seconds, last_seen_at, created_at, updated_at FROM heartbeats"
        ).execute(&pool).await;

        // Drop heartbeats table (ignore if missing)
        let _ = sqlx::raw_sql("DROP TABLE IF EXISTS heartbeats")
            .execute(&pool)
            .await;
        let _ = sqlx::raw_sql("DROP INDEX IF EXISTS idx_heartbeats_name")
            .execute(&pool)
            .await;
        let _ = sqlx::raw_sql("DROP INDEX IF EXISTS idx_heartbeats_status")
            .execute(&pool)
            .await;

        // Unique indexes for name uniqueness (enforced at DB level)
        let _ =
            sqlx::raw_sql("CREATE UNIQUE INDEX IF NOT EXISTS idx_monitors_name ON monitors(name)")
                .execute(&pool)
                .await;
        let _ = sqlx::raw_sql(
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_notifiers_name ON notifiers(name)",
        )
        .execute(&pool)
        .await;
        let _ = sqlx::raw_sql(
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_status_pages_title ON status_pages(title)",
        )
        .execute(&pool)
        .await;

        // TLS certificate info for checks
        let _ = sqlx::raw_sql("ALTER TABLE checks ADD COLUMN tls_cert_expires_at TEXT")
            .execute(&pool)
            .await;
        let _ = sqlx::raw_sql("ALTER TABLE checks ADD COLUMN tls_cert_days_left INTEGER")
            .execute(&pool)
            .await;

        // Typed failure cause for checks (additive; NULL for healthy checks and
        // for rows predating the column).
        add_column_if_missing(
            &pool,
            "ALTER TABLE checks ADD COLUMN error_kind TEXT",
            "checks.error_kind",
        )
        .await;

        // Consolidated metrics table for pre-aggregated uptime/response data
        let _ = sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS consolidated_metrics (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                monitor_id TEXT NOT NULL,
                period TEXT NOT NULL,
                bucket_start TEXT NOT NULL,
                up_pct REAL NOT NULL DEFAULT 0.0,
                avg_response_time_ms REAL NOT NULL DEFAULT 0.0,
                count INTEGER NOT NULL DEFAULT 0,
                UNIQUE(monitor_id, period, bucket_start)
            )",
        )
        .execute(&pool)
        .await;
        let _ = sqlx::raw_sql(
            "CREATE INDEX IF NOT EXISTS idx_consolidated_lookup
             ON consolidated_metrics(monitor_id, period, bucket_start)",
        )
        .execute(&pool)
        .await;

        // Uptime cache table for fast dashboard loading
        tracing::info!("Creating monitor_uptime_cache table...");
        match sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS monitor_uptime_cache (
                monitor_id TEXT PRIMARY KEY REFERENCES monitors(id) ON DELETE CASCADE,
                uptime_7d REAL,
                uptime_30d REAL,
                computed_at TEXT NOT NULL
            )",
        )
        .execute(&pool)
        .await
        {
            Ok(_) => tracing::info!("monitor_uptime_cache table created/verified"),
            Err(e) => tracing::error!("Failed to create monitor_uptime_cache table: {}", e),
        }
        tracing::info!("Creating idx_uptime_cache_computed index...");
        match sqlx::raw_sql(
            "CREATE INDEX IF NOT EXISTS idx_uptime_cache_computed ON monitor_uptime_cache(computed_at)",
        )
        .execute(&pool)
        .await
        {
            Ok(_) => tracing::info!("idx_uptime_cache_computed index created/verified"),
            Err(e) => tracing::error!("Failed to create idx_uptime_cache_computed index: {}", e),
        }

        // Refresh planner statistics so SQLite picks the covering index (#33).
        // `ANALYZE` is cheap on an empty/small DB and idempotent.
        let _ = sqlx::raw_sql("ANALYZE").execute(&pool).await;

        Ok(Self {
            pool,
            db_path: path.to_string_lossy().to_string(),
        })
    }

    // ───── Monitors ─────

    pub async fn list_monitors(&self) -> Result<Vec<Monitor>> {
        let rows = sqlx::query_as::<_, MonitorRow>(
            "SELECT id, name, monitor_type, target, config_json, interval_seconds, \
             timeout_seconds, enabled, notifier_id, confirmations_required, failed_checks, tags, \
             latency_threshold_ms, message_template_down, message_template_latency, \
             message_template_up, message_template_expiry, token, grace_seconds, last_seen_at, created_at, updated_at FROM monitors ORDER BY name",
        )
        .fetch_all(&self.pool)
        .await
        .context("Failed to list monitors")?;
        Ok(rows.into_iter().map(Monitor::from).collect())
    }

    pub async fn list_monitors_paginated(
        &self,
        page: i64,
        per_page: i64,
        search: Option<&str>,
        filter_type: Option<&str>,
        filter_status: Option<&str>,
    ) -> Result<(Vec<Monitor>, i64, Vec<MonitorSummary>)> {
        let offset = (page - 1) * per_page;

        // Build dynamic WHERE clause for monitors table
        let mut conditions: Vec<String> = Vec::new();
        let mut bindings: Vec<String> = Vec::new();

        if let Some(q) = search.filter(|s| !s.is_empty()) {
            conditions.push("(m.name LIKE ?1 OR m.target LIKE ?1)".to_string());
            bindings.push(format!("%{}%", q));
        }
        if let Some(t) = filter_type.filter(|s| !s.is_empty()) {
            let idx = bindings.len() + 1;
            conditions.push(format!("m.monitor_type = ?{}", idx));
            bindings.push(t.to_string());
        }
        // Status filter will be applied after the CTE join on lc.status
        if let Some(s) = filter_status.filter(|s| !s.is_empty()) {
            let idx = bindings.len() + 1;
            conditions.push(format!("lc.status = ?{}", idx));
            bindings.push(s.to_string());
        }

        let monitor_where = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };

        // CTE to get latest check per monitor using ROW_NUMBER()
        // Replaces: LEFT JOIN checks c ON c.id = (SELECT id FROM checks WHERE monitor_id = m.id ORDER BY checked_at DESC LIMIT 1)
        const LATEST_CHECKS_CTE: &str = "WITH latest_checks AS (
            SELECT monitor_id, status, response_time_ms, checked_at,
            ROW_NUMBER() OVER (PARTITION BY monitor_id ORDER BY checked_at DESC) AS rn
            FROM checks
            ) ";

        let base_query = format!(
            "{}SELECT m.id, m.name, m.monitor_type, m.target, m.config_json, \
             m.interval_seconds, m.timeout_seconds, m.enabled, m.notifier_id, \
             m.confirmations_required, m.failed_checks, m.tags, \
             m.latency_threshold_ms, m.message_template_down, m.message_template_latency, \
             m.message_template_up, m.message_template_expiry, m.token, m.grace_seconds, m.last_seen_at, m.created_at, m.updated_at, \
             lc.status AS last_status, lc.response_time_ms AS last_response_time_ms, \
             lc.checked_at AS last_checked_at \
             FROM monitors m \
             LEFT JOIN latest_checks lc ON lc.monitor_id = m.id AND lc.rn = 1 \
             {}",
            LATEST_CHECKS_CTE, monitor_where
        );

        let count_query = format!(
            "{}SELECT COUNT(*) FROM monitors m \
             LEFT JOIN latest_checks lc ON lc.monitor_id = m.id AND lc.rn = 1 \
             {}",
            LATEST_CHECKS_CTE, monitor_where
        );

        let order_query = format!("{} ORDER BY m.name LIMIT ? OFFSET ?", base_query);

        // Execute count query
        let mut count_stmt = sqlx::query_as::<_, (i64,)>(sqlx::AssertSqlSafe(count_query.as_str()));
        for val in &bindings {
            count_stmt = count_stmt.bind(val);
        }
        let total: (i64,) = count_stmt
            .fetch_one(&self.pool)
            .await
            .context("Failed to count monitors")?;

        // Execute data query
        let mut stmt =
            sqlx::query_as::<_, MonitorWithSummaryRow>(sqlx::AssertSqlSafe(order_query.as_str()));
        for val in &bindings {
            stmt = stmt.bind(val);
        }
        stmt = stmt.bind(per_page).bind(offset);
        let rows = stmt
            .fetch_all(&self.pool)
            .await
            .context("Failed to list monitors (paginated)")?;

        // Convert rows to Monitor and MonitorSummary
        let mut monitors = Vec::with_capacity(rows.len());
        let mut summaries = Vec::with_capacity(rows.len());
        let mut monitor_ids = Vec::with_capacity(rows.len());

        for row in rows {
            let last_status = row.last_status.clone();
            let last_response_time_ms = row.last_response_time_ms;
            let last_checked_at = row.last_checked_at.clone();
            let m: Monitor = row.into();
            monitor_ids.push(m.id.clone());
            let summary = MonitorSummary {
                id: m.id.clone(),
                name: m.name.clone(),
                monitor_type: m.monitor_type.clone(),
                target: m.target.clone(),
                enabled: m.enabled,
                last_status,
                last_response_time_ms: last_response_time_ms.map(|v| v as u64),
                last_checked_at,
                uptime_7d: None,
                uptime_30d: None,
                token: m.token.clone(),
                grace_seconds: m.grace_seconds,
                last_seen_at: m.last_seen_at.clone(),
            };
            monitors.push(m);
            summaries.push(summary);
        }

        // Uptime: try cache first, fallback to on-demand compute if cache is stale/missing
        if !monitor_ids.is_empty() {
            // Fetch cache entries for these monitors
            let cache = self
                .get_uptime_cache(&monitor_ids.iter().map(|s| s.as_str()).collect::<Vec<_>>())
                .await?;
            let now = Utc::now();
            let stale_threshold = chrono::Duration::minutes(10); // consider stale after 10 minutes

            let mut missing_or_stale: Vec<&str> = Vec::new();

            for (i, s) in summaries.iter_mut().enumerate() {
                let mid = &monitor_ids[i];
                if let Some((cached_7d, cached_30d, computed_at_str)) = cache.get(mid) {
                    // Parse computed_at and check staleness
                    if let Ok(computed_at) = chrono::DateTime::parse_from_rfc3339(computed_at_str) {
                        let age = now - computed_at.with_timezone(&chrono::Utc);
                        if age <= stale_threshold {
                            // Cache is fresh, use it
                            s.uptime_7d = *cached_7d;
                            s.uptime_30d = *cached_30d;
                            continue;
                        }
                    }
                }
                // Cache miss or stale
                missing_or_stale.push(mid);
            }

            // Compute uptime on-demand for missing/stale monitors
            if !missing_or_stale.is_empty() {
                let computed = self.batch_calculate_uptime(&missing_or_stale).await?;
                // Update summaries with computed values
                for (i, s) in summaries.iter_mut().enumerate() {
                    let mid = &monitor_ids[i];
                    if missing_or_stale.contains(&mid.as_str()) {
                        if let Some((u7, u30)) = computed.get(mid) {
                            s.uptime_7d = *u7;
                            s.uptime_30d = *u30;
                        }
                    }
                }
                // Async update cache in background (fire-and-forget)
                // Need owned strings for the 'static lifetime required by tokio::spawn
                let entries: Vec<(String, Option<f64>, Option<f64>)> = missing_or_stale
                    .iter()
                    .filter_map(|mid| {
                        computed
                            .get(*mid)
                            .map(|(u7, u30)| (mid.to_string(), *u7, *u30))
                    })
                    .collect();
                if !entries.is_empty() {
                    let db_clone = self.clone();
                    tokio::spawn(async move {
                        let _ = db_clone.upsert_uptime_cache(&entries).await;
                    });
                }
            }
        }

        Ok((monitors, total.0, summaries))
    }

    /// Calculate uptime for a batch of monitors in two aggregate queries
    /// (one per period, restricted to the requested ids via `IN (?1..?N)`)
    /// instead of two queries per monitor. Every requested id is present in
    /// the result, defaulting to `(None, None)` when a monitor has no valid
    /// (non-`indeterminate`) checks in the window.
    async fn batch_calculate_uptime(
        &self,
        monitor_ids: &[&str],
    ) -> Result<std::collections::HashMap<String, (Option<f64>, Option<f64>)>> {
        use std::collections::HashMap;
        let mut result: HashMap<String, (Option<f64>, Option<f64>)> = monitor_ids
            .iter()
            .map(|id| (id.to_string(), (None, None)))
            .collect();
        if monitor_ids.is_empty() {
            return Ok(result);
        }

        let cutoff_7d = (Utc::now() - chrono::Duration::days(7)).to_rfc3339();
        let cutoff_30d = (Utc::now() - chrono::Duration::days(30)).to_rfc3339();

        // Dynamic IN list: ?1..?N for the ids, ?(N+1) for the cutoff.
        let placeholders: Vec<String> =
            (1..=monitor_ids.len()).map(|i| format!("?{}", i)).collect();
        let cutoff_param = monitor_ids.len() + 1;
        let uptime_sql = format!(
            "SELECT monitor_id, CAST(COUNT(*) AS INTEGER) AS total, \
             CAST(SUM(CASE WHEN status='up' THEN 1 ELSE 0 END) AS INTEGER) AS up_count \
             FROM checks WHERE monitor_id IN ({}) AND checked_at>=?{} \
             AND status IN ('up','warning','down','error') \
             GROUP BY monitor_id",
            placeholders.join(","),
            cutoff_param
        );

        let agg = |rows: Vec<(String, i64, i64)>| -> HashMap<String, Option<f64>> {
            rows.into_iter()
                .map(|(id, total, up)| {
                    let uptime = if total > 0 {
                        Some(up as f64 / total as f64 * 100.0)
                    } else {
                        None
                    };
                    (id, uptime)
                })
                .collect()
        };

        let mut stmt_7d =
            sqlx::query_as::<_, (String, i64, i64)>(sqlx::AssertSqlSafe(uptime_sql.as_str()));
        for &id in monitor_ids {
            stmt_7d = stmt_7d.bind(id);
        }
        stmt_7d = stmt_7d.bind(&cutoff_7d);
        let rows_7d = stmt_7d
            .fetch_all(&self.pool)
            .await
            .context("Failed to calculate 7d uptime")?;
        let u7_map = agg(rows_7d);

        let mut stmt_30d =
            sqlx::query_as::<_, (String, i64, i64)>(sqlx::AssertSqlSafe(uptime_sql.as_str()));
        for &id in monitor_ids {
            stmt_30d = stmt_30d.bind(id);
        }
        stmt_30d = stmt_30d.bind(&cutoff_30d);
        let rows_30d = stmt_30d
            .fetch_all(&self.pool)
            .await
            .context("Failed to calculate 30d uptime")?;
        let u30_map = agg(rows_30d);

        for &id in monitor_ids {
            let u7 = u7_map.get(id).copied().flatten();
            let u30 = u30_map.get(id).copied().flatten();
            result.insert(id.to_string(), (u7, u30));
        }

        Ok(result)
    }

    /// Fetch uptime cache entries for the given monitor IDs.
    /// Returns a map of monitor_id -> (uptime_7d, uptime_30d, computed_at).
    pub async fn get_uptime_cache(
        &self,
        monitor_ids: &[&str],
    ) -> Result<std::collections::HashMap<String, (Option<f64>, Option<f64>, String)>> {
        use std::collections::HashMap;
        let mut result = HashMap::new();
        if monitor_ids.is_empty() {
            return Ok(result);
        }

        let placeholders: Vec<String> =
            (1..=monitor_ids.len()).map(|i| format!("?{}", i)).collect();
        let in_clause = placeholders.join(",");

        let sql = format!(
            "SELECT monitor_id, uptime_7d, uptime_30d, computed_at \
             FROM monitor_uptime_cache \
             WHERE monitor_id IN ({})",
            in_clause
        );
        let mut query = sqlx::query_as::<_, (String, Option<f64>, Option<f64>, String)>(
            sqlx::AssertSqlSafe(sql.as_str()),
        );
        for id in monitor_ids {
            query = query.bind(id);
        }
        let rows = query
            .fetch_all(&self.pool)
            .await
            .context("Failed to fetch uptime cache")?;

        for (id, u7, u30, computed_at) in rows {
            result.insert(id, (u7, u30, computed_at));
        }

        Ok(result)
    }

    /// Upsert uptime cache entries for multiple monitors.
    pub async fn upsert_uptime_cache(
        &self,
        entries: &[(String, Option<f64>, Option<f64>)],
    ) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }

        let now = Utc::now().to_rfc3339();

        // Use a transaction for atomicity
        let mut tx = self
            .pool
            .begin()
            .await
            .context("Failed to begin transaction")?;

        for (monitor_id, uptime_7d, uptime_30d) in entries {
            sqlx::query(
                "INSERT INTO monitor_uptime_cache (monitor_id, uptime_7d, uptime_30d, computed_at)
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT(monitor_id) DO UPDATE SET
                     uptime_7d = excluded.uptime_7d,
                     uptime_30d = excluded.uptime_30d,
                     computed_at = excluded.computed_at",
            )
            .bind(monitor_id)
            .bind(*uptime_7d)
            .bind(*uptime_30d)
            .bind(&now)
            .execute(&mut *tx)
            .await
            .context("Failed to upsert uptime cache")?;
        }

        tx.commit().await.context("Failed to commit uptime cache")?;
        Ok(())
    }

    /// Invalidate uptime cache for a specific monitor (set computed_at to epoch).
    /// This forces a recomputation on next access.
    pub async fn invalidate_uptime_cache(&self, monitor_id: String) -> Result<()> {
        sqlx::query(
            "UPDATE monitor_uptime_cache SET computed_at = '1970-01-01T00:00:00Z' WHERE monitor_id = ?",
        )
        .bind(monitor_id)
        .execute(&self.pool)
        .await
        .context("Failed to invalidate uptime cache")?;
        Ok(())
    }

    /// Recompute uptime cache for ALL monitors (used by background job).
    /// Returns the number of monitors updated.
    pub async fn recompute_all_uptime_cache(&self) -> Result<usize> {
        // Get all monitor IDs
        let monitor_ids: Vec<String> = sqlx::query_scalar("SELECT id FROM monitors")
            .fetch_all(&self.pool)
            .await
            .context("Failed to fetch monitor IDs for uptime cache recomputation")?;

        if monitor_ids.is_empty() {
            return Ok(0);
        }

        let cutoff_7d = (Utc::now() - chrono::Duration::days(7)).to_rfc3339();
        let cutoff_30d = (Utc::now() - chrono::Duration::days(30)).to_rfc3339();

        // Single query for 7d uptime per monitor
        let query_7d = format!(
            "SELECT monitor_id,
                    CAST(COUNT(*) AS INTEGER) as total,
                    CAST(SUM(CASE WHEN status='up' THEN 1 ELSE 0 END) AS INTEGER) as up_count
             FROM checks
             WHERE monitor_id IN ({}) AND checked_at >= ? AND status IN ('up','warning','down','error')
             GROUP BY monitor_id",
            (1..=monitor_ids.len()).map(|i| format!("?{}", i)).collect::<Vec<_>>().join(",")
        );

        let mut stmt_7d =
            sqlx::query_as::<_, (String, i64, i64)>(sqlx::AssertSqlSafe(query_7d.as_str()));
        for id in &monitor_ids {
            stmt_7d = stmt_7d.bind(id);
        }
        stmt_7d = stmt_7d.bind(&cutoff_7d);
        let uptimes_7d: Vec<(String, i64, i64)> = stmt_7d
            .fetch_all(&self.pool)
            .await
            .context("Failed to calculate 7d uptime for cache")?;

        // Single query for 30d uptime per monitor
        let query_30d = format!(
            "SELECT monitor_id,
                    CAST(COUNT(*) AS INTEGER) as total,
                    CAST(SUM(CASE WHEN status='up' THEN 1 ELSE 0 END) AS INTEGER) as up_count
             FROM checks
             WHERE monitor_id IN ({}) AND checked_at >= ? AND status IN ('up','warning','down','error')
             GROUP BY monitor_id",
            (1..=monitor_ids.len()).map(|i| format!("?{}", i)).collect::<Vec<_>>().join(",")
        );

        let mut stmt_30d =
            sqlx::query_as::<_, (String, i64, i64)>(sqlx::AssertSqlSafe(query_30d.as_str()));
        for id in &monitor_ids {
            stmt_30d = stmt_30d.bind(id);
        }
        stmt_30d = stmt_30d.bind(&cutoff_30d);
        let uptimes_30d: Vec<(String, i64, i64)> = stmt_30d
            .fetch_all(&self.pool)
            .await
            .context("Failed to calculate 30d uptime for cache")?;

        // Build lookup maps
        let mut uptime_7d_map = std::collections::HashMap::new();
        for (mid, total, up) in uptimes_7d {
            if total > 0 {
                uptime_7d_map.insert(mid, Some(up as f64 / total as f64 * 100.0));
            } else {
                uptime_7d_map.insert(mid, None);
            }
        }

        let mut uptime_30d_map = std::collections::HashMap::new();
        for (mid, total, up) in uptimes_30d {
            if total > 0 {
                uptime_30d_map.insert(mid, Some(up as f64 / total as f64 * 100.0));
            } else {
                uptime_30d_map.insert(mid, None);
            }
        }

        // Prepare entries for upsert
        let entries: Vec<(String, Option<f64>, Option<f64>)> = monitor_ids
            .iter()
            .map(|id| {
                let u7 = uptime_7d_map.get(id).copied().flatten();
                let u30 = uptime_30d_map.get(id).copied().flatten();
                (id.clone(), u7, u30)
            })
            .collect();

        self.upsert_uptime_cache(&entries).await?;
        Ok(entries.len())
    }

    pub async fn get_monitor(&self, id: &str) -> Result<Option<Monitor>> {
        let row = sqlx::query_as::<_, MonitorRow>(
            "SELECT id, name, monitor_type, target, config_json, interval_seconds, \
             timeout_seconds, enabled, notifier_id, confirmations_required, failed_checks, tags, \
             latency_threshold_ms, message_template_down, message_template_latency, \
             message_template_up, message_template_expiry, token, grace_seconds, last_seen_at, created_at, updated_at FROM monitors WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("Failed to get monitor")?;
        Ok(row.map(Monitor::from))
    }

    pub async fn check_name_unique(
        &self,
        table: &str,
        column: &str,
        value: &str,
        exclude_id: Option<&str>,
    ) -> Result<bool> {
        let count: i64 = match (table, column, exclude_id) {
            ("monitors", "name", None) => {
                sqlx::query_scalar("SELECT COUNT(*) FROM monitors WHERE name=?")
                    .bind(value)
                    .fetch_one(&self.pool)
                    .await?
            }
            ("monitors", "name", Some(_)) => {
                sqlx::query_scalar("SELECT COUNT(*) FROM monitors WHERE name=? AND id!=?")
                    .bind(value)
                    .bind(exclude_id.unwrap())
                    .fetch_one(&self.pool)
                    .await?
            }
            ("notifiers", "name", None) => {
                sqlx::query_scalar("SELECT COUNT(*) FROM notifiers WHERE name=?")
                    .bind(value)
                    .fetch_one(&self.pool)
                    .await?
            }
            ("notifiers", "name", Some(_)) => {
                sqlx::query_scalar("SELECT COUNT(*) FROM notifiers WHERE name=? AND id!=?")
                    .bind(value)
                    .bind(exclude_id.unwrap())
                    .fetch_one(&self.pool)
                    .await?
            }
            ("status_pages", "title", None) => {
                sqlx::query_scalar("SELECT COUNT(*) FROM status_pages WHERE title=?")
                    .bind(value)
                    .fetch_one(&self.pool)
                    .await?
            }
            ("status_pages", "title", Some(_)) => {
                sqlx::query_scalar("SELECT COUNT(*) FROM status_pages WHERE title=? AND id!=?")
                    .bind(value)
                    .bind(exclude_id.unwrap())
                    .fetch_one(&self.pool)
                    .await?
            }
            _ => {
                return Err(anyhow::anyhow!(
                    "Unknown table/column: {}/{}",
                    table,
                    column
                ))
            }
        };
        Ok(count == 0)
    }

    pub async fn create_monitor(&self, monitor: &Monitor) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let config_json = serde_json::to_string(&monitor.config_json)
            .context("Failed to serialize config_json")?;
        sqlx::query(
            "INSERT INTO monitors (id, name, monitor_type, target, config_json, interval_seconds, \
             timeout_seconds, enabled, notifier_id, confirmations_required, failed_checks, tags, \
             latency_threshold_ms, message_template_down, message_template_latency, \
             message_template_up, message_template_expiry, token, grace_seconds, last_seen_at, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&monitor.id)
        .bind(&monitor.name)
        .bind(&monitor.monitor_type)
        .bind(&monitor.target)
        .bind(&config_json)
        .bind(monitor.interval_seconds)
        .bind(monitor.timeout_seconds)
        .bind(monitor.enabled as i32)
        .bind(&monitor.notifier_id)
        .bind(monitor.confirmations_required)
        .bind(monitor.failed_checks)
        .bind(serde_json::to_string(&monitor.tags).unwrap_or_else(|_| "[]".to_string()))
        .bind(monitor.latency_threshold_ms)
        .bind(&monitor.message_template_down)
        .bind(&monitor.message_template_latency)
        .bind(&monitor.message_template_up)
        .bind(&monitor.message_template_expiry)
        .bind(&monitor.token)
        .bind(monitor.grace_seconds)
        .bind(&monitor.last_seen_at)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .inspect_err(|e| {
            tracing::error!(
                name = %monitor.name,
                sqlx_error = %e,
                "create_monitor sqlx error"
            );
        })
        .context("Failed to insert monitor")?;
        Ok(())
    }

    pub async fn update_monitor(&self, id: &str, monitor: &Monitor) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        let config_json = serde_json::to_string(&monitor.config_json)
            .context("Failed to serialize config_json")?;
        let rows = sqlx::query(
            "UPDATE monitors SET name=?, monitor_type=?, target=?, config_json=?, \
             interval_seconds=?, timeout_seconds=?, enabled=?, notifier_id=?, \
             confirmations_required=?, failed_checks=?, tags=?, \
             latency_threshold_ms=?, message_template_down=?, message_template_latency=?, \
             message_template_up=?, message_template_expiry=?, updated_at=? WHERE id=?",
        )
        .bind(&monitor.name)
        .bind(&monitor.monitor_type)
        .bind(&monitor.target)
        .bind(&config_json)
        .bind(monitor.interval_seconds)
        .bind(monitor.timeout_seconds)
        .bind(monitor.enabled as i32)
        .bind(&monitor.notifier_id)
        .bind(monitor.confirmations_required)
        .bind(monitor.failed_checks)
        .bind(serde_json::to_string(&monitor.tags).unwrap_or_else(|_| "[]".to_string()))
        .bind(monitor.latency_threshold_ms)
        .bind(&monitor.message_template_down)
        .bind(&monitor.message_template_latency)
        .bind(&monitor.message_template_up)
        .bind(&monitor.message_template_expiry)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .context("Failed to update monitor")?;
        Ok(rows.rows_affected() > 0)
    }

    /// Field-level update monitor (for import — matches export_import handler signature)
    #[allow(clippy::too_many_arguments)]
    pub async fn update_monitor_fieldwise(
        &self,
        id: &str,
        name: &str,
        monitor_type: &str,
        target: &str,
        config_json: &serde_json::Value,
        interval_seconds: i64,
        timeout_seconds: i64,
        enabled: bool,
        notifier_id: Option<String>,
        confirmations_required: i64,
        latency_threshold_ms: Option<i64>,
        message_template_down: Option<String>,
        message_template_latency: Option<String>,
        message_template_up: Option<String>,
        message_template_expiry: Option<String>,
        tags: &[String],
        token: Option<String>,
        grace_seconds: Option<i64>,
        last_seen_at: Option<String>,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let config = serde_json::to_string(config_json).context("Failed to serialize config")?;
        let tags_json = serde_json::to_string(tags).unwrap_or_else(|_| "[]".to_string());
        sqlx::query(
            "UPDATE monitors SET name=?, monitor_type=?, target=?, config_json=?, \
             interval_seconds=?, timeout_seconds=?, enabled=?, notifier_id=?, \
             confirmations_required=?, tags=?, \
             latency_threshold_ms=?, message_template_down=?, message_template_latency=?, \
             message_template_up=?, message_template_expiry=?, \
             token=?, grace_seconds=?, last_seen_at=?, updated_at=? WHERE id=?",
        )
        .bind(name)
        .bind(monitor_type)
        .bind(target)
        .bind(&config)
        .bind(interval_seconds)
        .bind(timeout_seconds)
        .bind(enabled as i32)
        .bind(&notifier_id)
        .bind(confirmations_required)
        .bind(&tags_json)
        .bind(latency_threshold_ms)
        .bind(&message_template_down)
        .bind(&message_template_latency)
        .bind(&message_template_up)
        .bind(&message_template_expiry)
        .bind(&token)
        .bind(grace_seconds)
        .bind(&last_seen_at)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await
        .context("Failed to update monitor (fieldwise)")?;
        Ok(())
    }

    /// Field-level create monitor (for import)
    #[allow(clippy::too_many_arguments)]
    pub async fn create_monitor_full(
        &self,
        id: &str,
        name: &str,
        monitor_type: &str,
        target: &str,
        config_json: &serde_json::Value,
        interval_seconds: i64,
        timeout_seconds: i64,
        enabled: bool,
        notifier_id: Option<String>,
        confirmations_required: i64,
        latency_threshold_ms: Option<i64>,
        message_template_down: Option<String>,
        message_template_latency: Option<String>,
        message_template_up: Option<String>,
        message_template_expiry: Option<String>,
        tags: &[String],
        token: Option<String>,
        grace_seconds: Option<i64>,
        last_seen_at: Option<String>,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let config = serde_json::to_string(config_json).context("Failed to serialize config")?;
        let tags_json = serde_json::to_string(tags).unwrap_or_else(|_| "[]".to_string());
        sqlx::query(
            "INSERT INTO monitors (id, name, monitor_type, target, config_json, \
             interval_seconds, timeout_seconds, enabled, notifier_id, \
             confirmations_required, failed_checks, tags, \
             latency_threshold_ms, message_template_down, message_template_latency, \
             message_template_up, message_template_expiry, \
             token, grace_seconds, last_seen_at, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(name)
        .bind(monitor_type)
        .bind(target)
        .bind(&config)
        .bind(interval_seconds)
        .bind(timeout_seconds)
        .bind(enabled as i32)
        .bind(&notifier_id)
        .bind(confirmations_required)
        .bind(&tags_json)
        .bind(latency_threshold_ms)
        .bind(&message_template_down)
        .bind(&message_template_latency)
        .bind(&message_template_up)
        .bind(&message_template_expiry)
        .bind(&token)
        .bind(grace_seconds)
        .bind(&last_seen_at)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .context("Failed to create monitor (full)")?;
        Ok(())
    }

    pub async fn delete_monitor(&self, id: &str) -> Result<bool> {
        let rows = sqlx::query("DELETE FROM monitors WHERE id=?")
            .bind(id)
            .execute(&self.pool)
            .await
            .context("Failed to delete monitor")?;
        Ok(rows.rows_affected() > 0)
    }

    pub async fn toggle_monitor(&self, id: &str) -> Result<Option<bool>> {
        let current: Option<(i32,)> = sqlx::query_as("SELECT enabled FROM monitors WHERE id=?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .context("Failed to read monitor")?;
        let current_enabled = match current {
            Some((e,)) => e,
            None => return Ok(None),
        };
        let new_enabled = if current_enabled != 0 { 0 } else { 1 };
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE monitors SET enabled=?, updated_at=? WHERE id=?")
            .bind(new_enabled)
            .bind(&now)
            .bind(id)
            .execute(&self.pool)
            .await
            .context("Failed to toggle monitor")?;
        Ok(Some(new_enabled != 0))
    }

    pub async fn set_failed_checks(&self, id: &str, count: i64) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE monitors SET failed_checks=?, updated_at=? WHERE id=?")
            .bind(count)
            .bind(&now)
            .bind(id)
            .execute(&self.pool)
            .await
            .context("Failed to set failed_checks")?;
        Ok(())
    }

    pub async fn reset_failed_checks(&self, id: &str) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE monitors SET failed_checks=0, updated_at=? WHERE id=?")
            .bind(&now)
            .bind(id)
            .execute(&self.pool)
            .await
            .context("Failed to reset failed_checks")?;
        Ok(())
    }

    // ───── Checks ─────

    pub async fn insert_check(&self, check: &CheckResult) -> Result<i64> {
        let result = sqlx::query(
            "INSERT INTO checks (monitor_id, status, status_code, response_time_ms, error_message, checked_at, \
             tls_cert_expires_at, tls_cert_days_left, error_kind, network_health) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&check.monitor_id).bind(&check.status)
        .bind(check.status_code.map(|v| v as i64))
        .bind(check.response_time_ms).bind(&check.error_message).bind(&check.checked_at)
        .bind(&check.tls_cert_expires_at).bind(check.tls_cert_days_left)
        .bind(&check.error_kind)
        .bind(&check.network_health)
        .execute(&self.pool).await
        .context("Failed to insert check")?;

        Ok(result.last_insert_rowid() as i64)
    }

    pub async fn get_checks(
        &self,
        monitor_id: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<CheckResult>> {
        sqlx::query_as::<_, CheckResult>(
            "SELECT id, monitor_id, status, status_code, response_time_ms, error_message, checked_at, \
             tls_cert_expires_at, tls_cert_days_left, error_kind, network_health \
             FROM checks WHERE monitor_id=? ORDER BY checked_at DESC LIMIT ? OFFSET ?",
        )
        .bind(monitor_id).bind(limit).bind(offset)
        .fetch_all(&self.pool).await
        .context("Failed to get checks")
    }

    pub async fn get_checks_count(&self, monitor_id: &str) -> Result<i64> {
        let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM checks WHERE monitor_id=?")
            .bind(monitor_id)
            .fetch_one(&self.pool)
            .await
            .context("Failed to count checks")?;
        Ok(count)
    }

    pub async fn get_checks_filtered(
        &self,
        monitor_id: &str,
        limit: i64,
        offset: i64,
        statuses: &[&str],
    ) -> Result<Vec<CheckResult>> {
        let placeholders: Vec<String> = statuses.iter().map(|_| "?".to_string()).collect();
        let sql = format!(
            "SELECT id, monitor_id, status, status_code, response_time_ms, error_message, checked_at, \
             tls_cert_expires_at, tls_cert_days_left, error_kind, network_health \
             FROM checks WHERE monitor_id=? AND status IN ({}) ORDER BY checked_at DESC LIMIT ? OFFSET ?",
            placeholders.join(",")
        );

        let mut query =
            sqlx::query_as::<_, CheckResult>(sqlx::AssertSqlSafe(sql.as_str())).bind(monitor_id);
        for &status in statuses {
            query = query.bind(status);
        }
        query = query.bind(limit).bind(offset);
        query
            .fetch_all(&self.pool)
            .await
            .context("Failed to get filtered checks")
    }

    pub async fn get_checks_count_filtered(
        &self,
        monitor_id: &str,
        statuses: &[&str],
    ) -> Result<i64> {
        let placeholders: Vec<String> = statuses.iter().map(|_| "?".to_string()).collect();
        let sql = format!(
            "SELECT COUNT(*) FROM checks WHERE monitor_id=? AND status IN ({})",
            placeholders.join(",")
        );

        let mut query =
            sqlx::query_as::<_, (i64,)>(sqlx::AssertSqlSafe(sql.as_str())).bind(monitor_id);
        for &status in statuses {
            query = query.bind(status);
        }
        let (count,): (i64,) = query
            .fetch_one(&self.pool)
            .await
            .context("Failed to count filtered checks")?;
        Ok(count)
    }

    pub async fn get_latest_check(&self, monitor_id: &str) -> Result<Option<CheckResult>> {
        sqlx::query_as::<_, CheckResult>(
            "SELECT id, monitor_id, status, status_code, response_time_ms, error_message, checked_at, \
             tls_cert_expires_at, tls_cert_days_left, error_kind, network_health \
             FROM checks WHERE monitor_id=? ORDER BY checked_at DESC LIMIT 1",
        )
        .bind(monitor_id).fetch_optional(&self.pool).await
        .context("Failed to get latest check")
    }

    pub async fn get_timeline(&self, monitor_id: &str, since: &str) -> Result<Vec<TimelinePoint>> {
        let rows = sqlx::query_as::<_, TimelinePointRow>(
            "SELECT checked_at, status, response_time_ms FROM checks \
             WHERE monitor_id=? AND checked_at>=? ORDER BY checked_at ASC",
        )
        .bind(monitor_id)
        .bind(since)
        .fetch_all(&self.pool)
        .await
        .context("Failed to get timeline")?;
        Ok(rows.into_iter().map(TimelinePoint::from).collect())
    }

    pub async fn get_timeline_buckets(
        &self,
        monitor_id: &str,
        since: &str,
        _bucket_seconds: i64,
    ) -> Result<Vec<TimelineBucket>> {
        let since_dt = match chrono::DateTime::parse_from_rfc3339(since) {
            Ok(dt) => dt.with_timezone(&chrono::Utc),
            Err(_) => return Ok(Vec::new()),
        };
        let now = chrono::Utc::now();
        let total_span_secs = (now - since_dt).num_seconds().max(1);

        const TARGET_BLOCKS: usize = 60;
        let bucket_size_secs = (total_span_secs as f64 / TARGET_BLOCKS as f64)
            .ceil()
            .max(1.0) as i64;

        // `indeterminate` leaves the uptime denominator: a failure we cannot
        // attribute must not paint the bucket as down (M2). `COUNT(*)` still
        // reports every check in the bucket, and `attributable` tells us whether
        // there is any health to report at all.
        let rows = sqlx::query_as::<_, (String, i64, i64, f64, i64)>(
            "SELECT \
                 strftime('%Y-%m-%dT%H:%M:%SZ', \
                       CAST((CAST(strftime('%s', checked_at) / ? AS INTEGER) * ?) AS TEXT), \
                 'unixepoch') AS bucket_start, \
                 SUM(CASE WHEN status='up' THEN 1 ELSE 0 END), \
                 SUM(CASE WHEN status IN ('up','warning','down','error') THEN 1 ELSE 0 END), \
                 AVG(CAST(response_time_ms AS FLOAT)), \
                 COUNT(*) \
              FROM checks \
              WHERE monitor_id=? AND checked_at>=? \
              GROUP BY bucket_start \
              ORDER BY bucket_start",
        )
        .bind(bucket_size_secs)
        .bind(bucket_size_secs)
        .bind(monitor_id)
        .bind(since)
        .fetch_all(&self.pool)
        .await
        .context("Failed to get timeline buckets")?;

        let buckets: Vec<TimelineBucket> = rows
            .into_iter()
            .map(|(bucket_start, up_count, attributable, avg_rt, count)| {
                let up_pct = if attributable > 0 {
                    100.0 * up_count as f64 / attributable as f64
                } else {
                    0.0
                };
                TimelineBucket {
                    bucket_start,
                    up_pct: (up_pct * 100.0).round() / 100.0,
                    avg_response_time_ms: (avg_rt * 100.0).round() / 100.0,
                    count,
                    dominant_status: if attributable == 0 {
                        // Only unattributable checks: no verdict to render.
                        attribution::INDETERMINATE.to_string()
                    } else if up_pct >= 50.0 {
                        "up".to_string()
                    } else {
                        "down".to_string()
                    },
                }
            })
            .collect();

        Ok(buckets)
    }

    pub async fn get_recent_checks_global(&self, limit: i64) -> Result<Vec<CheckResult>> {
        sqlx::query_as::<_, CheckResult>(
            "SELECT c.id, c.monitor_id, c.status, c.status_code, c.response_time_ms, c.error_message, c.checked_at, \
             c.tls_cert_expires_at, c.tls_cert_days_left, c.error_kind, c.network_health \
             FROM checks c \
             INNER JOIN (SELECT monitor_id, MAX(checked_at) as max_checked FROM checks GROUP BY monitor_id) latest \
             ON c.monitor_id = latest.monitor_id AND c.checked_at = latest.max_checked \
             ORDER BY c.checked_at DESC LIMIT ?",
        )
        .bind(limit).fetch_all(&self.pool).await
        .context("Failed to get recent checks")
    }

    pub async fn get_monitor_summaries(&self) -> Result<Vec<MonitorSummary>> {
        let monitors = self.list_monitors().await?;
        let mut summaries = Vec::new();
        for m in monitors {
            let latest = self.get_latest_check(&m.id).await?;
            let uptime_7d = self.calculate_uptime(&m.id, 7).await?;
            let uptime_30d = self.calculate_uptime(&m.id, 30).await?;
            summaries.push(MonitorSummary {
                id: m.id,
                name: m.name,
                monitor_type: m.monitor_type,
                target: m.target,
                enabled: m.enabled,
                last_status: latest.as_ref().map(|c| c.status.clone()),
                last_response_time_ms: latest.as_ref().map(|c| c.response_time_ms as u64),
                last_checked_at: latest.map(|c| c.checked_at),
                uptime_7d,
                uptime_30d,
                token: m.token,
                grace_seconds: m.grace_seconds,
                last_seen_at: m.last_seen_at,
            });
        }
        Ok(summaries)
    }

    async fn calculate_uptime(&self, monitor_id: &str, days: i64) -> Result<Option<f64>> {
        let cutoff = (Utc::now() - chrono::Duration::days(days)).to_rfc3339();
        // `indeterminate` is excluded from BOTH the numerator and the denominator
        // (D8): a failure we cannot attribute must not penalise the target.
        let result: Option<(i64, i64)> = sqlx::query_as(
            "SELECT CAST(COUNT(*) AS INTEGER) as total, \
             CAST(SUM(CASE WHEN status='up' THEN 1 ELSE 0 END) AS INTEGER) as up_count \
             FROM checks WHERE monitor_id=? AND checked_at>=? \
             AND status IN ('up','warning','down','error')",
        )
        .bind(monitor_id)
        .bind(&cutoff)
        .fetch_optional(&self.pool)
        .await
        .context("Failed to calculate uptime")?;
        match result {
            Some((total, up)) if total > 0 => Ok(Some(up as f64 / total as f64 * 100.0)),
            _ => Ok(None),
        }
    }

    pub async fn get_dashboard_status(&self) -> Result<DashboardStatus> {
        // Single query: LEFT JOIN with subquery for latest check — no N+1
        // For heartbeats, compute effective status from last_seen_at + grace_seconds
        let rows = sqlx::query_as::<_, (i32, Option<String>, Option<i64>, String, Option<String>, Option<i64>)>(
            "SELECT m.enabled, c.status, c.response_time_ms, \
             m.monitor_type, m.last_seen_at, m.grace_seconds \
             FROM monitors m \
             LEFT JOIN checks c ON c.id = (SELECT id FROM checks WHERE monitor_id = m.id ORDER BY checked_at DESC LIMIT 1)",
        )
        .fetch_all(&self.pool)
        .await
        .context("Failed to fetch dashboard data")?;

        let total = rows.len() as u64;
        let enabled = rows.iter().filter(|r| r.0 != 0).count() as u64;
        let mut up = 0u64;
        let mut down = 0u64;
        let mut indeterminate = 0u64;
        let mut total_rt = 0u64;
        let mut rt_count = 0u64;

        for (_enabled, status, rt, monitor_type, last_seen_at, grace_seconds) in &rows {
            // Heartbeat: effective status from last_seen_at + grace_seconds
            if monitor_type == "heartbeat" {
                let effective = match last_seen_at {
                    Some(seen) => {
                        let grace = grace_seconds.unwrap_or(3600);
                        let seen_dt = match chrono::DateTime::parse_from_rfc3339(seen) {
                            Ok(dt) => dt.with_timezone(&chrono::Utc),
                            Err(_) => {
                                down += 1;
                                continue;
                            }
                        };
                        let elapsed = (chrono::Utc::now() - seen_dt).num_seconds();
                        if elapsed < grace {
                            "up"
                        } else {
                            "down"
                        }
                    }
                    None => "down", // never seen
                };
                if effective == "up" {
                    up += 1;
                } else {
                    down += 1;
                }
            } else {
                match status.as_deref() {
                    Some("up") => up += 1,
                    // Not attributable to the target: neither healthy nor down (D7),
                    // but counted on its own so the categories add up (M3).
                    Some("indeterminate") => indeterminate += 1,
                    Some(_) => down += 1,
                    None => {} // no checks yet
                }
            }
            if let Some(rt_val) = rt {
                total_rt += *rt_val as u64;
                rt_count += 1;
            }
        }

        let cutoff_24h = (Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
        let checks_24h: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM checks WHERE checked_at>=?")
            .bind(&cutoff_24h)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(0);

        Ok(DashboardStatus {
            total_monitors: total,
            enabled_monitors: enabled,
            up_monitors: up,
            down_monitors: down,
            indeterminate_monitors: indeterminate,
            total_checks_24h: checks_24h as u64,
            avg_response_time_24h: if rt_count > 0 {
                Some(total_rt.checked_div(rt_count).unwrap_or(0))
            } else {
                None
            },
        })
    }

    pub async fn cleanup_old_checks(&self, retention_days: i64) -> Result<()> {
        let cutoff = (Utc::now() - chrono::Duration::days(retention_days)).to_rfc3339();
        sqlx::query("DELETE FROM checks WHERE checked_at<?")
            .bind(&cutoff)
            .execute(&self.pool)
            .await
            .context("Failed to cleanup old checks")?;
        Ok(())
    }

    // ───── Consolidated Metrics ─────

    // ───── Notifiers ─────

    pub async fn list_notifiers(&self) -> Result<Vec<Notifier>> {
        let rows = sqlx::query_as::<_, NotifierRow>(
            "SELECT id, name, notifier_type, config_json, enabled, created_at, updated_at FROM notifiers ORDER BY name",
        ).fetch_all(&self.pool).await.context("Failed to list notifiers")?;
        Ok(rows.into_iter().map(Notifier::from).collect())
    }

    pub async fn get_notifier(&self, id: &str) -> Result<Option<Notifier>> {
        let row = sqlx::query_as::<_, NotifierRow>(
            "SELECT id, name, notifier_type, config_json, enabled, created_at, updated_at FROM notifiers WHERE id=?",
        ).bind(id).fetch_optional(&self.pool).await.context("Failed to get notifier")?;
        Ok(row.map(Notifier::from))
    }

    pub async fn upsert_notifier(&self, id: &str, notifier: &Notifier) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let config_json =
            serde_json::to_string(&notifier.config_json).context("Failed to serialize config")?;
        sqlx::query(
            "INSERT INTO notifiers (id, name, notifier_type, config_json, enabled, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET name=excluded.name, notifier_type=excluded.notifier_type, \
             config_json=excluded.config_json, enabled=excluded.enabled, updated_at=excluded.updated_at",
        ).bind(id).bind(&notifier.name).bind(&notifier.notifier_type).bind(&config_json)
        .bind(notifier.enabled as i32).bind(&now).bind(&now)
        .execute(&self.pool).await.context("Failed to upsert notifier")?;
        Ok(())
    }

    pub async fn delete_notifier(&self, id: &str) -> Result<bool> {
        let rows = sqlx::query("DELETE FROM notifiers WHERE id=?")
            .bind(id)
            .execute(&self.pool)
            .await
            .context("Failed to delete notifier")?;
        Ok(rows.rows_affected() > 0)
    }

    pub async fn create_notifier(
        &self,
        id: &str,
        name: &str,
        notifier_type: &str,
        config_json: &serde_json::Value,
        enabled: bool,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let config = serde_json::to_string(config_json).context("Failed to serialize config")?;
        sqlx::query(
            "INSERT INTO notifiers (id, name, notifier_type, config_json, enabled, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id).bind(name).bind(notifier_type).bind(&config).bind(enabled as i32).bind(&now).bind(&now)
        .execute(&self.pool).await.context("Failed to create notifier")?;
        Ok(())
    }

    pub async fn update_notifier(
        &self,
        id: &str,
        name: &str,
        notifier_type: &str,
        config_json: &serde_json::Value,
        enabled: bool,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let config = serde_json::to_string(config_json).context("Failed to serialize config")?;
        sqlx::query(
            "UPDATE notifiers SET name=?, notifier_type=?, config_json=?, enabled=?, updated_at=? WHERE id=?",
        )
        .bind(name).bind(notifier_type).bind(&config).bind(enabled as i32).bind(&now).bind(id)
        .execute(&self.pool).await.context("Failed to update notifier")?;
        Ok(())
    }

    // ───── Settings ─────

    pub async fn get_setting(&self, key: &str) -> Result<Option<String>> {
        sqlx::query_scalar("SELECT value FROM settings WHERE key=?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .context("Failed to get setting")
    }

    pub async fn get_all_settings(&self) -> Result<Vec<(String, String)>> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT key, value FROM settings ORDER BY key")
                .fetch_all(&self.pool)
                .await
                .context("Failed to list all settings")?;
        Ok(rows)
    }

    pub async fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
            .bind(key).bind(value).execute(&self.pool).await.context("Failed to set setting")?;
        Ok(())
    }

    // ───── Monitor-Notifier bindings ─────

    pub async fn set_monitor_notifiers(
        &self,
        monitor_id: &str,
        notifier_ids: &[String],
    ) -> Result<()> {
        sqlx::query("DELETE FROM monitor_notifiers WHERE monitor_id=?")
            .bind(monitor_id)
            .execute(&self.pool)
            .await
            .context("Failed to clear monitor notifiers")?;
        for nid in notifier_ids {
            sqlx::query(
                "INSERT OR IGNORE INTO monitor_notifiers (monitor_id, notifier_id) VALUES (?, ?)",
            )
            .bind(monitor_id)
            .bind(nid)
            .execute(&self.pool)
            .await
            .context("Failed to link monitor notifier")?;
        }
        Ok(())
    }

    pub async fn get_monitor_notifier_ids(&self, monitor_id: &str) -> Result<Vec<String>> {
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT notifier_id FROM monitor_notifiers WHERE monitor_id=?")
                .bind(monitor_id)
                .fetch_all(&self.pool)
                .await
                .context("Failed to get monitor notifiers")?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    // ───── Status Pages ─────

    pub async fn list_status_pages(&self) -> Result<Vec<StatusPage>> {
        let rows = sqlx::query_as::<_, StatusPageRow>(
            "SELECT id, slug, title, description, monitors, public, created_at, updated_at FROM status_pages ORDER BY title",
        ).fetch_all(&self.pool).await.context("Failed to list status pages")?;
        Ok(rows.into_iter().map(StatusPage::from).collect())
    }

    pub async fn get_status_page(&self, id: &str) -> Result<Option<StatusPage>> {
        let row = sqlx::query_as::<_, StatusPageRow>(
            "SELECT id, slug, title, description, monitors, public, created_at, updated_at FROM status_pages WHERE id=?",
        ).bind(id).fetch_optional(&self.pool).await.context("Failed to get status page")?;
        Ok(row.map(StatusPage::from))
    }

    pub async fn get_status_page_by_slug(&self, slug: &str) -> Result<Option<StatusPage>> {
        let row = sqlx::query_as::<_, StatusPageRow>(
            "SELECT id, slug, title, description, monitors, public, created_at, updated_at FROM status_pages WHERE slug=?",
        ).bind(slug).fetch_optional(&self.pool).await.context("Failed to get status page by slug")?;
        Ok(row.map(StatusPage::from))
    }

    pub async fn upsert_status_page(&self, id: &str, page: &StatusPage) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let monitors = serde_json::to_string(&page.monitors).unwrap_or_else(|_| "[]".into());
        sqlx::query(
            "INSERT INTO status_pages (id, slug, title, description, monitors, public, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET slug=excluded.slug, title=excluded.title, \
             description=excluded.description, monitors=excluded.monitors, public=excluded.public, updated_at=excluded.updated_at",
        ).bind(id).bind(&page.slug).bind(&page.title).bind(&page.description).bind(&monitors)
        .bind(page.public as i32).bind(&now).bind(&now)
        .execute(&self.pool).await.context("Failed to upsert status page")?;
        Ok(())
    }

    pub async fn create_status_page(
        &self,
        id: &str,
        slug: &str,
        title: &str,
        description: Option<&str>,
        monitors: &[String],
        public_page: bool,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let monitors_json = serde_json::to_string(monitors).unwrap_or_else(|_| "[]".into());
        sqlx::query(
            "INSERT INTO status_pages (id, slug, title, description, monitors, public, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        ).bind(id).bind(slug).bind(title).bind(description).bind(&monitors_json)
        .bind(public_page as i32).bind(&now).bind(&now)
        .execute(&self.pool).await.context("Failed to create status page")?;
        Ok(())
    }

    pub async fn update_status_page(
        &self,
        id: &str,
        slug: &str,
        title: &str,
        description: Option<&str>,
        monitors: &[String],
        public_page: bool,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let monitors_json = serde_json::to_string(monitors).unwrap_or_else(|_| "[]".into());
        sqlx::query(
            "UPDATE status_pages SET slug=?, title=?, description=?, monitors=?, public=?, updated_at=? WHERE id=?",
        ).bind(slug).bind(title).bind(description).bind(&monitors_json)
        .bind(public_page as i32).bind(&now).bind(id)
        .execute(&self.pool).await.context("Failed to update status page")?;
        Ok(())
    }

    pub async fn delete_status_page(&self, id: &str) -> Result<bool> {
        let rows = sqlx::query("DELETE FROM status_pages WHERE id=?")
            .bind(id)
            .execute(&self.pool)
            .await
            .context("Failed to delete status page")?;
        Ok(rows.rows_affected() > 0)
    }

    // ───── API Keys (feature: api-keys) ─────

    pub async fn list_api_keys(&self) -> Result<Vec<ApiKey>> {
        let rows = sqlx::query_as::<_, ApiKeyRow>(
            "SELECT id, name, api_key, created_at, updated_at FROM api_keys ORDER BY name",
        )
        .fetch_all(&self.pool)
        .await
        .context("Failed to list api keys")?;
        Ok(rows.into_iter().map(ApiKey::from).collect())
    }

    pub async fn get_api_key(&self, id: &str) -> Result<Option<ApiKey>> {
        let row = sqlx::query_as::<_, ApiKeyRow>(
            "SELECT id, name, api_key, created_at, updated_at FROM api_keys WHERE id=?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("Failed to get api key")?;
        Ok(row.map(ApiKey::from))
    }

    pub async fn create_api_key(&self, id: &str, name: &str, api_key: &str) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO api_keys (id, name, api_key, created_at, updated_at) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(name)
        .bind(api_key)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .context("Failed to create api key")?;
        Ok(())
    }

    pub async fn update_api_key_name(&self, id: &str, name: &str) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        let rows = sqlx::query("UPDATE api_keys SET name=?, updated_at=? WHERE id=?")
            .bind(name)
            .bind(&now)
            .bind(id)
            .execute(&self.pool)
            .await
            .context("Failed to update api key name")?;
        Ok(rows.rows_affected() > 0)
    }

    pub async fn delete_api_key(&self, id: &str) -> Result<bool> {
        let rows = sqlx::query("DELETE FROM api_keys WHERE id=?")
            .bind(id)
            .execute(&self.pool)
            .await
            .context("Failed to delete api key")?;
        Ok(rows.rows_affected() > 0)
    }

    pub async fn get_api_key_by_value(&self, api_key: &str) -> Result<Option<ApiKey>> {
        let row = sqlx::query_as::<_, ApiKeyRow>(
            "SELECT id, name, api_key, created_at, updated_at FROM api_keys WHERE api_key=?",
        )
        .bind(api_key)
        .fetch_optional(&self.pool)
        .await
        .context("Failed to get api key by value")?;
        Ok(row.map(ApiKey::from))
    }

    pub async fn api_key_name_unique(&self, name: &str, exclude_id: Option<&str>) -> Result<bool> {
        let count: i64 = match exclude_id {
            Some(id) => sqlx::query_scalar("SELECT COUNT(*) FROM api_keys WHERE name=? AND id!=?")
                .bind(name)
                .bind(id)
                .fetch_one(&self.pool)
                .await
                .context("Failed to check api key name uniqueness")?,
            None => sqlx::query_scalar("SELECT COUNT(*) FROM api_keys WHERE name=?")
                .bind(name)
                .fetch_one(&self.pool)
                .await
                .context("Failed to check api key name uniqueness")?,
        };
        Ok(count == 0)
    }

    // ───── Heartbeat pulse (public endpoint) ─────

    /// Record a heartbeat pulse: find monitor by token, insert a check, update last_seen_at.
    pub async fn record_heartbeat_pulse(&self, token: &str) -> Result<Option<Monitor>> {
        let now = chrono::Utc::now().to_rfc3339();
        let row = sqlx::query_as::<_, MonitorRow>(
            "SELECT id, name, monitor_type, target, config_json, interval_seconds, timeout_seconds, enabled, notifier_id, confirmations_required, failed_checks, tags, latency_threshold_ms, message_template_down, message_template_latency, message_template_up, message_template_expiry, token, grace_seconds, last_seen_at, created_at, updated_at FROM monitors WHERE token=? AND monitor_type='heartbeat'",
        )
        .bind(token)
        .fetch_optional(&self.pool)
        .await
        .context("Failed to find monitor by token")?;

        let monitor = match row {
            Some(r) => Monitor::from(r),
            None => return Ok(None),
        };

        // Insert a check record for the pulse
        let check = CheckResult {
            id: 0,
            monitor_id: monitor.id.clone(),
            status: "up".into(),
            status_code: None,
            response_time_ms: 0,
            error_message: None,
            checked_at: now.clone(),
            tls_cert_expires_at: None,
            tls_cert_days_left: None,
            error_kind: None,
            network_health: Some("unknown".into()),
        };
        sqlx::query(
            "INSERT INTO checks (monitor_id, status, status_code, response_time_ms, error_message, checked_at, \
             tls_cert_expires_at, tls_cert_days_left, error_kind, network_health) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&check.monitor_id)
        .bind(&check.status)
        .bind(check.status_code.map(|v| v as i64))
        .bind(check.response_time_ms)
        .bind(&check.error_message)
        .bind(&check.checked_at)
        .bind(&check.tls_cert_expires_at)
        .bind(check.tls_cert_days_left)
        .bind(&check.error_kind)
        .bind(&check.network_health)
        .execute(&self.pool)
        .await
        .context("Failed to insert heartbeat check")?;

        // Update last_seen_at
        sqlx::query("UPDATE monitors SET last_seen_at=?, updated_at=? WHERE id=?")
            .bind(&now)
            .bind(&now)
            .bind(&monitor.id)
            .execute(&self.pool)
            .await
            .context("Failed to update last_seen_at")?;

        Ok(Some(Monitor {
            last_seen_at: Some(now),
            ..monitor
        }))
    }

    // ───── Backup ─────

    pub async fn backup(&self, output_path: &std::path::Path) -> Result<()> {
        let db_path = &self.db_path;

        // Force WAL checkpoint
        sqlx::raw_sql("PRAGMA wal_checkpoint(TRUNCATE);")
            .execute(&self.pool)
            .await
            .ok();

        // Copy the database file (and WAL/SHM if present)
        tokio::fs::copy(db_path, output_path)
            .await
            .context("Failed to copy database file")?;

        let wal_path = format!("{}-wal", db_path);
        if tokio::fs::try_exists(&wal_path).await.unwrap_or(false) {
            let wal_out = format!("{}-wal", output_path.display());
            let _ = tokio::fs::copy(&wal_path, &wal_out).await;
        }

        Ok(())
    }
}
