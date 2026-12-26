use super::super::{source::parse_day, DreamMerge};
use super::*;

const START: i64 = 1_784_251_800;
const TTL: u64 = 3_000_000_000;

async fn seed(store: &MemoryStore, scope: &MemoryScope) {
    for i in 0..2 {
        let mut batch = memory_batch(
            &format!("source-{i}"),
            START + 86_400 * i,
            1,
            3,
            &format!("original source {i}"),
        );
        batch.candidates[0].ttl_seconds = std::num::NonZeroU64::new(TTL);
        batch.project_id = Some("repo".into());
        write_current_batch(store, scope, &batch).await.unwrap();
    }
}

fn merge() -> DreamMerge {
    DreamMerge {
        indices: vec![0, 1],
        rewrite: None,
    }
}

#[tokio::test]
async fn maintenance_checks_source_versions_and_preserves_user_edits() {
    let (_root, store, scope) = test_memory_env().await;
    seed(&store, &scope).await;
    let mut permanent = memory_batch("other", START, 5, 6, "permanent");
    write_current_batch(&store, &scope, &permanent)
        .await
        .unwrap();
    permanent.session_id = "expired".into();
    permanent.candidates[0].ttl_seconds = std::num::NonZeroU64::new(1);
    write_current_batch(&store, &scope, &permanent)
        .await
        .unwrap();
    let snapshot = store
        .maintenance_batch(&scope, "memory", UTC)
        .await
        .unwrap();
    assert_eq!(snapshot.entries().len(), 3);
    let path = scope.workspace_root.join("memory/2026-07-17.md");
    let content = fs::read_to_string(&path).unwrap();
    let edited = content.replace("original source 0", "manual");
    replace_doc(&store, &scope, "2026-07-17", &content, &edited)
        .await
        .unwrap();
    assert!(snapshot
        .commit(&store, START + 1, vec![])
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(fs::read_to_string(&path).unwrap(), edited);
    let next = store
        .maintenance_batch(&scope, "memory", UTC)
        .await
        .unwrap();
    assert_eq!(next.entries().len(), 2);
    next.commit(&store, START + 1, vec![]).await.unwrap();
    let after = fs::read_to_string(&path).unwrap();
    assert_eq!(after.matches("Archived:** true").count(), 1);
    assert!(after.contains("manual"));
    assert_eq!(search_len(&store, &scope, "manual").await, 1);
}

#[tokio::test]
async fn maintenance_retains_longest_source_verbatim_and_rebuilds_lineage() {
    let (_root, store, scope) = test_memory_env().await;
    seed(&store, &scope).await;
    let snapshot = store
        .maintenance_batch(&scope, "memory", UTC)
        .await
        .unwrap();
    let refs: Vec<_> = snapshot
        .entries()
        .iter()
        .map(|(date, entry)| (*date, entry))
        .collect();
    assert!(DreamMemoryEntry::replacement(&refs, Some(("bad", "extension"))).is_err());
    snapshot.commit(&store, START, vec![merge()]).await.unwrap();
    let rebuilt = MemoryStore::in_memory().await.unwrap();
    rebuilt.rebuild_scope(&scope, "memory", UTC).await.unwrap();
    let hits = rebuilt
        .search(&scope, &search_query("original"))
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    let record = &hits[0].memory;
    assert_eq!(record.body, "original source 1");
    assert_eq!(
        record.metadata.durability.expires_at(),
        Some(START + 86_400 + TTL as i64)
    );
    let stamp = record.formation.as_ref().unwrap();
    assert_eq!(stamp.contributors.len(), 2);
    assert!(!stamp.pending);
    for origin in &stamp.contributors {
        let raw = fs::read_to_string(
            scope
                .workspace_root
                .join(format!("memory/{}.md", origin.date)),
        )
        .unwrap();
        assert!(raw.contains(&origin.memory_id));
        assert!(raw.contains("Archived:** true"));
    }
}

#[tokio::test]
async fn invalid_rewrite_does_not_block_expiry_or_other_rewrites() {
    let (_root, store, scope) = test_memory_env().await;
    for i in 0..5 {
        let mut batch = memory_batch(
            &format!("source-{i}"),
            START + 86_400 * i,
            1,
            3,
            &format!("item{i}"),
        );
        let ttl = if i == 0 { 1 } else { TTL - (86_400 * i) as u64 };
        batch.candidates[0].ttl_seconds = std::num::NonZeroU64::new(ttl);
        write_current_batch(&store, &scope, &batch).await.unwrap();
    }
    let batch = store
        .maintenance_batch(&scope, "memory", UTC)
        .await
        .unwrap();
    let rewrite = |indices, body: &str| DreamMerge {
        indices,
        rewrite: Some(("synthesis".into(), body.into())),
    };
    batch
        .commit(
            &store,
            START + 1,
            vec![
                rewrite(vec![0, 1], "## Invalid heading"),
                rewrite(vec![2, 3], "valid synthesis"),
            ],
        )
        .await
        .unwrap();
    assert_eq!(search_len(&store, &scope, "item4").await, 1);
    assert_eq!(search_len(&store, &scope, "item3").await, 1);
    assert_eq!(search_len(&store, &scope, "item2").await, 0);
    assert_eq!(search_len(&store, &scope, "item1").await, 0);
    assert_eq!(search_len(&store, &scope, "synthesis").await, 1);
    let expired = fs::read_to_string(scope.workspace_root.join("memory/2026-07-17.md")).unwrap();
    assert!(expired.contains("Archived:** true"));
    let fresh = store
        .maintenance_batch(&scope, "memory", UTC)
        .await
        .unwrap();
    assert_eq!(fresh.entries().len(), 3);
}

#[tokio::test]
async fn interrupted_maintenance_rechecks_both_sides_before_retirement() {
    for scenario in ["partial", "manual_source", "manual_target"] {
        let (_root, store, scope) = test_memory_env().await;
        seed(&store, &scope).await;
        let batch = store
            .maintenance_batch(&scope, "memory", UTC)
            .await
            .unwrap();
        let refs: Vec<_> = batch
            .entries()
            .iter()
            .map(|(date, entry)| (*date, entry))
            .collect();
        let (date, replacement) = DreamMemoryEntry::replacement(&refs, None).unwrap();
        let target = scope.workspace_root.join(format!("memory/{date}.md"));
        let earlier = scope.workspace_root.join("memory/2026-07-17.md");
        let mut day = parse_day(
            &scope.user_id,
            date,
            &fs::read_to_string(&target).unwrap(),
            UTC,
        )
        .unwrap();
        day.create_entry(replacement).unwrap();
        if scenario == "partial" {
            day.replace_entry(refs[0].1.archive().unwrap()).unwrap();
        }
        let mut rendered = day.render().unwrap();
        if scenario == "manual_source" {
            fs::write(
                &earlier,
                fs::read_to_string(&earlier)
                    .unwrap()
                    .replace("original source 0", "manual edit"),
            )
            .unwrap();
        }
        if scenario == "manual_target" {
            let pos = rendered.rfind("original source 1").unwrap();
            rendered.replace_range(pos..pos + "original source 1".len(), "manual edit");
        }
        fs::write(&target, rendered).unwrap();
        let rebuilt = MemoryStore::in_memory().await.unwrap();
        rebuilt.rebuild_scope(&scope, "memory", UTC).await.unwrap();
        let current = fs::read_to_string(&target).unwrap();
        let old = fs::read_to_string(&earlier).unwrap();
        assert_eq!(old.contains("Archived:** true"), scenario == "partial");
        assert_eq!(
            current.contains("Archived:** true"),
            scenario != "manual_target"
        );
        assert_eq!(
            search_len(&rebuilt, &scope, "manual").await,
            usize::from(scenario != "partial")
        );
        rebuilt.rebuild_scope(&scope, "memory", UTC).await.unwrap();
        assert_eq!(current, fs::read_to_string(&target).unwrap());
        assert_eq!(old, fs::read_to_string(&earlier).unwrap());
        if scenario == "manual_target" {
            // Subsequent passes neither bill the same pair nor collide with the
            // edited target ID. Its contributors can still expire independently.
            // The target day can lose its last active input independently.
            let current = current.replacen("Archived:** false", "Archived:** true", 1);
            fs::write(&target, &current).unwrap();
            for now in [START, START + TTL as i64] {
                let next = rebuilt
                    .maintenance_batch(&scope, "memory", UTC)
                    .await
                    .unwrap();
                assert!(next.entries().is_empty());
                next.commit(&rebuilt, now, vec![]).await.unwrap();
            }
            assert_eq!(current, fs::read_to_string(&target).unwrap());
            assert!(fs::read_to_string(&earlier)
                .unwrap()
                .contains("Archived:** true"));
        }
    }
}
