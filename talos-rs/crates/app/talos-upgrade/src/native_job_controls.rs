//! Move pause state to the same host that owns the native scheduler before SQL drops it.
use sqlx::SqlitePool;
use std::path::Path;
use talos_config::YamlConfigStore;
use talos_error::{TalosError, TalosResult};

pub(crate) async fn migrate(
    pool: &SqlitePool,
    config: &Path,
    migrations: &Path,
) -> TalosResult<()> {
    if !migrations
        .join("202612200031_native_job_controls.sql")
        .is_file()
    {
        return Ok(());
    }
    let tables: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN ('automation_native_job_controls','management_host_identity')")
        .fetch_one(pool).await.map_err(read_error)?;
    if tables != 2 {
        return Ok(());
    }
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT h.host_id,c.job_id FROM automation_native_job_controls c
         JOIN management_host_identity h ON h.singleton=1 AND c.execution_instance_id=h.host_id
         WHERE c.paused=1 ORDER BY c.job_id",
    )
    .fetch_all(pool)
    .await
    .map_err(read_error)?;
    if rows.is_empty() {
        return Ok(());
    }
    // A failed YAML write leaves the old table and SQL ledger intact. Reapplying
    // these pauses is safe if a later SQL migration fails before runtime starts.
    let store = YamlConfigStore::new(config.to_path_buf());
    for (host, job) in rows {
        store.set_native_job_paused(&host, &job, true)?;
    }
    Ok(())
}
fn read_error(error: sqlx::Error) -> TalosError {
    TalosError::internal_with_source("Read native maintenance pause upgrade state.", error)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool() -> SqlitePool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql("CREATE TABLE management_host_identity(singleton INTEGER,host_id TEXT);
            INSERT INTO management_host_identity VALUES(1,'current');
            CREATE TABLE automation_native_job_controls(execution_instance_id TEXT,job_id TEXT,paused INTEGER);
            INSERT INTO automation_native_job_controls VALUES('other','dream-memory-maintenance',1),
                ('current','profile-usage-retention',0);")
            .execute(&pool).await.unwrap();
        pool
    }

    #[tokio::test]
    async fn upgrade_reads_yaml_only_for_a_paused_current_host_and_replays_safely() {
        let directory = tempfile::tempdir().unwrap();
        let migrations = directory.path();
        std::fs::write(migrations.join("202612200031_native_job_controls.sql"), "").unwrap();
        let config = directory.path().join("talos.yaml");
        let pool = pool().await;
        migrate(&pool, &config, migrations).await.unwrap();
        assert!(!config.exists());
        sqlx::query("UPDATE automation_native_job_controls SET paused=1 WHERE execution_instance_id='current'")
            .execute(&pool).await.unwrap();
        assert!(migrate(&pool, &config, migrations).await.is_err());
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM automation_native_job_controls")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rows, 2);
        std::fs::write(&config, "timezone: Asia/Shanghai\n").unwrap();
        migrate(&pool, &config, migrations).await.unwrap();
        migrate(&pool, &config, migrations).await.unwrap();
        let store = YamlConfigStore::new(config);
        assert_eq!(
            store.load_native_job_pauses("current").unwrap(),
            vec!["profile-usage-retention"]
        );
        assert!(store.load_native_job_pauses("other").unwrap().is_empty());
        sqlx::raw_sql(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../../conf/migrations/sqlite/202612200031_native_job_controls.sql"
        )))
        .execute(&pool)
        .await
        .unwrap();
        migrate(&pool, directory.path(), migrations).await.unwrap();
    }
}
