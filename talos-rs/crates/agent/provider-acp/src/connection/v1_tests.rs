use super::*;
use crate::interaction::form::{self, FormInteraction};
use talos_types::{
    QuestionAnswer, UserActionResponse, UserFormNumber, UserFormResponse, UserFormValue,
};

#[test]
fn v1_update_bridges_usage_compaction_and_available_commands() {
    let usage = update(api::SessionUpdate::UsageUpdate(api::UsageUpdate::new(
        1200, 10_000,
    )))
    .unwrap()
    .unwrap();
    assert!(matches!(
        usage,
        schema::SessionUpdate::UsageUpdate(u)
            if u.used == agent_client_protocol::schema::MaybeUndefined::Value(1200)
                && u.size == agent_client_protocol::schema::MaybeUndefined::Value(10_000)
    ));

    let compaction = update(api::SessionUpdate::CompactionUpdate(
        api::CompactionUpdate::new("cmp-1", api::CompactionStatus::Completed)
            .summary(vec![api::ContentBlock::from("Kept state")]),
    ))
    .unwrap()
    .unwrap();
    assert!(matches!(
        compaction,
        schema::SessionUpdate::CompactionUpdate(c)
            if c.compaction_id.0.as_ref() == "cmp-1"
                && matches!(
                    c.status,
                    agent_client_protocol::schema::MaybeUndefined::Value(
                        schema::CompactionStatus::Completed
                    )
                )
    ));

    let chunk = update(api::SessionUpdate::CompactionSummaryChunk(
        api::CompactionSummaryChunk::new("cmp-1", api::ContentBlock::from("chunk")),
    ))
    .unwrap()
    .unwrap();
    assert!(matches!(
        chunk,
        schema::SessionUpdate::CompactionSummaryChunk(c) if c.compaction_id.0.as_ref() == "cmp-1"
    ));

    let cmds = update(api::SessionUpdate::AvailableCommandsUpdate(
        api::AvailableCommandsUpdate::new(vec![api::AvailableCommand::new(
            "compact",
            "Compact context",
        )
        .input(api::AvailableCommandInput::Unstructured(
            api::UnstructuredCommandInput::new("optional focus"),
        ))]),
    ))
    .unwrap()
    .unwrap();
    let schema::SessionUpdate::AvailableCommandsUpdate(list) = cmds else {
        panic!("expected AvailableCommandsUpdate");
    };
    assert_eq!(list.available_commands.len(), 1);
    assert_eq!(list.available_commands[0].name(), "compact");
}

#[test]
fn v1_form_and_custom_question_map_and_reject_unsupported_modes() {
    let mut schema = api::ElicitationSchema::new();
    schema = schema
        .title("V1 Form")
        .string("email", true)
        .integer("count", 1, 10, true);
    let request = api::CreateElicitationRequest::new(
        api::ElicitationFormMode::new(api::ElicitationSessionScope::new("s1"), schema),
        "Fill form",
    );
    let parsed = form::from_v1(&request).unwrap();
    assert!(matches!(parsed, FormInteraction::Form { .. }));
    let mut values = std::collections::BTreeMap::new();
    values.insert("email".into(), UserFormValue::Text("a@b.c".into()));
    values.insert(
        "count".into(),
        UserFormValue::Number(UserFormNumber::new(3.0).unwrap()),
    );
    let reply = parsed
        .build_response(&UserActionResponse::Form(UserFormResponse::Submitted {
            values,
        }))
        .unwrap();
    assert!(matches!(reply.action, schema::ElicitationAction::Accept(_)));

    let closed_v1 = api::ElicitationSchema::new().property(
        "region",
        api::StringPropertySchema::new()
            .title("Region")
            .enum_values(vec!["us".into(), "eu".into()]),
        false,
    );
    let closed_req = api::CreateElicitationRequest::new(
        api::ElicitationFormMode::new(api::ElicitationSessionScope::new("s1"), closed_v1),
        "Pick region",
    );
    assert!(matches!(
        form::from_v1(&closed_req).unwrap(),
        FormInteraction::Form { .. }
    ));

    let custom_schema = api::ElicitationSchema::new()
        .property(
            "choice",
            api::StringPropertySchema::new()
                .title("Pick")
                .enum_values(vec!["a".into(), "b".into()]),
            false,
        )
        .property(
            "choice_other",
            api::StringPropertySchema::new().title("Other"),
            false,
        );
    let custom_req = api::CreateElicitationRequest::new(
        api::ElicitationFormMode::new(api::ElicitationSessionScope::new("s1"), custom_schema),
        "Pick one",
    );
    let custom_parsed = form::from_v1(&custom_req).unwrap();
    assert!(matches!(custom_parsed, FormInteraction::Question { .. }));
    let free = custom_parsed
        .build_response(&UserActionResponse::Question(QuestionAnswer::FreeForm {
            text: "custom-val".into(),
        }))
        .unwrap();
    let schema::ElicitationAction::Accept(accept) = free.action else {
        panic!("expected Accept");
    };
    assert_eq!(
        accept.content.unwrap().get("choice_other"),
        Some(&schema::ElicitationContentValue::String(
            "custom-val".into()
        ))
    );

    let url_req = api::CreateElicitationRequest::new(
        api::ElicitationUrlMode::new(
            api::ElicitationSessionScope::new("s1"),
            "el-1",
            "https://example.com",
        ),
        "Open URL",
    );
    assert_eq!(
        form::from_v1(&url_req).unwrap_err().code,
        Error::invalid_params().code
    );

    let pattern_schema = api::ElicitationSchema::new().property(
        "code",
        api::StringPropertySchema::new()
            .title("Code")
            .pattern("^[0-9]{6}$"),
        true,
    );
    let pattern_req = api::CreateElicitationRequest::new(
        api::ElicitationFormMode::new(api::ElicitationSessionScope::new("s1"), pattern_schema),
        "Enter verification code",
    );
    assert_eq!(
        form::from_v1(&pattern_req).unwrap_err().code,
        Error::invalid_params().code
    );
}

#[test]
fn v1_end_maps_only_structured_stop_reasons_not_prose() {
    let ok = end(api::PromptResponse::new(api::StopReason::EndTurn)).unwrap();
    assert_eq!(ok.stop_reason, Some(schema::StopReason::EndTurn));
    let cancelled = end(api::PromptResponse::new(api::StopReason::Cancelled)).unwrap();
    assert_eq!(cancelled.stop_reason, Some(schema::StopReason::Cancelled));
}
