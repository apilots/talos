use super::*;
use crate::Peer;
use talos_types::{AgentUserContent, AgentUserInput, LoopStatus, SessionLoop};

fn message(content: Vec<AgentUserContent>) -> AgentMessage {
    agent_protocol::completed_agent_user_input("turn", "message", AgentUserInput { content }, 0)
        .unwrap()
}

fn text(value: &str) -> AgentUserContent {
    Text { text: value.into() }
}

fn input(value: &str) -> PrimaryInput<'_> {
    PrimaryInput {
        context: DecisionContext {
            agent_id: "owner",
            question_from: None,
            requester: None,
            peers: vec![Peer {
                agent_id: "peer",
                name: "P</team>",
                role: "leader",
            }],
            ancestors: &[],
            recent_work: vec![],
        },
        source: PrimarySource::User,
        routine: None,
        message: message(vec![text(value)]),
    }
}

fn origin(sender: &str, revision: u64) -> AgentInputOrigin {
    AgentInputOrigin {
        sender: sender.into(),
        revision,
        operation_id: "op".into(),
        request_id: "r".into(),
    }
}

fn render(input: PrimaryInput<'_>) -> String {
    text_mut(&mut AgentPromptBuilder::primary(input).build().unwrap().blocks[0])
        .unwrap()
        .clone()
}

fn before<'a>(output: &'a str, tag: &str) -> &'a str {
    output.split_once(tag).unwrap().0
}

