use super::*;

#[test]
fn a_peer_can_ask_its_requester_but_cannot_delegate_back_or_invent_authority() {
    let ancestors = ["g1".to_owned()];
    let context = DecisionContext {
        agent_id: "linus",
        question_from: None,
        requester: Some("g1"),
        peers: vec![
            Peer {
                agent_id: "g1",
                name: "G1",
                role: "leader",
            },
            Peer {
                agent_id: "turing",
                name: "Turing",
                role: "member",
            },
        ],
        ancestors: &ancestors,
        recent_work: vec![],
    };
    let attach = context
        .decide(r#"{"v":1,"action":"assign","tasks":[{"title":"Inspection","objective":"inspect","fileIds":["sent"]}]}"#)
        .unwrap();
    assert!(attach.files_allowed(&["sent".into()]));
    assert!(!attach.files_allowed(&["private".into()]));
    let delegate = r#"{"v":1,"action":"message","requests":[{"agentId":"g1","text":"Check"}]}"#;
    assert!(context.decide(delegate).is_err());
    assert!(context.decide(&delegate.replace("g1", "turing")).is_ok());
    let question = r#"{"v":1,"action":"message","requests":[{"agentId":"g1","text":"Which project?","purpose":"clarification"}]}"#;
    assert!(context.decide(question).is_ok());
    assert!(context
        .decide(&question.replace("clarification", "update"))
        .is_err());
    let batch = r#"{"v":1,"action":"message","requests":[{"agentId":"g1","text":"Which project?","purpose":"clarification"},{"agentId":"turing","text":"Inspect"}]}"#;
    assert!(context.decide(batch).is_err());
    assert!(context
        .decide(&batch.replace("clarification", "update"))
        .is_ok());
    for invalid in [
        r#"{"v":1,"action":"cancel","requestId":"unverified"}"#,
        r#"{"v":1,"action":"reply","text":"yes","approved":true}"#,
        r#"{"v":1,"action":"assign","tasks":[{"objective":"ok"},{"objective":" "}]}"#,
        r#"{"v":1,"action":"continue","tasks":[{"workId":"foreign","revision":1,"objective":"run"}]}"#,
    ] {
        assert!(context.decide(invalid).is_err());
        assert!(context.decide(&format!("```json\n{invalid}\n```")).is_err());
    }
}

#[test]
fn review_requires_a_visible_completed_revision_and_never_grants_approval() {
    let mut context = DecisionContext {
        agent_id: "linus",
        question_from: None,
        requester: None,
        peers: vec![Peer {
            agent_id: "turing",
            name: "Turing",
            role: "member",
        }],
        ancestors: &[],
        recent_work: vec![WorkSummary {
            work_id: "patch".into(),
            revision: 2,
            objective: "Implement".into(),
            project_id: None,
            outcome: Some("Done".into()),
        }],
    };
    let request = r#"{"v":1,"action":"message","requests":[{"agentId":"turing","text":"Review","review":{"workId":"patch","revision":2}}]}"#;
    assert!(context.decide(request).is_ok());
    for invalid in [
        request.replace("patch", "other"),
        request.replace(":2", ":1"),
        request.replace(":2", r#":2,"approved":true"#),
    ] {
        assert!(context.decide(&invalid).is_err());
    }
    context.recent_work[0].outcome = None;
    assert!(context.decide(request).is_err());
}

#[test]
fn only_one_complete_json_fence_can_be_removed_from_a_decision() {
    let context = DecisionContext {
        agent_id: "linus",
        question_from: None,
        requester: None,
        peers: vec![],
        ancestors: &[],
        recent_work: vec![],
    };
    let reply = r#"{"v":1,"action":"reply","text":"Done","fileIds":["sent"]}"#;
    let fenced = format!("```json\n{reply}\n```");
    for output in [
        fenced.clone(),
        format!("  ```\n{reply}\n```\n"),
        format!("```JSON\r\n{reply}\r\n```"),
    ] {
        let decision = context.decide(&output).unwrap();
        assert!(matches!(&decision, Decision::Reply { text, .. } if text == "Done"));
        assert!(decision.files_allowed(&["sent".into()]));
        assert!(!decision.files_allowed(&[]));
    }
    for invalid in [
        format!("Example:\n{fenced}"),
        format!("{fenced}\nDone"),
        format!("{fenced}\n{fenced}"),
        format!("```json\n{fenced}\n```"),
        format!("```json\n{reply}\n{reply}\n```"),
        format!("```json\n{reply}"),
        format!("```js\n{reply}\n```"),
        format!("```{reply}```"),
    ] {
        assert!(context.decide(&invalid).is_err(), "{invalid}");
    }
}
