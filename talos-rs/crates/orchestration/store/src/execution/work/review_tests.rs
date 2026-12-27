use super::*;

async fn correction<'a>(store: &SqliteExecutionStore, fact: &Terminal<'a>) -> Terminal<'a> {
    let offset = sqlx::query_scalar(
            "INSERT INTO execution_events(session_id,generation,turn_id,sequence,settlement_json)
             SELECT session_id,generation,'edit',1,settlement_json FROM execution_events WHERE event_offset=?
             RETURNING event_offset",
        ).bind(fact.offset).fetch_one(&store.pool).await.unwrap();
    Terminal {
        turn: "edit",
        request: "edit",
        offset,
        ..*fact
    }
}

#[tokio::test]
async fn review_is_bound_to_the_completed_revision_even_when_changes_overtake_the_return() {
    for edit_first in [Some(false), Some(true), None] {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
            .await
            .unwrap();
        for statement in [
            "INSERT INTO agent_teams(team_id,user_id,name,name_key) VALUES('team','alice','Team','team')",
            "INSERT INTO agents(agent_id,user_id,conversation_session_id,name_key,team_id,role) VALUES
                ('linus','alice','session','linus','team','leader'),
                ('turing','alice','peer','turing','team','member')",
            "INSERT INTO agent_work(work_id,owner_id,request_id,objective,outcome,updated_at)
                VALUES('patch','linus','turn','Implement','Private notes',1)",
        ] {
            sqlx::query(statement).execute(&store.pool).await.unwrap();
        }
        let owner = AgentSessionContext {
            session_kind: SessionKind::Primary,
            bound_agent_id: Some("linus".into()),
            ..session()
        };
        let offset = run(&store, &owner, None).await;
        let fact = Terminal {
            session: "session",
            generation: 0,
            turn: "turn",
            offset,
            agent: "linus",
            request: "turn",
            at: 1,
        };
        let notice = PrimaryTurnOutcomeNotice {
            kind: PrimaryTurnOutcomeKind::Handoff,
            request_id: Some("turn".into()),
            agent_ids: vec![],
            file_ids: None,
            text: None,
            error: None,
        };
        let review = |version| Action::Send {
            file_ids: vec!["evidence".into()],
            recipient: "turing".into(),
            purpose: "request",
            text: "Review shared diff".into(),
            review: Some(("patch".into(), version)),
        };
        assert!(store
            .commit_agent_terminal(&fact, Some(&notice), vec![review(2)])
            .await
            .is_err());
        store
            .commit_agent_terminal(&fact, Some(&notice), vec![review(1)])
            .await
            .unwrap();
        sqlx::query("UPDATE execution_events SET settled=1 WHERE event_offset=?")
            .bind(offset)
            .execute(&store.pool)
            .await
            .unwrap();
        let request = store
            .agent_delivery(&format!("agent_{offset}_0"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(request.target_session, "peer");
        assert_eq!(request.file_ids.as_deref(), Some(r#"["evidence"]"#));
        assert_eq!(request.origin().revision, 1);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&request.brief).unwrap(),
            serde_json::json!({"review":{"workId":"patch","revision":1},"text":"Review shared diff"})
        );
        let reviewer = AgentSessionContext {
            session_id: "peer".into(),
            bound_agent_id: Some("turing".into()),
            ..owner
        };
        let done = run(&store, &reviewer, Some(request.origin())).await;
        let exchange = store.agent_exchange("session", "turn").await.unwrap();
        assert_eq!(exchange.len(), 1);
        assert_eq!(exchange[0].text, "Review shared diff");
        assert!(store
            .agent_exchange("peer", "turn")
            .await
            .unwrap()
            .is_empty());
        let Some(edit_first) = edit_first else {
            sqlx::query("UPDATE execution_events SET settled=1 WHERE session_id='peer'")
                .execute(&store.pool)
                .await
                .unwrap();
            store.clear(&reviewer, 0).await.unwrap();
            store.close_detached_requests().await.unwrap();
            store.close_detached_requests().await.unwrap();
            let summary = store
                .agent_delivery(&format!("return_{offset}"))
                .await
                .unwrap()
                .unwrap();
            assert!(summary.brief.contains("no longer available"));
            continue;
        };
        let reply = Terminal {
            session: "peer",
            agent: "turing",
            request: &request.operation_id,
            offset: done,
            ..fact
        };
        let edit = correction(&store, &fact).await;
        let summary = format!("return_{offset}");
        for is_edit in [edit_first, !edit_first] {
            if is_edit {
                let change = || Action::Continue {
                    file_ids: vec![],
                    work: "patch".into(),
                    revision: 1,
                    objective: "Change patch".into(),
                };
                if edit_first {
                    sqlx::query("INSERT INTO automation_sessions(session_id,owner,context_json,coordinator_id)
                        VALUES('session','alice','{}','peer')").execute(&store.pool).await.unwrap();
                    sqlx::query("INSERT INTO automation_definitions(id,session_id,kind,body,pending_turn_id)
                        VALUES('loop','session','loop',json_object('id','loop','sessionId','session','status','active'),'turn')")
                        .execute(&store.pool).await.unwrap();
                    assert!(store
                        .commit_agent_terminal(&edit, Some(&notice), vec![change()])
                        .await
                        .unwrap_err()
                        .is_code(talos_error::ErrorCode::Conflict));
                    sqlx::query(
                        "UPDATE automation_definitions SET pending_turn_id=NULL WHERE id='loop'",
                    )
                    .execute(&store.pool)
                    .await
                    .unwrap();
                }
                store
                    .commit_agent_terminal(&edit, Some(&notice), vec![change()])
                    .await
                    .unwrap();
            } else {
                store
                    .commit_agent_terminal(
                        &reply,
                        Some(&notice),
                        vec![Action::Finish(
                            "Looks good".into(),
                            vec!["review-note".into()],
                        )],
                    )
                    .await
                    .unwrap();
                sqlx::query("UPDATE execution_events SET settled=1 WHERE event_offset=?")
                    .bind(done)
                    .execute(&store.pool)
                    .await
                    .unwrap();
                let history = store.agent_exchange("session", "turn").await.unwrap();
                assert_eq!(history[1].sender, "turing");
                assert_eq!(history[1].text, "Looks good");
                let source: i64 = sqlx::query_scalar(
                    "SELECT source_offset FROM agent_operations WHERE operation_id=?",
                )
                .bind(&summary)
                .fetch_one(&store.pool)
                .await
                .unwrap();
                assert_eq!(source, offset);
                if !edit_first {
                    let current = store.agent_delivery(&summary).await.unwrap().unwrap();
                    assert!(current.brief.contains("Looks good"));
                    assert_eq!(current.revision, 0);
                }
            }
        }
        let updated = store.agent_delivery(&summary).await.unwrap().unwrap();
        assert!(updated.file_ids.is_none());
        assert_eq!(updated.revision, i64::from(!edit_first));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&updated.brief).unwrap(),
            serde_json::json!([["turing", {
                "review": {"workId":"patch","revision":1},
                "result":"Revision changed. Fresh review required."
            }]])
        );
    }
}

#[tokio::test]
async fn corrections_remove_only_superseded_results_and_fence_stale_rejections() {
    for (late_sibling, replace_both) in [(false, false), (false, true), (true, false)] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("execution.sqlite");
        let (primary, fact, _) = parallel_handoff(&db).await;
        let store = SqliteExecutionStore::open(&db).await.unwrap();
        let jobs = store.pending_agent_deliveries(None).await.unwrap();
        let joined = format!("return_{}", fact.offset);
        let finish = async |index: usize, result: Action| {
            let d = store.agent_delivery(&jobs[index].1).await.unwrap().unwrap();
            let scope = AgentSessionContext {
                session_id: d.target_session.clone(),
                session_kind: SessionKind::Work,
                ..primary.clone()
            };
            let offset = run(&store, &scope, Some(d.origin())).await;
            let work = Terminal {
                session: &scope.session_id,
                offset,
                ..fact
            };
            store
                .commit_agent_terminal(&work, None, vec![result])
                .await
                .unwrap();
        };
        let sibling = || finish(1, Action::Finish("valid".into(), vec!["kept".into()]));
        finish(0, Action::Finish("stale".into(), vec![])).await;
        if !late_sibling {
            sibling().await;
        }
        let old = store.agent_delivery(&joined).await.unwrap();
        assert_eq!(old.is_none(), late_sibling);
        let edit = correction(&store, &fact).await;
        let changes = jobs
            .iter()
            .take(if replace_both { 2 } else { 1 })
            .map(|(_, id, _)| Action::Continue {
                file_ids: vec![],
                work: id.clone(),
                revision: 1,
                objective: "Revise".into(),
            })
            .collect();
        store
            .commit_agent_terminal(&edit, None, changes)
            .await
            .unwrap();
        if let Some(old) = old {
            assert!(old.brief.contains("stale"));
            let mut tx = store.pool.begin().await.unwrap();
            let origin = old.origin();
            let admission =
                SqliteExecutionStore::admit_agent_input(&mut tx, &origin, &primary, 0, "stale")
                    .await;
            assert!(admission
                .unwrap_err()
                .is_code(talos_error::ErrorCode::PermissionDenied));
            tx.rollback().await.unwrap();
            store
                .reject_agent_delivery(&joined, old.revision)
                .await
                .unwrap();
        } else {
            sibling().await;
        }
        let current = store.agent_delivery(&joined).await.unwrap();
        if replace_both {
            assert!(current.is_none());
        } else {
            let current = current.unwrap();
            assert_eq!(current.brief, r#"[["g1","valid"]]"#);
            assert_eq!(current.file_ids.as_deref(), Some(r#"["kept"]"#));
            store
                .reject_agent_delivery(&joined, current.revision)
                .await
                .unwrap();
            assert!(store.agent_delivery(&joined).await.unwrap().is_none());
        }
    }
}
