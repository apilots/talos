use super::*;

#[tokio::test]
async fn review_is_bound_to_the_completed_revision_even_when_changes_overtake_the_return() {
    for edit_first in [false, true] {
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
        let reply = Terminal {
            session: "peer",
            agent: "turing",
            request: &request.operation_id,
            offset: done,
            ..fact
        };
        let correction = sqlx::query_scalar(
            "INSERT INTO execution_events(session_id,generation,turn_id,sequence,settlement_json)
             SELECT session_id,generation,'edit',1,settlement_json FROM execution_events WHERE event_offset=?
             RETURNING event_offset",
        ).bind(offset).fetch_one(&store.pool).await.unwrap();
        let edit = Terminal {
            turn: "edit",
            request: "edit",
            offset: correction,
            ..fact
        };
        let summary = format!("return_{offset}");
        for is_edit in [edit_first, !edit_first] {
            if is_edit {
                store
                    .commit_agent_terminal(
                        &edit,
                        Some(&notice),
                        vec![Action::Continue {
                            file_ids: vec![],
                            work: "patch".into(),
                            revision: 1,
                            objective: "Change patch".into(),
                        }],
                    )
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
