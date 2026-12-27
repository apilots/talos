use super::*;
use talos_memory::{
    DreamMemoryDocument, DreamMemoryDocumentContext, MemoryCandidate, MemoryProducer,
    MemoryTimezone, MemoryUserId, MemoryWriteBatch,
};

fn entry(index: u8, project: &str, kind: MemoryKind, body: &str, expiry: i64) -> Entry {
    let date = DreamMemoryDate::parse(&format!("2026-07-{index:02}")).unwrap();
    let context = DreamMemoryDocumentContext::new(
        MemoryUserId::parse("alice").unwrap(),
        date,
        MemoryTimezone::new(talos_config::parse_timezone("UTC").unwrap()),
    );
    let occurred_at = 1_782_864_000 + i64::from(index - 1) * 86_400;
    let mut doc = DreamMemoryDocument::new(
        context,
        MemoryProducer::Provider(talos_types::AgentProviderKind::Kernel),
        occurred_at,
    )
    .unwrap();
    doc.append_batch(&MemoryWriteBatch {
        session_id: format!("s{index}"),
        project_id: Some(project.into()),
        occurred_at,
        source_from_seq: 1,
        source_until_seq: 3,
        candidates: vec![MemoryCandidate {
            kind,
            title: "Release".into(),
            body: body.into(),
            importance: talos_types::MemoryImportance::Normal,
            ttl_seconds: std::num::NonZeroU64::new(u64::try_from(expiry - occurred_at).unwrap()),
        }],
    })
    .unwrap();
    (date, doc.entries()[0].clone())
}

const END: i64 = 2_000_000_000;

#[test]
fn local_selection_filters_expiry_occurrences_and_same_day_or_different_project() {
    let mut entries = vec![
        entry(1, "a", MemoryKind::Fact, "identical", END),
        entry(2, "b", MemoryKind::Fact, "identical", END),
        entry(3, "a", MemoryKind::Fact, "identical", END - 1),
        entry(4, "a", MemoryKind::Episode, "identical", END),
        entry(5, "a", MemoryKind::Episode, "identical", END),
        entry(6, "a", MemoryKind::Task, "pay bill", END),
        entry(7, "a", MemoryKind::Task, "pay bill", END),
    ];
    entries.push(entries[0].clone());
    let (exact, pairs) = candidates(&entries, END - 1, &HashSet::new());
    assert!(exact.is_empty() && pairs.is_empty());
    let (exact, pairs) = candidates(&entries, END - 2, &HashSet::new());
    assert_eq!(exact.len(), 1);
    assert_eq!(exact[0].indices, [0, 2]);
    assert!(pairs.is_empty());
}

#[test]
fn similarity_requires_at_least_one_observation_in_the_last_thirty_days() {
    let mut entries = [
        entry(1, "a", MemoryKind::Fact, "release channel is blue", END),
        entry(
            2,
            "a",
            MemoryKind::Fact,
            "release channel is blue today",
            END,
        ),
    ];
    let boundary = entries[1].1.occurred_at() + 30 * 86_400;
    for _ in 0..2 {
        assert_eq!(candidates(&entries, boundary, &HashSet::new()).1.len(), 1);
        let (exact, pairs) = candidates(&entries, boundary + 1, &HashSet::new());
        assert!(exact.is_empty() && pairs.is_empty());
        entries.reverse();
    }
}

#[test]
fn model_decisions_cannot_wipe_groups_or_extend_earlier_facts() {
    let mut entries = vec![
        entry(1, "a", MemoryKind::Fact, "release channel is blue", END),
        entry(
            2,
            "a",
            MemoryKind::Fact,
            "release channel is blue today",
            END - 1,
        ),
        entry(3, "b", MemoryKind::Fact, "release channel is green", END),
        entry(
            4,
            "b",
            MemoryKind::Fact,
            "release channel is green today",
            END,
        ),
        entry(5, "a", MemoryKind::Decision, "release channel is blue", END),
        entry(
            6,
            "a",
            MemoryKind::Decision,
            "release channel is blue today",
            END,
        ),
    ];
    let now = entries.last().unwrap().1.occurred_at();
    let (_, pairs) = candidates(&entries, now, &HashSet::new());
    assert_eq!(pairs, [[1, 0], [4, 5]]);
    let reviewed = pairs
        .iter()
        .map(|&pair| fingerprints(&entries, pair))
        .collect();
    assert_eq!(candidates(&entries, now, &reviewed).1, [[2, 3]]);
    for response in [
        "",
        "[]",
        "bad",
        r#"[{"group":0,"action":"skip"}]"#,
        r#"[{"group":0,"action":"rewrite","title":"a","body":"injected"}]"#,
        r#"[{"group":1,"action":"rewrite","title":"a","body":" "}]"#,
        r#"[{"group":1,"action":"rewrite","title":"a","body":"not\u0000valid"}]"#,
        r#"[{"group":0,"action":"covered"},{"group":0,"action":"skip"}]"#,
        r#"[{"group":9,"action":"covered"}]"#,
        r#"[{"group":0,"action":"covered","body":"injected"}]"#,
    ] {
        assert!(
            decisions(&entries, &pairs, response).0.is_empty(),
            "{response}"
        );
    }
    let (merges, _) = decisions(
        &entries,
        &pairs,
        r#"[{"group":0,"action":"covered"},{"group":1,"action":"rewrite","title":" a ","body":"merged\n"}]"#,
    );
    assert_eq!(merges.len(), 2);
    assert_eq!(merges[0].indices, [1, 0]);
    assert_eq!(merges[0].rewrite, None);
    assert_eq!(merges[1].rewrite, Some(("a".into(), "merged".into())));
    let sources = [(&entries[4]), (&entries[5])].map(|(date, entry)| (*date, entry));
    let (_, rewritten) = DreamMemoryEntry::replacement(&sources, Some(("a", "merged"))).unwrap();
    assert_eq!(rewritten.body(), "merged");
    assert_eq!(rewritten.metadata().durability.expires_at(), Some(END));
    entries.extend((7..=25).map(|i| {
        entry(
            i,
            "a",
            MemoryKind::Preference,
            &format!("release colour {i}"),
            END,
        )
    }));
    assert_eq!(
        candidates(&entries, now, &HashSet::new()).1.len(),
        MAX_PAIRS
    );
}

#[path = "consolidation_scope_tests.rs"]
mod scope_tests;
