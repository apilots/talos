use std::fs;

use chrono::{TimeZone, Utc};
use chrono_tz::UTC;

use super::bundle::current_memory_date;
use super::{
    DreamMemorySourceReplace, MemoryImportance, MemoryKind, MemorySearchQuery, MemoryStore,
};
use talos_memory::{
    DreamMemoryDate, DreamMemoryDayRevision, DreamMemoryDaySnapshot, DreamMemoryDocument,
    DreamMemoryDocumentContext, DreamMemoryEntry, DreamMemoryProvenance, DreamMemorySourceRange,
    DreamMemoryWriteRequest, MemoryCandidate, MemoryId, MemoryProducer, MemoryScope,
    MemorySessionId, MemoryTimezone, MemoryUserId, MemoryWriteBatch,
};

#[path = "entry_list_tests.rs"]
mod entry_list_tests;
#[path = "maintenance_tests.rs"]
mod maintenance_tests;
#[path = "workspace_scope_tests.rs"]
mod workspace_scope_tests;

const TEST_ID: &str = "mem_0123456789abcdef0123456789abcdef";

async fn test_memory_env() -> (tempfile::TempDir, MemoryStore, MemoryScope) {
    let workspace = tempfile::tempdir().expect("workspace");
    let store = test_store(workspace.path()).await;
    let scope = memory_scope(workspace.path(), "user-1");
    (workspace, store, scope)
}

async fn seeded_memory_env(
    date: &str,
    content: &str,
) -> (tempfile::TempDir, MemoryStore, MemoryScope) {
    let workspace = tempfile::tempdir().expect("workspace");
    write_memory_file(workspace.path(), date, content);
    let store = test_store(workspace.path()).await;
    let scope = memory_scope(workspace.path(), "user-1");
    (workspace, store, scope)
}

async fn search_len(store: &MemoryStore, scope: &MemoryScope, text: &str) -> usize {
    store
        .search(scope, &search_query(text))
        .await
        .expect("search")
        .len()
}

fn generated_entry<'a>(
    id: &'a str,
    title: &'a str,
    body: &'a str,
    kind: MemoryKind,
    importance: MemoryImportance,
    session_id: &'a str,
    (from_seq, until_seq): (u64, u64),
) -> TestMemoryEntry<'a> {
    TestMemoryEntry {
        kind,
        importance,
        provenance: TestMemoryProvenance::Generated {
            session_id,
            from_seq,
            until_seq,
        },
        ..test_entry(id, title, body)
    }
}

async fn replace_doc(
    store: &MemoryStore,
    scope: &MemoryScope,
    date: &str,
    expected: &str,
    updated: &str,
) -> talos_error::TalosResult<()> {
    store
        .replace_source(DreamMemorySourceReplace {
            scope,
            memory_dirname: "memory",
            source_date: DreamMemoryDate::parse(date).expect("source date"),
            expected_content: Some(expected),
            updated,
            timezone: UTC,
        })
        .await
}

async fn test_store(root: &std::path::Path) -> MemoryStore {
    let database = root.join("memory-index.sqlite");
    MemoryStore::open(&database).await.expect("memory store")
}

fn memory_scope(root: &std::path::Path, user_id: &str) -> MemoryScope {
    memory_scope_for_workspace(root, "default", user_id)
}

fn memory_scope_for_workspace(
    root: &std::path::Path,
    workspace_id: &str,
    user_id: &str,
) -> MemoryScope {
    MemoryScope {
        workspace_id: workspace_id.to_string(),
        user_id: user_id.to_string(),
        workspace_root: root.to_path_buf(),
    }
}

fn write_memory_file(root: &std::path::Path, date: &str, content: &str) {
    let memory_dir = root.join("memory");
    fs::create_dir_all(&memory_dir).expect("memory directory");
    fs::write(memory_dir.join(format!("{date}.md")), content).expect("memory file");
}

async fn write_current_batch(
    store: &MemoryStore,
    scope: &MemoryScope,
    batch: &MemoryWriteBatch,
) -> talos_error::TalosResult<()> {
    let request = dream_write_request(&scope.workspace_root, batch);
    store.write_batch(scope, "memory", UTC, &request).await
}

fn dream_write_request(
    root: &std::path::Path,
    batch: &MemoryWriteBatch,
) -> DreamMemoryWriteRequest {
    dream_write_request_for_producer(
        root,
        MemoryProducer::Provider(talos_types::AgentProviderKind::Kernel),
        batch,
    )
}

fn dream_write_request_for_producer(
    root: &std::path::Path,
    producer: MemoryProducer,
    batch: &MemoryWriteBatch,
) -> DreamMemoryWriteRequest {
    let date = Utc
        .timestamp_opt(batch.occurred_at, 0)
        .single()
        .expect("Dream Memory timestamp")
        .format("%Y-%m-%d")
        .to_string();
    let date = DreamMemoryDate::parse(&date).expect("Dream Memory date");
    let content = fs::read_to_string(root.join("memory").join(format!("{date}.md"))).ok();
    DreamMemoryWriteRequest::from_snapshot(
        &DreamMemoryDaySnapshot::new(
            date,
            DreamMemoryDayRevision::from_content(content.as_deref()),
            Vec::new(),
        ),
        producer,
        batch.clone(),
    )
}

