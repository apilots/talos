//! Disposable offline codec for the 0.1.23 importer. No runtime callers.
use std::io::{BufRead, Write};
use std::path::Path;
use talos_agent_api::{AgentEvent, AgentTurnRef};
use talos_store::{SqliteExecutionStore, TurnLog};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if run().await.is_err() {
        eprintln!("Offline store validation failed");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let path = std::env::args().nth(1).ok_or("missing database")?;
    let path = Path::new(&path);
    if std::env::args().nth(2).as_deref() == Some("--verify") {
        return verify(path).await;
    }
    std::fs::File::create_new(path)?;
    let pool =
        sqlx::SqlitePool::connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(path))
            .await?;
    talos_store::migration::run_embedded_migrations(&pool).await?;
    pool.close().await;
    let log = TurnLog::new(path);
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    writeln!(output, "ready")?;
    output.flush()?;
    loop {
        let mut header = String::new();
        if input.read_line(&mut header)? == 0 {
            return Err("missing verification".into());
        }
        let (key, generation, end, count): (String, u64, i64, usize) =
            serde_json::from_str(&header)?;
        if count == 0 {
            break;
        }
        let mut records = Vec::new();
        let mut valid = true;
        for _ in 0..count {
            let mut buf = Vec::new();
            input.read_until(b'\n', &mut buf)?;
            if buf.pop() != Some(b'\n') {
                return Err("incomplete".into());
            }
            valid &= serde_json::from_slice::<AgentEvent>(&buf)
                .is_ok_and(|ev| ev.identity.session_id == key);
            records.push(buf);
        }
        if valid {
            let ranges = log.append(&key, generation, end, &records)?;
            writeln!(output, "{}", ranges.last().ok_or("no records")?.end())?;
        } else {
            writeln!(output, "invalid")?;
        }
        output.flush()?;
    }
    verify(path).await
}

async fn decode_column<T: serde::de::DeserializeOwned>(
    pool: &sqlx::SqlitePool,
    query: &str,
) -> Result<()> {
    for body in sqlx::query_scalar::<_, String>(query)
        .fetch_all(pool)
        .await?
    {
        serde_json::from_str::<T>(&body).map_err(|_| {
            eprintln!("Invalid staged {}", std::any::type_name::<T>());
            "Invalid staged record"
        })?;
    }
    Ok(())
}

async fn verify(path: &Path) -> Result<()> {
    let store = SqliteExecutionStore::open_current(path).await?;
    let pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(path)
            .read_only(true),
    )
    .await?;
    decode_column::<agent_protocol::AgentSessionContext>(
        &pool,
        "SELECT binding_json FROM sessions WHERE binding_json IS NOT NULL",
    )
    .await?;
    decode_column::<agent_protocol::SessionSettings>(&pool, "SELECT settings FROM sessions")
        .await?;
    decode_column::<agent_protocol::SessionStatistics>(
        &pool,
        "SELECT initial_statistics FROM sessions",
    )
    .await?;
    decode_column::<agent_protocol::AgentContext>(
        &pool,
        "SELECT context_json FROM automation_sessions",
    )
    .await?;
    decode_column::<agent_protocol::AgentExecutionCommand>(
        &pool,
        "SELECT request_json FROM turn_admissions",
    )
    .await?;
    decode_column::<agent_protocol::AgentExecutionSettlement>(
        &pool,
        "SELECT settlement_json FROM execution_events WHERE settlement_json IS NOT NULL",
    )
    .await?;
    decode_column::<talos_agent_api::TimelineSystemNotice>(
        &pool,
        "SELECT notice_json FROM timeline WHERE notice_json IS NOT NULL",
    )
    .await?;
    let turns: Vec<(String,String)> = sqlx::query_as(
        "SELECT DISTINCT session_id,turn_id FROM execution_events WHERE event_kind='messageCompleted'"
    ).fetch_all(&pool).await?;
    for (session, turn) in turns {
        let id = AgentTurnRef::new(&session, &turn);
        let mut after = 0;
        loop {
            let page = store
                .history_messages(&id, Some(after), 100, 16 * 1024 * 1024)
                .await?;
            if !page.has_more {
                break;
            }
            if page.covered_until_event_seq <= after {
                return Err("stalled history read".into());
            }
            after = page.covered_until_event_seq;
        }
    }
    Ok(())
}