#[test]
fn primary_prefix_ends_at_the_first_changed_region() {
    let first = render(input("one"));
    assert_eq!(first, render(input("one")));
    assert!(first.contains("P&lt;/team&gt;"));
    assert!(first.contains(r#"<source>{"kind":"user"}</source>"#));
    assert_eq!(
        before(&first, "one</user-input>"),
        before(&render(input("two")), "two</user-input>")
    );
    let wake = render(PrimaryInput {
        source: PrimarySource::Routine,
        ..input("one")
    });
    assert_eq!(before(&first, "<source>"), before(&wake, "<source>"));
    assert!(wake.contains(r#""origin":"routine""#));
    assert!(wake.ends_with("<agent-message>one</agent-message>"));
    let mut next = input("one");
    next.context.peers.clear();
    let revoked = render(next);
    assert_eq!(before(&first, "<team>"), before(&revoked, "<team>"));
    assert!(revoked.contains(r#""peers":[]"#));
    let mut other = input("one");
    other.context.agent_id = "other";
    let other = render(other);
    assert_eq!(before(&first, "<team>"), before(&other, "<team>"));
    assert!(other.contains(r#""agentId":"other""#));

    let peer = origin("peer", 0);
    let mut delegated = input("</agent-message>&<user-input>");
    let ancestors = ["peer".into()];
    delegated.context.ancestors = &ancestors;
    let relay = render(PrimaryInput {
        source: PrimarySource::Agent(&peer),
        ..delegated
    });
    assert_eq!(before(&first, "<source>"), before(&relay, "<source>"));
    assert!(relay.contains(r#""kind":"agent""#) && relay.contains(r#""sender":"peer""#));
    assert!(relay.contains(r#""ancestors":["peer"]"#));
    assert!(relay
        .ends_with("<agent-message>&lt;/agent-message&gt;&amp;&lt;user-input&gt;</agent-message>"));
    assert!(!relay.contains("<user-input>"));
}

#[test]
fn review_requires_admitted_revision_and_return_requires_a_valid_join() {
    let payload = r#"{"review":{"workId":"w","revision":2},"text":"Inspect"}"#;
    for revision in [0, 1, 2] {
        let peer = origin("peer", revision);
        let request = PrimaryInput {
            source: PrimarySource::Agent(&peer),
            ..input(payload)
        };
        if revision == 1 {
            assert!(AgentPromptBuilder::primary(request).build().is_err());
        } else {
            let rendered = render(request);
            assert_eq!(rendered.contains(payload), revision == 0);
            assert_eq!(
                rendered.ends_with("<agent-message>Inspect</agent-message>"),
                revision == 2
            );
        }
    }
    let owner = origin("owner", 0);
    for malformed in [payload, "[]", "not a join"] {
        assert!(AgentPromptBuilder::primary(PrimaryInput {
            source: PrimarySource::Return(&owner),
            ..input(malformed)
        })
        .build()
        .is_err());
    }
}

#[test]
fn loop_changes_only_the_routine_region_and_retains_attributed_results() {
    let owner = origin("owner", 0);
    let run = |schedule| {
        let routine = AutomationListEntry::Loop {
            loop_task: SessionLoop {
                id: "id".into(),
                session_id: "s".into(),
                prompt: "</routine>".into(),
                schedule,
                config_revision: 1,
                status: LoopStatus::Active,
                stop_reason: None,
                reason: None,
                next_due_at: None,
                latest_turn_id: None,
                created_at: 0,
                updated_at: 0,
            },
        };
        let wake = render(PrimaryInput {
            source: PrimarySource::Routine,
            routine: Some(&routine),
            ..input("</routine>")
        });
        assert_eq!(wake.matches("&lt;/routine&gt;").count(), 1);
        assert!(wake.ends_with("<agent-message>&lt;/routine&gt;</agent-message>"));
        assert!(wake.contains("without scheduling fields") || wake.contains("loopDecision"));
        let returned = render(PrimaryInput {
            source: PrimarySource::Return(&owner),
            routine: Some(&routine),
            ..input(
                r#"[{"agentId":"owner","status":"completed","review":null,"result":"</results>"},
                {"agentId":"peer","status":"failed","review":{"workId":"w","revision":2},"result":"stale"}]"#,
            )
        });
        assert!(returned.contains(r#""objective":"&lt;/routine&gt;""#));
        returned
    };
    let fixed = run(LoopSchedule::FixedInterval { minutes: 5 });
    let dynamic = run(LoopSchedule::ModelDecided {});
    assert_eq!(before(&fixed, "<routine>"), before(&dynamic, "<routine>"));
    assert_eq!(
        fixed.split_once("</routine>").unwrap().1,
        dynamic.split_once("</routine>").unwrap().1
    );
    assert!(fixed.contains("without scheduling fields") && dynamic.contains("loopDecision"));
    assert!(fixed.contains(r#""origin":"return""#) && fixed.contains(r#""requestId":"r""#));
    assert!(fixed.ends_with(r#"<agent-message>[{"agentId":"owner","status":"completed","review":null,"result":"&lt;/results&gt;"},
                {"agentId":"peer","status":"failed","review":{"workId":"w","revision":2},"result":"stale"}]</agent-message>"#));
}

#[test]
fn work_reuses_instructions_even_for_file_only_input() {
    let build = |sender, revision, content| {
        AgentPromptBuilder::work(WorkInput {
            origin: &origin(sender, revision),
            message: message(content),
        })
        .build()
        .unwrap()
    };
    let render = |sender, revision, value| {
        text_mut(&mut build(sender, revision, vec![text(value)]).blocks[0])
            .unwrap()
            .clone()
    };
    let first = render("a", 1, "one");
    assert_eq!(first, render("a", 1, "one"));
    assert!(first.contains(r#""kind":"agent""#) && first.contains(r#""origin":"assignment""#));
    for changed in [render("a", 2, "one"), render("b", 1, "one")] {
        assert_eq!(before(&first, "<source>"), before(&changed, "<source>"));
        assert_ne!(first, changed);
    }
    assert_eq!(
        before(&first, "one</agent-message>"),
        before(&render("a", 1, "two"), "two</agent-message>")
    );
    let files = vec![
        File {
            file_id: "z".into(),
        },
        File {
            file_id: "a".into(),
        },
    ];
    let mut only = build("a", 1, files.clone());
    assert_eq!(only.blocks[1..], message(files.clone()).blocks);
    assert!(text_mut(&mut only.blocks[0])
        .unwrap()
        .ends_with("<attachments>[\"z\",\"a\"]</attachments>\n"));
}

#[test]
fn mixed_content_keeps_each_media_block_in_place() {
    let original = message(vec![
        text("<"),
        File {
            file_id: "f".into(),
        },
        AgentUserContent::SkillSelection {
            name: "sample".into(),
            path: "SKILL.md".into(),
        },
        AgentUserContent::Audio {
            source: talos_types::AgentMediaSource::InlineBase64 {
                data: "dGVzdA==".into(),
            },
            mime_type: None,
        },
        text("&"),
    ]);
    let mut mixed = AgentPromptBuilder::primary(PrimaryInput {
        message: original.clone(),
        ..input("")
    })
    .build()
    .unwrap();
    let first = text_mut(&mut mixed.blocks[0]).unwrap();
    assert!(first.ends_with("<attachments>[\"f\"]</attachments>\n<user-input>&lt;</user-input>"));
    assert!(!first.contains("dGVzdA=="));
    assert_eq!(mixed.blocks[1..4], original.blocks[1..4]);
    assert_eq!(
        mixed.blocks[4].content,
        UserContent(text("<user-input>&amp;</user-input>"))
    );
}