#[derive(Clone, Copy)]
enum TestMemoryProvenance<'a> {
    UserAuthored,
    Generated {
        session_id: &'a str,
        from_seq: u64,
        until_seq: u64,
    },
}

#[derive(Clone, Copy)]
struct TestMemoryEntry<'a> {
    memory_id: &'a str,
    title: &'a str,
    body: &'a str,
    occurred_at: i64,
    kind: MemoryKind,
    importance: MemoryImportance,
    provenance: TestMemoryProvenance<'a>,
}

fn canonical_memory(date: &str, entries: &[TestMemoryEntry<'_>]) -> String {
    let context = DreamMemoryDocumentContext::new(
        MemoryUserId::parse("user-1").expect("user id"),
        DreamMemoryDate::parse(date).expect("memory date"),
        MemoryTimezone::new(UTC),
    );
    let generated_at = entries
        .first()
        .expect("canonical memory fixture requires one entry")
        .occurred_at;
    let mut document = DreamMemoryDocument::new(
        context,
        MemoryProducer::User("user-1".to_string()),
        generated_at,
    )
    .expect("Dream Memory document");
    for entry in entries {
        let provenance = match entry.provenance {
            TestMemoryProvenance::UserAuthored => DreamMemoryProvenance::UserAuthored,
            TestMemoryProvenance::Generated {
                session_id,
                from_seq,
                until_seq,
            } => DreamMemoryProvenance::Generated {
                session_id: MemorySessionId::parse(session_id).expect("session id"),
                source_range: DreamMemorySourceRange::new(from_seq, until_seq)
                    .expect("source range"),
            },
        };
        document
            .create_entry(
                DreamMemoryEntry::builder()
                    .memory_id(MemoryId::parse(entry.memory_id).expect("memory id"))
                    .title(entry.title)
                    .body(entry.body)
                    .occurred_at(entry.occurred_at)
                    .kind(entry.kind)
                    .importance(entry.importance)
                    .provenance(provenance)
                    .build()
                    .expect("memory entry"),
            )
            .expect("create memory entry");
    }
    document.render().expect("render Dream Memory")
}

fn test_entry<'a>(memory_id: &'a str, title: &'a str, body: &'a str) -> TestMemoryEntry<'a> {
    TestMemoryEntry {
        memory_id,
        title,
        body,
        occurred_at: 1_784_251_800,
        kind: MemoryKind::Fact,
        importance: MemoryImportance::Normal,
        provenance: TestMemoryProvenance::UserAuthored,
    }
}

#[tokio::test]
async fn rebuild_rejects_source_sequences_outside_sqlite_integer_bounds() {
    let content = canonical_memory(
        "2026-07-17",
        &[generated_entry(
            TEST_ID,
            "Invalid range",
            "Invalid range.",
            MemoryKind::Fact,
            MemoryImportance::Normal,
            "session-1",
            (i64::MAX as u64 + 1, i64::MAX as u64 + 1),
        )],
    );
    let (_workspace, store, scope) = seeded_memory_env("2026-07-17", &content).await;
    let error = store
        .rebuild_scope(&scope, "memory", UTC)
        .await
        .expect_err("out-of-range sequence must fail");
    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
}

fn search_query(text: &str) -> MemorySearchQuery {
    search_query_limit(text, 6)
}

fn search_query_limit(text: &str, limit: u32) -> MemorySearchQuery {
    MemorySearchQuery {
        active_project_id: None,
        text: text.to_string(),
        limit,
        kinds: None,
        since_at: None,
        until_at: None,
    }
}

fn memory_batch(
    session_id: &str,
    occurred_at: i64,
    source_from_seq: u64,
    source_until_seq: u64,
    body: &str,
) -> MemoryWriteBatch {
    MemoryWriteBatch {
        project_id: None,
        session_id: session_id.to_string(),
        occurred_at,
        source_from_seq,
        source_until_seq,
        candidates: vec![MemoryCandidate {
            ttl_seconds: None,
            title: "Durable memory".to_string(),
            body: body.to_string(),
            kind: MemoryKind::Fact,
            importance: MemoryImportance::Normal,
        }],
    }
}

