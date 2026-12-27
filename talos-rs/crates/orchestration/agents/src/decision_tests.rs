use super::*;

#[test]
fn a_peer_can_ask_its_requester_but_cannot_delegate_back_or_invent_authority() {
    let peers = ["g1".to_owned(), "turing".to_owned()];
    let context = DecisionContext {
        agent_id: "linus",
        question_from: None,
        requester: Some("g1"),
        peers: &peers,
        ancestors: &peers[..1],
        recent_work: vec![],
        confirmed_stop: None,
    };
    let delegate = r#"{"v":1,"action":"message","requests":[{"agentId":"g1","text":"Check"}]}"#;
    assert!(context.decide(delegate).is_err());
    assert!(context.decide(&delegate.replace("g1", "turing")).is_ok());
    let question = r#"{"v":1,"action":"message","requests":[{"agentId":"g1","text":"Which project?","purpose":"clarification"}]}"#;
    assert!(context.decide(question).is_ok());
    for invalid in [
        r#"{"v":1,"action":"cancel","requestId":"unverified"}"#,
        r#"{"v":1,"action":"reply","text":"yes","approved":true}"#,
        r#"{"v":1,"action":"assign","tasks":[{"objective":"ok"},{"objective":" "}]}"#,
        r#"{"v":1,"action":"continue","tasks":[{"workId":"foreign","revision":1,"objective":"run"}]}"#,
    ] {
        assert!(context.decide(invalid).is_err());
    }
}
