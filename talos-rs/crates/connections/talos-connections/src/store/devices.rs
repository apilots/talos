//! Account-scoped device tombstones outlive both the process and a Cloud login.
//! Keep a fingerprint only. One Cloud session cannot enroll a replacement key.
use sqlx::{Row, SqlitePool};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::storage_error;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS connection_devices (
    issuer TEXT NOT NULL, owner TEXT NOT NULL, device TEXT NOT NULL,
    created_at INTEGER NOT NULL, revoked_at INTEGER,
    PRIMARY KEY (issuer, owner, device)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS connection_device_sessions (
    issuer TEXT NOT NULL, owner TEXT NOT NULL, fingerprint TEXT NOT NULL,
    device TEXT NOT NULL, expires_at INTEGER,
    PRIMARY KEY (issuer, owner, fingerprint),
    FOREIGN KEY (issuer, owner, device) REFERENCES connection_devices (issuer, owner, device)
) WITHOUT ROWID;
"#;

pub(super) async fn migrate(conn: &mut sqlx::SqliteConnection) -> TalosResult<()> {
    sqlx::raw_sql(SCHEMA)
        .execute(conn)
        .await
        .map_err(storage_error(
            "initialize Connections device authorizations",
        ))?;
    Ok(())
}

const MAX_ACTIVE_DEVICES: i64 = 128;

fn denied() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "This device or sign-in is no longer authorized.",
    )
}

fn quota_exceeded() -> TalosError {
    TalosError::new(
        ErrorCode::UsageLimitExceeded,
        "Active device limit reached. Revoke an unused device before enrolling another.",
    )
}

pub(crate) struct Devices<'a> {
    pub pool: &'a SqlitePool,
    pub issuer: &'a str,
    pub owner: &'a str,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Device {
    device_key_id: String,
    created_at: i64,
    revoked_at: Option<i64>,
    current: bool,
}