#[tokio::test]
async fn rebuild_search_and_get_use_markdown_as_source() {
    let content = canonical_memory(
        "2026-07-17",
        &[
            generated_entry(
                TEST_ID,
                "Durable preference",
                "The user prefers concise architecture proposals.",
                MemoryKind::Preference,
                MemoryImportance::High,
                "session-1",
                (12, 18),
            ),
            test_entry(
                "mem_11111111111111111111111111111111",
                "Existing note",
                "SQLite can be rebuilt from Markdown.",
            ),
            TestMemoryEntry {
                occurred_at: 1_784_246_400,
                ..test_entry(
                    "mem_22222222222222222222222222222222",
                    "Untimed note",
                    "Midnight default memory.",
                )
            },
        ],
    );
    let (workspace, store, scope) = seeded_memory_env("2026-07-17", &content).await;

    store
        .rebuild_scope(&scope, "memory", UTC)
        .await
        .expect("first rebuild");
    let first = store
        .search(&scope, &search_query("concise architecture"))
        .await
        .expect("search");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].memory.kind, MemoryKind::Preference);
    assert_eq!(first[0].memory.importance, MemoryImportance::High);
    assert_eq!(first[0].rank, 1);
    assert_eq!(
        store
            .get(&scope, first[0].memory.memory_id.as_str())
            .await
            .expect("get memory"),
        Some(first[0].memory.clone())
    );

    store
        .rebuild_scope(&scope, "memory", UTC)
        .await
        .expect("repeat rebuild");
    let rebuild_query = search_query("SQLite");
    let rebuilt_id = store
        .search(&scope, &rebuild_query)
        .await
        .expect("rebuild search")[0]
        .memory
        .memory_id
        .clone();
    let untimed = store
        .search(&scope, &search_query("Midnight default"))
        .await
        .expect("user-authored search");
    assert_eq!(
        untimed[0].memory.provenance,
        DreamMemoryProvenance::UserAuthored
    );
    assert_eq!(untimed[0].memory.occurred_at, 1_784_246_400);
    assert_eq!(
        fs::read_to_string(workspace.path().join("memory/2026-07-17.md")).expect("read source"),
        content
    );

    drop(store);
    fs::remove_file(workspace.path().join("memory-index.sqlite")).expect("remove derived index");
    let rebuilt_store = test_store(workspace.path()).await;
    rebuilt_store
        .rebuild_scope(&scope, "memory", UTC)
        .await
        .expect("rebuild deleted index");
    assert_eq!(
        rebuilt_store
            .search(&scope, &rebuild_query)
            .await
            .expect("search rebuilt index")[0]
            .memory
            .memory_id,
        rebuilt_id
    );
}

#[tokio::test]
async fn rebuild_uses_the_configured_memory_directory() {
    let workspace = tempfile::tempdir().expect("workspace");
    let memory_dir = workspace.path().join("journal");
    fs::create_dir_all(&memory_dir).expect("memory directory");
    fs::write(
        memory_dir.join("2026-07-17.md"),
        canonical_memory(
            "2026-07-17",
            &[test_entry(
                TEST_ID,
                "Configured source",
                "The configured directory is canonical.",
            )],
        ),
    )
    .expect("memory file");
    let store = test_store(workspace.path()).await;
    let scope = memory_scope(workspace.path(), "user-1");

    store
        .rebuild_scope(&scope, "journal", UTC)
        .await
        .expect("rebuild configured directory");
    assert_eq!(search_len(&store, &scope, "configured directory").await, 1);
}

#[tokio::test]
async fn search_preview_uses_the_same_case_insensitive_match_as_search() {
    let body = format!("{} architecture decision", "prefix ".repeat(80));
    let content = canonical_memory("2026-07-17", &[test_entry(TEST_ID, "Long note", &body)]);
    let (_workspace, store, scope) = seeded_memory_env("2026-07-17", &content).await;
    store
        .rebuild_scope(&scope, "memory", UTC)
        .await
        .expect("rebuild");
    let result = store
        .search(&scope, &search_query_limit("ARCHITECTURE", 1))
        .await
        .expect("search");
    assert!(result[0].preview.contains("architecture decision"));
}

