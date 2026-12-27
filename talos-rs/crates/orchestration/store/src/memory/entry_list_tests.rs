use chrono_tz::UTC;
use serde_json::json;
use talos_types::{MemoryEntryListRequest, MemoryImportance, MemoryKind};

use super::{
    canonical_memory, seeded_memory_env, test_entry, test_memory_env, TestMemoryEntry, TEST_ID,
};

#[tokio::test]
async fn list_entries_pages_by_time_and_id_and_filters_before_limiting() {
    let at = 1_784_251_800;
    let content = canonical_memory(
        "2026-07-17",
        &[
            test_entry(
                "mem_22222222222222222222222222222222",
                "Second",
                "same time",
            ),
            TestMemoryEntry {
                occurred_at: at - 1,
                ..test_entry(TEST_ID, "Older", "previous")
            },
            TestMemoryEntry {
                importance: MemoryImportance::High,
                kind: MemoryKind::Decision,
                ..test_entry(
                    "mem_11111111111111111111111111111111",
                    "First",
                    "selected 中文",
                )
            },
        ],
    );
    let (_workspace, store, scope) = seeded_memory_env("2026-07-17", &content).await;
    store.rebuild_scope(&scope, "memory", UTC).await.unwrap();

    let mut request = MemoryEntryListRequest {
        limit: Some(1),
        ..Default::default()
    };
    for title in ["First", "Second", "Older"] {
        let (rows, cursor) = store
            .list_entries_scope(&scope, "memory", UTC, &request)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].memory.title, title);
        assert_eq!(cursor.is_some(), title != "Older");
        request.cursor = cursor;
    }
    for (filters, expected) in [
        (
            json!({"sinceAt": at, "untilAt": at}),
            vec!["First", "Second"],
        ),
        (json!({"untilAt": at - 1}), vec!["Older"]),
        (json!({"kinds": ["fact"], "limit": 1}), vec!["Second"]),
        (json!({"importance": "normal"}), vec!["Second", "Older"]),
        (json!({"query": "中文"}), vec!["First"]),
        (json!({"query": "previous"}), vec!["Older"]),
    ] {
        let filters = serde_json::from_value(filters).unwrap();
        let (rows, _) = store.list_entries(&scope, &filters).await.unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row.memory.title.as_str())
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[tokio::test]
async fn list_entries_rejects_invalid_filters_and_cursors() {
    let (_workspace, store, scope) = test_memory_env().await;
    for filters in [
        json!({"query": " "}),
        json!({"cursor": "0:invalid"}),
        json!({"limit": 101}),
        json!({"limit": 0}),
        json!({"sinceAt": 2, "untilAt": 1}),
        json!({"kinds": []}),
    ] {
        let request = serde_json::from_value(filters).unwrap();
        assert!(store
            .list_entries(&scope, &request)
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::InvalidRequest));
    }
}
