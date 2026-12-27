use super::*;

fn member(id: &str, role: MemberRole, dependencies: &[&str]) -> PlanMember {
    PlanMember {
        member_id: id.into(),
        name: format!("Member {id}"),
        responsibility: "Produce evidence.".into(),
        role,
        depends_on: dependencies.iter().map(|id| (*id).to_owned()).collect(),
    }
}

fn plan() -> SwarmPlan {
    SwarmPlan {
        members: vec![
            member("review", MemberRole::Verifier, &["merge"]),
            member("merge", MemberRole::Integrator, &[]),
        ],
        success_criteria: vec!["All checks pass.".into()],
        cost_warning: "Each member consumes tokens.".into(),
    }
}

fn rejects(change: impl FnOnce(&mut SwarmPlan)) {
    let mut proposal = plan();
    change(&mut proposal);
    assert!(validate_plan(&proposal)
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
}

#[test]
fn accepts_variable_rosters_and_out_of_order_dags() {
    let mut proposal = plan();
    validate_plan(&proposal).unwrap();
    proposal.members[1].depends_on = vec!["api".into(), "ui".into()];
    proposal.members.extend([
        member("api", MemberRole::Worker, &["design"]),
        member("ui", MemberRole::Worker, &["design"]),
        member("design", MemberRole::Worker, &[]),
        member("audit", MemberRole::Verifier, &["merge"]),
    ]);
    validate_plan(&proposal).unwrap();
}

#[test]
fn requires_one_integrator_and_a_distinct_verifier() {
    rejects(|p| p.members[0].role = MemberRole::Worker);
    rejects(|p| p.members[1].role = MemberRole::Worker);
    rejects(|p| p.members.push(member("extra", MemberRole::Integrator, &[])));
    rejects(|p| p.members.push(member("review", MemberRole::Worker, &[])));
    rejects(|p| p.members[0].name = "MEMBER MERGE".into());
}

#[test]
fn rejects_unknown_duplicate_and_cyclic_dependencies() {
    rejects(|p| p.members[0].depends_on.push("absent".into()));
    rejects(|p| p.members[0].depends_on.push("merge".into()));
    rejects(|p| p.members[0].depends_on.push("review".into()));
    rejects(|p| {
        p.members.push(member("ready", MemberRole::Worker, &[]));
        p.members[1].depends_on.push("review".into());
    });
}

#[test]
fn bounds_plan_fields_in_bytes_and_rejects_empty_content() {
    rejects(|p| p.members.clear());
    rejects(|p| p.success_criteria.clear());
    for value in ["", " x", "x ", "a\nb", &"x".repeat(MAX_MEMBER_ID_BYTES + 1)] {
        rejects(|p| p.members[0].member_id = value.into());
        rejects(|p| p.members[0].name = value.into());
    }
    for value in [" ", "a\0b", &"界".repeat(MAX_BODY_BYTES / 3 + 1)] {
        rejects(|p| p.members[0].responsibility = value.into());
        rejects(|p| p.success_criteria.push(value.into()));
        rejects(|p| p.cost_warning = value.into());
    }
}

#[test]
fn accepts_limits_and_rejects_larger_collections() {
    let mut proposal = plan();
    proposal.members[0].member_id = "x".repeat(MAX_MEMBER_ID_BYTES);
    proposal.members[0].name = "n".repeat(MAX_NAME_BYTES);
    proposal.cost_warning = "w".repeat(MAX_BODY_BYTES);
    proposal
        .members
        .extend((2..MAX_MEMBERS).map(|index| member(&index.to_string(), MemberRole::Worker, &[])));
    proposal.success_criteria = (0..MAX_CRITERIA)
        .map(|index| format!("Criterion {index}"))
        .collect();
    validate_plan(&proposal).unwrap();
    proposal.success_criteria.push("extra".into());
    assert!(validate_plan(&proposal).is_err());
    proposal.success_criteria.pop();
    proposal
        .members
        .push(member("extra", MemberRole::Worker, &[]));
    assert!(validate_plan(&proposal).is_err());
}