#[tokio::test]
async fn rebuild_replaces_changed_sources_and_isolates_workspace_user_root_scopes() {
    let content = canonical_memory(
        "2026-07-17",
        &[test_entry(TEST_ID, "First note", "alpha memory")],
    );
    let (workspace, store, user_one) = seeded_memory_env("2026-07-17", &content).await;
    let user_two = memory_scope(workspace.path(), "user-2");
    let other_workspace = tempfile::tempdir().expect("other workspace");
    let other_workspace_id_scope =
        memory_scope_for_workspace(workspace.path(), "other-workspace", "user-1");
    let other_root_scope = memory_scope(other_workspace.path(), "user-1");
    store
        .rebuild_scope(&user_one, "memory", UTC)
        .await
        .expect("user one rebuild");
    store
        .rebuild_scope(&user_two, "memory", UTC)
        .await
        .expect("user two rebuild");
    write_memory_file(
        workspace.path(),
        "2026-07-17",
        &canonical_memory(
            "2026-07-17",
            &[test_entry(TEST_ID, "First note", "alpha memory")],
        ),
    );
    store
        .rebuild_scope(&other_workspace_id_scope, "memory", UTC)
        .await
        .expect("other workspace id rebuild");
    write_memory_file(
        other_workspace.path(),
        "2026-07-17",
        &canonical_memory(
            "2026-07-17",
            &[test_entry(TEST_ID, "Workspace note", "gamma memory")],
        ),
    );
    store
        .rebuild_scope(&other_root_scope, "memory", UTC)
        .await
        .expect("other workspace rebuild");

    write_memory_file(
        workspace.path(),
        "2026-07-17",
        &canonical_memory(
            "2026-07-17",
            &[test_entry(TEST_ID, "Second note", "beta memory")],
        ),
    );
    store
        .rebuild_scope(&user_one, "memory", UTC)
        .await
        .expect("changed rebuild");

    let (listed, next) = store
        .list_entries(&user_one, &Default::default())
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].preview, "beta memory");
    assert!(next.is_none());
    assert_eq!(search_len(&store, &user_one, "alpha").await, 0);
    assert_eq!(search_len(&store, &user_one, "beta").await, 1);
    assert_eq!(
        search_len(&store, &other_workspace_id_scope, "alpha").await,
        1
    );
    assert_eq!(search_len(&store, &other_root_scope, "gamma").await, 1);

    fs::remove_file(workspace.path().join("memory/2026-07-17.md")).expect("remove memory source");
    store
        .rebuild_scope(&user_one, "memory", UTC)
        .await
        .expect("deleted source rebuild");
    assert_eq!(search_len(&store, &user_one, "beta").await, 0);
    assert_eq!(search_len(&store, &user_two, "alpha").await, 1);
}

#[tokio::test]
async fn write_batch_is_idempotent_and_immediately_searchable() {
    let (workspace, store, scope) = test_memory_env().await;
    assert!(store
        .list_scope_dates(&scope, "memory", UTC)
        .await
        .expect("empty bundle navigation")
        .is_empty());
    assert!(workspace.path().join("memory/index.md").exists());
    assert!(!workspace.path().join("memory/log.md").exists());
    let batch = MemoryWriteBatch {
        project_id: None,
        session_id: "session-1".to_string(),
        occurred_at: 1_784_251_800,
        source_from_seq: 12,
        source_until_seq: 18,
        candidates: vec![MemoryCandidate {
            ttl_seconds: None,
            title: "Durable preference".to_string(),
            body: "The user prefers concise architecture proposals.".to_string(),
            kind: MemoryKind::Preference,
            importance: MemoryImportance::High,
        }],
    };

    let first_request = dream_write_request(workspace.path(), &batch);
    let retry_request = dream_write_request(workspace.path(), &batch);
    let (first_write, retry_write) = tokio::join!(
        store.write_batch(&scope, "memory", UTC, &first_request),
        store.write_batch(&scope, "memory", UTC, &retry_request),
    );
    assert_eq!(
        usize::from(first_write.is_ok()) + usize::from(retry_write.is_ok()),
        1
    );
    let conflict = first_write
        .err()
        .or_else(|| retry_write.err())
        .expect("stale write");
    assert!(conflict.is_code(talos_error::ErrorCode::Conflict));
    write_current_batch(&store, &scope, &batch)
        .await
        .expect("fresh idempotent retry");

    let results = store
        .search(&scope, &search_query("concise architecture"))
        .await
        .expect("search written memory");
    assert_eq!(results.len(), 1);
    assert!(matches!(
        results[0].memory.provenance,
        DreamMemoryProvenance::Generated {
            source_range,
            ..
        } if source_range == DreamMemorySourceRange::new(12, 18).expect("source range")
    ));
    let memory_dir = workspace.path().join("memory");
    let daily = fs::read_to_string(memory_dir.join("2026-07-17.md")).expect("read written memory");
    assert_eq!(daily.matches("talos:dream-memory:entry").count(), 1);
    assert!(daily.contains("generated:"));
    assert!(daily.contains("by: provider/kernel"));
    let index = fs::read_to_string(memory_dir.join("index.md")).expect("read bundle index");
    assert_eq!(
        talos_memory::DreamMemoryBundle::parse_index_dates(&index).expect("parse bundle index"),
        vec![DreamMemoryDate::parse("2026-07-17").expect("date")]
    );
    assert!(index.contains("Contains 1 durable memory: Durable preference."));
    let log = fs::read_to_string(memory_dir.join("log.md")).expect("read bundle log");
    assert_eq!(log.matches(" revision `").count(), 1);
    assert!(log.contains("Contains 1 durable memory: Durable preference."));
    assert!(log.contains(&format!(
        "## {}",
        current_memory_date(UTC).expect("current log date")
    )));

    drop(store);
    fs::remove_file(workspace.path().join("memory-index.sqlite")).expect("remove derived index");
    let recovered_store = test_store(workspace.path()).await;
    let mut regenerated_batch = batch.clone();
    regenerated_batch.candidates[0].body = "A different regenerated memory.".to_string();
    write_current_batch(&recovered_store, &scope, &regenerated_batch)
        .await
        .expect("retry uses canonical Markdown after the index sync fails");
    assert_eq!(
        recovered_store
            .search(&scope, &search_query("concise architecture"),)
            .await
            .expect("search recovered memory")
            .len(),
        1
    );
    assert!(recovered_store
        .search(&scope, &search_query("different regenerated"),)
        .await
        .expect("search regenerated memory")
        .is_empty());
}