impl Devices<'_> {
    pub async fn enroll(
        &self,
        key: &str,
        fingerprint: &str,
        expires: Option<i64>,
    ) -> TalosResult<()> {
        let db = |e| storage_error("register Connections device")(e);
        let mut tx = self.pool.begin().await.map_err(db)?;
        let now = chrono::Utc::now().timestamp();

        // Check existing session binding first so a revoked or already-bound
        // login receives a revocation/denial error rather than a quota error.
        if let Some(row) = sqlx::query(
            "SELECT s.device, s.expires_at, d.revoked_at
            FROM connection_device_sessions s
            JOIN connection_devices d USING (issuer,owner,device)
            WHERE s.issuer=? AND s.owner=? AND s.fingerprint=?",
        )
        .bind(self.issuer)
        .bind(self.owner)
        .bind(fingerprint)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        {
            let bound_device: String = row.get("device");
            let bound_expires: Option<i64> = row.get("expires_at");
            let bound_revoked: Option<i64> = row.get("revoked_at");
            if bound_revoked.is_some() {
                return Err(denied());
            }
            if bound_device != key && bound_expires.is_none_or(|exp| exp > now) {
                return Err(denied());
            }
        }

        let existing: Option<Option<i64>> = sqlx::query_scalar(
            "SELECT revoked_at FROM connection_devices
            WHERE issuer=? AND owner=? AND device=?",
        )
        .bind(self.issuer)
        .bind(self.owner)
        .bind(key)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;

        if matches!(existing, Some(Some(_))) {
            return Err(denied());
        }
        // Expired sessions cannot consume capacity. Keep revocation tombstones.
        sqlx::query(
            "DELETE FROM connection_device_sessions
             WHERE issuer=?1 AND owner=?2 AND expires_at<=?3
             AND device IN (SELECT device FROM connection_devices
             WHERE issuer=?1 AND owner=?2 AND revoked_at IS NULL)",
        )
        .bind(self.issuer)
        .bind(self.owner)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if existing.is_none() {
            let active_count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM connection_devices
                    WHERE issuer=? AND owner=? AND revoked_at IS NULL",
            )
            .bind(self.issuer)
            .bind(self.owner)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;

            if active_count >= MAX_ACTIVE_DEVICES {
                // Reclaim only stale unrevoked keys whose sign-ins have all expired.
                // Never discard a revoked identity to free space.
                sqlx::query(
                    "DELETE FROM connection_devices
                        WHERE issuer=?1 AND owner=?2 AND revoked_at IS NULL
                        AND NOT EXISTS (
                            SELECT 1 FROM connection_device_sessions s
                            WHERE s.issuer=connection_devices.issuer
                              AND s.owner=connection_devices.owner
                              AND s.device=connection_devices.device
                              AND (s.expires_at IS NULL OR s.expires_at>?3)
                        )",
                )
                .bind(self.issuer)
                .bind(self.owner)
                .bind(now)
                .execute(&mut *tx)
                .await
                .map_err(db)?;

                let remaining_active: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM connection_devices
                        WHERE issuer=? AND owner=? AND revoked_at IS NULL",
                )
                .bind(self.issuer)
                .bind(self.owner)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
                if remaining_active >= MAX_ACTIVE_DEVICES {
                    return Err(quota_exceeded());
                }
            }

            sqlx::query(
                "INSERT INTO connection_devices (issuer,owner,device,created_at)
                    VALUES(?1,?2,?3,?4)",
            )
            .bind(self.issuer)
            .bind(self.owner)
            .bind(key)
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }

        // Use the actual Cloud expiry, never the shorter introspection cache TTL.
        sqlx::query(
            "INSERT OR IGNORE INTO connection_device_sessions
            (issuer,owner,fingerprint,device,expires_at) VALUES(?,?,?,?,?)",
        )
        .bind(self.issuer)
        .bind(self.owner)
        .bind(fingerprint)
        .bind(key)
        .bind(expires)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        let bound: String = sqlx::query_scalar(
            "SELECT device FROM connection_device_sessions
            WHERE issuer=? AND owner=? AND fingerprint=?",
        )
        .bind(self.issuer)
        .bind(self.owner)
        .bind(fingerprint)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        if bound != key {
            return Err(denied());
        }
        tx.commit().await.map_err(db)
    }

    pub async fn verify_binding(&self, key: &str, fingerprint: &str) -> TalosResult<()> {
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM connection_device_sessions s
            JOIN connection_devices d USING (issuer,owner,device)
            WHERE s.issuer=? AND s.owner=? AND s.fingerprint=? AND s.device=?
            AND d.revoked_at IS NULL AND (s.expires_at IS NULL OR s.expires_at>?))",
        )
        .bind(self.issuer)
        .bind(self.owner)
        .bind(fingerprint)
        .bind(key)
        .bind(chrono::Utc::now().timestamp())
        .fetch_one(self.pool)
        .await
        .map_err(storage_error("verify Connections sign-in binding"))?;
        active.then_some(()).ok_or_else(denied)
    }

    pub async fn ensure_session_not_revoked(&self, fingerprint: &str) -> TalosResult<()> {
        let revoked: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM connection_device_sessions s
            JOIN connection_devices d USING (issuer,owner,device)
            WHERE s.issuer=? AND s.owner=? AND s.fingerprint=?
            AND d.revoked_at IS NOT NULL)",
        )
        .bind(self.issuer)
        .bind(self.owner)
        .bind(fingerprint)
        .fetch_one(self.pool)
        .await
        .map_err(storage_error("check Connections sign-in revocation"))?;
        (!revoked).then_some(()).ok_or_else(denied)
    }

    pub async fn list(&self, fingerprint: &str) -> TalosResult<Vec<Device>> {
        let rows = sqlx::query(
            "SELECT d.device,d.created_at,d.revoked_at,s.device IS NOT NULL AS current_device
            FROM connection_devices d LEFT JOIN connection_device_sessions s
            ON s.issuer=d.issuer AND s.owner=d.owner AND s.device=d.device AND s.fingerprint=?
            WHERE d.issuer=? AND d.owner=? ORDER BY d.created_at DESC,d.device",
        )
        .bind(fingerprint)
        .bind(self.issuer)
        .bind(self.owner)
        .fetch_all(self.pool)
        .await
        .map_err(storage_error("list Connections devices"))?;
        let mut result = Vec::with_capacity(rows.len());
        for row in rows {
            let entry = Device {
                device_key_id: row.get("device"),
                created_at: row.get("created_at"),
                revoked_at: row.get("revoked_at"),
                current: row.get("current_device"),
            };
            if entry.current && entry.revoked_at.is_some() {
                return Err(denied());
            }
            result.push(entry);
        }
        Ok(result)
    }

    pub async fn revoke(
        &self,
        key: &str,
        fingerprint: &str,
    ) -> TalosResult<Vec<(String, Option<i64>)>> {
        let db = |e| storage_error("revoke Connections device")(e);
        let mut tx = self.pool.begin().await.map_err(db)?;
        let row = sqlx::query(
            "UPDATE connection_devices SET revoked_at=coalesce(revoked_at,?)
            WHERE issuer=? AND owner=? AND device=? AND NOT EXISTS (
            SELECT 1 FROM connection_device_sessions s JOIN connection_devices d
            ON s.issuer=d.issuer AND s.owner=d.owner AND s.device=d.device
            WHERE s.issuer=? AND s.owner=? AND s.fingerprint=? AND d.revoked_at IS NOT NULL)",
        )
        .bind(chrono::Utc::now().timestamp())
        .bind(self.issuer)
        .bind(self.owner)
        .bind(key)
        .bind(self.issuer)
        .bind(self.owner)
        .bind(fingerprint)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if row.rows_affected() == 0 {
            return Err(denied());
        }
        let rows = sqlx::query(
            "SELECT fingerprint, expires_at FROM connection_device_sessions
            WHERE issuer=? AND owner=? AND device=?",
        )
        .bind(self.issuer)
        .bind(self.owner)
        .bind(key)
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(rows
            .into_iter()
            .map(|r| (r.get("fingerprint"), r.get("expires_at")))
            .collect())
    }
}
