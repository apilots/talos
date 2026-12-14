use ts_rs::TS;

use super::*;

#[test]
fn swarm_action_and_control_result_use_camel_case_wire_and_ts_fields() {
    let action_decl = SwarmAction::decl();
    for expected in [
        "successCriteria",
        "maxConcurrency",
        "costWarning",
        "modelSelection",
        "workspaceMode",
        "ownedPaths",
        "memberName",
        "commitMessage",
        "forceDiscard",
        "failedChecks",
        "skippedChecks",
        "openBlockers",
        "replyToSeq",
        "afterSeq",
        "beforeSeq",
    ] {
        assert!(
            action_decl.contains(expected),
            "SwarmAction TS decl missing {expected}: {action_decl}"
        );
    }

    let result_decl = SwarmControlResult::decl();
    for expected in [
        "swarmId",
        "addedMembers",
        "briefSeq",
        "pendingApprovalCount",
        "memberName",
        "postSeq",
        "summarySeq",
    ] {
        assert!(
            result_decl.contains(expected),
            "SwarmControlResult TS decl missing {expected}: {result_decl}"
        );
    }

    let action = SwarmAction::BoardRead {
        after_seq: Some(2),
        before_seq: Some(10),
        limit: Some(20),
        sender: Some("parser".into()),
        recipient: None,
    };
    let json = serde_json::to_value(&action).unwrap();
    assert_eq!(json["type"], "boardRead");
    assert_eq!(json["afterSeq"], 2);
    assert_eq!(json["beforeSeq"], 10);
    assert_eq!(serde_json::from_value::<SwarmAction>(json).unwrap(), action);
}