#[tokio::test]
async fn write_batch_with_empty_retry_recovers_committed_markdown() {
    let (workspace, store, scope) = test_memory_env().await;
    let batch = memory_batch(
        "session-1",
        1_784_251_800,
        12,
        18,
        "Canonical memory survives index failure.",
    );
    write_current_batch(&store, &scope, &batch)
        .await
        .expect("write canonical Markdown");

    drop(store);
    fs::remove_file(workspace.path().join("memory-index.sqlite")).expect("remove derived index");
    let recovered_store = test_store(workspace.path()).await;
    let mut empty_retry = batch;
    empty_retry.candidates.clear();
    write_current_batch(&recovered_store, &scope, &empty_retry)
        .await
        .expect("empty retry syncs canonical Markdown");

    assert_eq!(
        recovered_store
            .search(&scope, &search_query("survives index failure"),)
            .await
            .expect("search recovered memory")
            .len(),
        1
    );
}

#[tokio::test]
async fn write_batch_rejects_partial_range_overlap_before_changing_markdown() {
    let (workspace, store, scope) = test_memory_env().await;
    let first = memory_batch("session-1", 1_784_251_800, 10, 20, "First range.");
    write_current_batch(&store, &scope, &first)
        .await
        .expect("write first range");
    let path = workspace.path().join("memory/2026-07-17.md");
    let original = fs::read_to_string(&path).expect("read first range");
    let overlapping = memory_batch("session-1", 1_784_251_800, 20, 30, "Overlapping range.");

    let error = write_current_batch(&store, &scope, &overlapping)
        .await
        .expect_err("partial overlap must fail");

    assert!(error.is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(
        fs::read_to_string(path).expect("read unchanged source"),
        original
    );
}

#[tokio::test]
async fn concurrent_cross_date_writes_preserve_scope_uniqueness() {
    let (workspace, store, scope) = test_memory_env().await;
    let first = memory_batch("session-1", 1_784_251_800, 10, 20, "Canonical record.");
    let second = memory_batch("session-1", 1_784_338_200, 10, 20, "Canonical record.");

    let first_request = dream_write_request(workspace.path(), &first);
    let second_request = dream_write_request(workspace.path(), &second);
    let (first_result, second_result) = tokio::join!(
        store.write_batch(&scope, "memory", UTC, &first_request),
        store.write_batch(&scope, "memory", UTC, &second_request),
    );

    assert_eq!(
        usize::from(first_result.is_ok()) + usize::from(second_result.is_ok()),
        1
    );
    for error in [first_result.err(), second_result.err()]
        .into_iter()
        .flatten()
    {
        assert!(error.is_code(talos_error::ErrorCode::Conflict));
    }
    assert_eq!(
        [
            workspace.path().join("memory/2026-07-17.md"),
            workspace.path().join("memory/2026-07-18.md"),
        ]
        .into_iter()
        .filter(|path| path.exists())
        .count(),
        1
    );
}

#[tokio::test]
async fn write_batch_rejects_an_invalid_source_in_the_same_scope() {
    let (workspace, store, scope) = test_memory_env().await;
    let first = memory_batch("session-1", 1_784_251_800, 1, 2, "First source record.");
    write_current_batch(&store, &scope, &first)
        .await
        .expect("write first record");
    write_memory_file(
        workspace.path(),
        "2026-07-18",
        "## Invalid\nmemory_id: invalid\n\nMalformed unrelated source.\n",
    );
    let second = memory_batch("session-1", 1_784_251_800, 3, 4, "Second source record.");

    let error = write_current_batch(&store, &scope, &second)
        .await
        .expect_err("scope validation must reject an invalid source");

    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn search_applies_filters_weight_and_stable_rank() {
    let content = canonical_memory(
        "2026-07-17",
        &[
            generated_entry(
                "mem_11111111111111111111111111111111",
                "Architecture preference",
                "The user prefers concise architecture. 中文架构记忆。 The user said \"concise\".",
                MemoryKind::Preference,
                MemoryImportance::High,
                "session-1",
                (1, 1),
            ),
            generated_entry(
                "mem_22222222222222222222222222222222",
                "Architecture episode",
                "The user reviewed concise architecture.",
                MemoryKind::Episode,
                MemoryImportance::Low,
                "session-2",
                (2, 2),
            ),
        ],
    );
    let (_workspace, store, scope) = seeded_memory_env("2026-07-17", &content).await;
    store
        .rebuild_scope(&scope, "memory", UTC)
        .await
        .expect("rebuild");

    let ranked = store
        .search(
            &scope,
            &MemorySearchQuery {
                since_at: Some(1784251800),
                until_at: Some(1784251800),
                ..search_query("concise architecture")
            },
        )
        .await
        .expect("ranked search");
    assert_eq!(
        ranked
            .iter()
            .map(|record| (record.memory.memory_id.as_str(), record.rank))
            .collect::<Vec<_>>(),
        vec![
            ("mem_11111111111111111111111111111111", 1),
            ("mem_22222222222222222222222222222222", 2),
        ]
    );

    let filtered = store
        .search(
            &scope,
            &MemorySearchQuery {
                kinds: Some(vec![MemoryKind::Preference]),
                ..search_query("架构")
            },
        )
        .await
        .expect("short filtered search");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].memory.kind, MemoryKind::Preference);
    assert!(filtered[0].preview.chars().count() <= 300);
    assert_eq!(search_len(&store, &scope, "\"concise\"").await, 1);
}

