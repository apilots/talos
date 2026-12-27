use std::collections::{HashMap, HashSet};

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::swarm::{MemberRole, PlanMember, SwarmPlan, MAX_BODY_BYTES, MAX_MEMBER_ID_BYTES};

// Input bounds only. Execution capacity is decided at admission.
const MAX_MEMBERS: usize = 256;
const MAX_CRITERIA: usize = 256;
const MAX_NAME_BYTES: usize = 256;

fn invalid(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, message)
}

fn valid_text(text: &str) -> bool {
    text.len() <= MAX_BODY_BYTES && !text.trim().is_empty() && !text.contains('\0')
}

fn valid_label(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value.trim() == value
        && !value.contains(char::is_control)
}

/// Each member has one role. Checking verifier identity against actual authors
/// also requires execution history and cannot be inferred from a proposed plan.
pub fn validate_plan(plan: &SwarmPlan) -> TalosResult<()> {
    if !(1..=MAX_MEMBERS).contains(&plan.members.len()) {
        return Err(invalid("Invalid Swarm member count."));
    }
    if !(1..=MAX_CRITERIA).contains(&plan.success_criteria.len())
        || !plan.success_criteria.iter().all(|text| valid_text(text))
        || !valid_text(&plan.cost_warning)
    {
        return Err(invalid("Invalid Swarm success criteria or cost warning."));
    }

    let mut ids = HashMap::new();
    let mut names = HashSet::new();
    let mut integrators = 0;
    let mut has_verifier = false;
    for (index, member) in plan.members.iter().enumerate() {
        if !valid_label(&member.member_id, MAX_MEMBER_ID_BYTES)
            || ids.insert(member.member_id.as_str(), index).is_some()
            || !valid_label(&member.name, MAX_NAME_BYTES)
            || !names.insert(member.name.to_lowercase())
        {
            return Err(invalid(
                "Swarm members require valid, unique IDs and names.",
            ));
        }
        if !valid_text(&member.responsibility) {
            return Err(invalid("Invalid Swarm member responsibility."));
        }
        match member.role {
            MemberRole::Worker => {}
            MemberRole::Integrator => integrators += 1,
            MemberRole::Verifier => has_verifier = true,
        }
    }
    if integrators != 1 || !has_verifier {
        return Err(invalid(
            "Swarm requires one integrator and at least one independent verifier.",
        ));
    }
    validate_dependencies(&plan.members, &ids)
}

fn validate_dependencies(members: &[PlanMember], ids: &HashMap<&str, usize>) -> TalosResult<()> {
    let mut dependents = vec![Vec::new(); members.len()];
    let mut pending = Vec::new();
    let mut ready = Vec::new();
    for (index, member) in members.iter().enumerate() {
        let mut seen = HashSet::new();
        for id in &member.depends_on {
            if id.len() > MAX_MEMBER_ID_BYTES || !seen.insert(id) {
                return Err(invalid("Invalid or duplicate Swarm dependency."));
            }
            let parent = ids
                .get(id.as_str())
                .ok_or_else(|| invalid("Unknown Swarm dependency."))?;
            dependents[*parent].push(index);
        }
        pending.push(member.depends_on.len());
        if member.depends_on.is_empty() {
            ready.push(index);
        }
    }
    while let Some(index) = ready.pop() {
        for &child in &dependents[index] {
            pending[child] -= 1;
            if pending[child] == 0 {
                ready.push(child);
            }
        }
    }
    if pending.iter().any(|&count| count > 0) {
        return Err(invalid("Swarm dependencies must be acyclic."));
    }
    Ok(())
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