#[tokio::test]
async fn rebuild_rejects_noncanonical_plain_headings() {
    let (_workspace, store, scope) = seeded_memory_env(
        "2026-07-17",
        "## Audit scope\n\n- Preserve existing Markdown memory\n",
    )
    .await;
    let error = store
        .rebuild_scope(&scope, "memory", UTC)
        .await
        .expect_err("runtime must reject noncanonical Markdown");
    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn corrupt_index_is_recreated_from_markdown() {
    let content = canonical_memory(
        "2026-07-17",
        &[test_entry(
            TEST_ID,
            "Recoverable note",
            "canonical markdown survives",
        )],
    );
    let (workspace, store, scope) = seeded_memory_env("2026-07-17", &content).await;
    drop(store);
    fs::write(workspace.path().join("memory/log.md"), "invalid log").expect("corrupt derived log");
    let database = workspace.path().join("memory-index.sqlite");
    fs::write(&database, b"not a sqlite database").expect("corrupt index");

    let store = MemoryStore::open(&database)
        .await
        .expect("corrupt index should be replaced");
    store
        .rebuild_scope(&scope, "memory", UTC)
        .await
        .expect("rebuild from markdown");
    assert_eq!(search_len(&store, &scope, "canonical markdown").await, 1);
    let rebuilt_log =
        fs::read_to_string(workspace.path().join("memory/log.md")).expect("read rebuilt log");
    assert!(rebuilt_log.contains("**Recovery**:"));
}

#[tokio::test]
async fn source_edit_keeps_generated_provenance_immutable() {
    let current = canonical_memory(
        "2026-07-17",
        &[generated_entry(
            TEST_ID,
            "Durable preference",
            "The user prefers concise proposals.",
            MemoryKind::Preference,
            MemoryImportance::High,
            "session-1",
            (12, 18),
        )],
    );
    let (_workspace, store, scope) = seeded_memory_env("2026-07-17", &current).await;
    let updated = current.replace(
        "- **Occurred At:** 1784251800",
        "- **Occurred At:** 1784251801",
    );
    let error = replace_doc(&store, &scope, "2026-07-17", &current, &updated)
        .await
        .expect_err("generated provenance must be immutable");
    assert!(error.is_code(talos_error::ErrorCode::Conflict));
}

#[tokio::test]
async fn same_content_source_replace_preserves_scope_and_index_invariants() {
    let content = canonical_memory(
        "2026-07-17",
        &[test_entry(
            TEST_ID,
            "Canonical source",
            "Same-content replace must synchronize this source.",
        )],
    );
    let (workspace, store, scope) = seeded_memory_env("2026-07-17", &content).await;

    replace_doc(&store, &scope, "2026-07-17", &content, &content)
        .await
        .expect("same-content replace synchronizes source");
    assert_eq!(
        store
            .search(&scope, &search_query_limit("synchronize this source", 1))
            .await
            .expect("search synchronized source")
            .len(),
        1
    );

    let duplicate = canonical_memory(
        "2026-07-18",
        &[TestMemoryEntry {
            occurred_at: 1_784_338_200,
            ..test_entry(
                TEST_ID,
                "Duplicate source",
                "The same id must remain unique across dates.",
            )
        }],
    );
    write_memory_file(workspace.path(), "2026-07-18", &duplicate);
    let conflict = replace_doc(&store, &scope, "2026-07-17", &content, &content)
        .await
        .expect_err("same-content replace must validate the complete scope");
    assert!(conflict.is_code(talos_error::ErrorCode::Conflict));

    fs::remove_file(workspace.path().join("memory/2026-07-18.md"))
        .expect("remove conflicting source");
    store.pool.close().await;
    replace_doc(&store, &scope, "2026-07-17", &content, &content)
        .await
        .expect_err("failed same-content index sync must retain stale marker");
    assert!(workspace.path().join(".dream-memory-index-stale").exists());

    let recovered = test_store(workspace.path()).await;
    let records = recovered
        .search_scope(
            &scope,
            "memory",
            UTC,
            &search_query_limit("synchronize this source", 1),
        )
        .await
        .expect("read boundary rebuilds stale same-content index");
    assert_eq!(records.len(), 1);
    let memory_dir = workspace.path().join("memory");
    assert!(memory_dir.join("index.md").exists());
    assert!(memory_dir.join("log.md").exists());
    assert_eq!(
        fs::read_to_string(memory_dir.join("log.md"))
            .expect("read recovered bundle log")
            .matches(" revision `")
            .count(),
        1
    );
    assert!(!workspace.path().join(".dream-memory-index-stale").exists());
}

#[tokio::test]
async fn committed_markdown_recovers_a_stale_index_on_the_next_read_boundary() {
    let (workspace, store, scope) = test_memory_env().await;
    store.pool.close().await;
    let batch = memory_batch("session-1", 1_784_251_800, 12, 18, "recover stale index");

    write_current_batch(&store, &scope, &batch)
        .await
        .expect_err("closed index must fail after the Markdown commit");
    assert!(workspace.path().join(".dream-memory-index-stale").exists());

    let recovered = test_store(workspace.path()).await;
    let records = recovered
        .search_scope(&scope, "memory", UTC, &search_query("recover stale index"))
        .await
        .expect("search recovered index");

    assert_eq!(records.len(), 1);
    assert!(!workspace.path().join(".dream-memory-index-stale").exists());
}

#[tokio::test]
async fn lifecycle_survives_edits_archive_rebuild_and_restore() {
    let (workspace, store, scope) = test_memory_env().await;
    let mut batch = memory_batch("s1", 1_784_251_800, 1, 3, "archipelago");
    batch.project_id = Some("project-a".to_string());
    batch.candidates[0].ttl_seconds = std::num::NonZeroU64::new(3_000_000_000);
    write_current_batch(&store, &scope, &batch).await.unwrap();
    let first = store
        .search(&scope, &search_query("archipelago"))
        .await
        .unwrap()
        .remove(0)
        .memory;
    assert_eq!(
        first.metadata.durability,
        talos_memory::MemoryDurability::Temporary {
            expires_at: 4_784_251_800
        }
    );
    assert_eq!(
        first.metadata.project_id.as_ref().unwrap().as_str(),
        "project-a"
    );
    let (listed, _) = store
        .list_entries(&scope, &Default::default())
        .await
        .unwrap();
    assert_eq!(listed[0].memory.metadata, first.metadata);
    let id = first.memory_id.as_str();
    let date = "2026-07-17";
    let path = workspace.path().join("memory/2026-07-17.md");
    let original = fs::read_to_string(&path).unwrap();
    let stale = dream_write_request(workspace.path(), &batch);
    let forged = original.replace("project-a", "project-b");
    assert!(replace_doc(&store, &scope, date, &original, &forged)
        .await
        .is_err());
    let invalid = original.replace("temporary", "permanent");
    assert!(replace_doc(&store, &scope, date, &original, &invalid)
        .await
        .is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let archived = original.replace("Archived:** false", "Archived:** true");
    replace_doc(&store, &scope, date, &original, &archived)
        .await
        .unwrap();
    assert!(store
        .write_batch(&scope, "memory", UTC, &stale)
        .await
        .is_err());
    write_current_batch(&store, &scope, &batch).await.unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), archived);
    assert!(store
        .list_entries(&scope, &Default::default())
        .await
        .unwrap()
        .0
        .is_empty());
    fs::remove_file(workspace.path().join("memory/index.md")).unwrap();
    fs::remove_file(workspace.path().join("memory/log.md")).unwrap();
    let fresh = MemoryStore::in_memory().await.unwrap();
    for _ in 0..2 {
        fresh.rebuild_scope(&scope, "memory", UTC).await.unwrap();
        assert_eq!(search_len(&fresh, &scope, "ar").await, 0);
        assert_eq!(search_len(&fresh, &scope, "archipelago").await, 0);
        assert!(fresh.get(&scope, id).await.unwrap().is_none());
        let saved: (String, i64, bool, String, String, i64, i64) = sqlx::query_as(
            "SELECT durability, expires_at, archived, project_id, session_id, source_from_seq, source_until_seq FROM memory_entries WHERE memory_id=?"
        ).bind(id).fetch_one(&fresh.pool).await.unwrap();
        assert_eq!(
            saved,
            (
                "temporary".into(),
                4_784_251_800,
                true,
                "project-a".into(),
                "s1".into(),
                1,
                3
            )
        );
        assert!(
            !fs::read_to_string(workspace.path().join("memory/index.md"))
                .unwrap()
                .contains(&first.title)
        );
    }
    replace_doc(&fresh, &scope, date, &archived, &original)
        .await
        .unwrap();
    assert_eq!(fresh.get(&scope, id).await.unwrap().unwrap(), first);
}

#[tokio::test]
async fn lifecycle_migration_preserves_existing_rows() {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    use sqlx::migrate::Migrate;
    let migrations = &super::store::SQLITE_MIGRATOR;
    {
        let mut connection = pool.acquire().await.unwrap();
        connection.ensure_migrations_table().await.unwrap();
        connection
            .apply(migrations.iter().next().unwrap())
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO memory_entries (workspace_id,user_id,workspace_root,memory_id,title,body,kind,importance,occurred_at,source_path,source_date) VALUES ('w','u','root',?,'title','body','fact','normal',1784251800,'memory/2026-07-17.md','2026-07-17')")
        .bind(TEST_ID).execute(&pool).await.unwrap();
    migrations.run(&pool).await.unwrap();
    let scope = memory_scope_for_workspace(std::path::Path::new("root"), "w", "u");
    let store = MemoryStore { pool };
    let record = store.get(&scope, TEST_ID).await.unwrap().unwrap();
    assert_eq!(
        record.metadata,
        talos_memory::DreamMemoryMetadata::default()
    );
    assert_eq!(search_len(&store, &scope, "title").await, 1);
}

#[tokio::test]
async fn expired_entries_remain_editable_but_are_not_retrieved_after_rebuild() {
    let (workspace, store, scope) = test_memory_env().await;
    let mut batch = memory_batch("s1", 946_684_800, 1, 3, "rhinoceros");
    batch.candidates[0].ttl_seconds = std::num::NonZeroU64::new(10);
    write_current_batch(&store, &scope, &batch).await.unwrap();
    let file = workspace.path().join("memory/2000-01-01.md");
    let original = fs::read_to_string(&file).unwrap();
    let fresh = MemoryStore::in_memory().await.unwrap();
    fresh.rebuild_scope(&scope, "memory", UTC).await.unwrap();
    for index in [&store, &fresh] {
        let id: String = sqlx::query_scalar(
            "SELECT memory_id FROM memory_entries WHERE expires_at=946684810 AND archived=0",
        )
        .fetch_one(&index.pool)
        .await
        .unwrap();
        assert!(index
            .list_entries(&scope, &Default::default())
            .await
            .unwrap()
            .0
            .is_empty());
        assert_eq!(search_len(index, &scope, "rh").await, 0);
        assert_eq!(search_len(index, &scope, "rhinoceros").await, 0);
        assert!(index.get(&scope, &id).await.unwrap().is_none());
    }
    assert_eq!(fs::read_to_string(file).unwrap(), original);
    let stripped = original
        .lines()
        .filter(|line| !line.starts_with("- **Formation:** "))
        .collect::<Vec<_>>()
        .join("\n");
    let stripped = stripped.replace(
        "- **Durability:** temporary\n- **Expires At:** 946684810\n- **Archived:** false\n",
        "",
    );
    assert!(
        replace_doc(&fresh, &scope, "2000-01-01", &original, &stripped)
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::Conflict)
    );
    let updated = original.replace("rhinoceros", "edited");
    replace_doc(&fresh, &scope, "2000-01-01", &original, &updated)
        .await
        .unwrap();
    let permanent = updated.replace("temporary\n- **Expires At:** 946684810", "permanent");
    replace_doc(&fresh, &scope, "2000-01-01", &updated, &permanent)
        .await
        .unwrap();
    assert_eq!(search_len(&fresh, &scope, "edited").await, 1);
}

#[tokio::test]
async fn session_memory_search_prioritizes_projects_before_limiting_both_query_paths() {
    let (_workspace, store, scope) = test_memory_env().await;
    let now = Utc::now().timestamp();
    for (index, project) in [Some("active"), None, Some("other")]
        .into_iter()
        .enumerate()
    {
        let mut batch = memory_batch(
            &format!("s{index}"),
            now - [60 * 86_400, 86_400, 0][index],
            1,
            3,
            "cinnamon",
        );
        batch.project_id = project.map(str::to_owned);
        write_current_batch(&store, &scope, &batch).await.unwrap();
    }
    for text in ["ci", "cinnamon"] {
        let mut query = search_query(text);
        let original = store.search(&scope, &query).await.unwrap();
        assert_eq!(
            original[0]
                .memory
                .metadata
                .project_id
                .as_ref()
                .unwrap()
                .as_str(),
            "other"
        );
        query.active_project_id = Some("active".into());
        let ranked = store.search(&scope, &query).await.unwrap();
        let projects = ranked
            .iter()
            .map(|row| {
                row.memory
                    .metadata
                    .project_id
                    .as_ref()
                    .map(talos_memory::MemoryProjectId::as_str)
            })
            .collect::<Vec<_>>();
        assert_eq!(projects, [Some("active"), None, Some("other")]);
        let historical = &ranked[0].memory;
        assert_eq!(historical.occurred_at, now - 60 * 86_400);
        assert_eq!(
            store
                .get(&scope, historical.memory_id.as_str())
                .await
                .unwrap()
                .as_ref(),
            Some(historical)
        );
        query.limit = 1;
        assert_eq!(store.search(&scope, &query).await.unwrap(), ranked[..1]);
        let unrelated = memory_scope(&scope.workspace_root, "bob");
        assert!(store.search(&unrelated, &query).await.unwrap().is_empty());
    }
}
