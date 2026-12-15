//! Bounded (`<= 10K` tokens) incremental Swarm board injection and stall target selection.

use talos_store::swarm::{SwarmMemberRecord, SwarmRecord};
use talos_types::{
    SwarmBoardPost, SwarmBoardPostKind, SwarmBoardPostOutcome, SwarmMemberActivityState,
};

use super::templates::SwarmRoleTemplate;

/// Hard byte ceiling (~8K–9.5K tokens) strictly below the 10K-token runtime injection limit.
pub(super) const MAX_BOARD_INJECTION_BYTES: usize = 28_000;

pub(super) fn post_mentions_member(post: &SwarmBoardPost, member: &SwarmMemberRecord) -> bool {
    let member_tag = format!("@{}", member.member_name);
    let role_tag = format!("@{}", SwarmRoleTemplate::for_role(member.role).role_tag);
    post.recipients
        .iter()
        .any(|r| r == "@all" || r == &member_tag || r == &role_tag)
}

pub(super) fn build_member_wakeup_prompt(
    swarm: &SwarmRecord,
    member: &SwarmMemberRecord,
    first_turn: bool,
    explicit_resume: bool,
    unread_posts: &[SwarmBoardPost],
) -> (String, u64) {
    let mut prompt = String::new();
    if first_turn {
        let template = SwarmRoleTemplate::for_role(member.role);
        prompt.push_str(template.role_prompt);
        prompt.push_str(&format!(
            "\nSwarm '{}' objective: {}\nYour identity: @{} (role: {})\n\n",
            swarm.title, swarm.objective, member.member_name, template.role_tag
        ));
    } else if explicit_resume {
        prompt.push_str(&format!(
            "Resuming Swarm member @{} after pause. Continue your assigned task.\n\n",
            member.member_name
        ));
    } else {
        prompt.push_str(&format!(
            "Swarm board updates for @{} (seqs after #{}):\n\n",
            member.member_name, member.last_read_seq
        ));
    }
    let consumed = append_bounded_posts(
        &mut prompt,
        unread_posts,
        member.last_read_seq,
        swarm.latest_seq,
    );
    (prompt, consumed)
}

pub(super) fn build_coordinator_wakeup_prompt(
    swarm: &SwarmRecord,
    members: &[SwarmMemberRecord],
    unread_posts: &[SwarmBoardPost],
) -> (String, u64) {
    let roster = members
        .iter()
        .filter(|m| m.activity_state != SwarmMemberActivityState::Removed)
        .map(|m| format!("@{}={:?}", m.member_name, m.activity_state))
        .collect::<Vec<_>>()
        .join(", ");
    let mut prompt = format!(
        "Swarm '{}' coordinator wakeup (roster: [{}]):\n\
         Progress narration: post a brief 1–2 line progress update in the main session at each milestone \
         (workers spawned, handoff/landing, verification, completion) so the user sees live progress.\n\
         Standing team: leave standing roles (`verifier`, `integrator`) in `waiting` (0 tokens) when \
         completing a turn rather than `kill`ing them.\n\n",
        swarm.title, roster
    );
    let consumed = append_bounded_posts(
        &mut prompt,
        unread_posts,
        swarm.coordinator_last_read_seq,
        swarm.latest_seq,
    );
    (prompt, consumed)
}

fn append_bounded_posts(
    buf: &mut String,
    posts: &[SwarmBoardPost],
    base_seq: u64,
    latest_seq: u64,
) -> u64 {
    let footer_reserve = 220;
    let max_body_budget = MAX_BOARD_INJECTION_BYTES.saturating_sub(footer_reserve);
    let mut consumed_seq = base_seq;
    for (idx, post) in posts.iter().enumerate() {
        let recips = if post.recipients.is_empty() {
            String::from("(board)")
        } else {
            post.recipients.join(", ")
        };
        let outcome = post
            .outcome
            .map(|o| format!(" [{o:?}]"))
            .unwrap_or_default();
        let entry = format!(
            "[#{} {} -> {} {:?}{}] {}\n",
            post.seq, post.sender, recips, post.kind, outcome, post.body
        );
        if buf.len() + entry.len() > max_body_budget {
            if idx == 0 {
                let remaining = max_body_budget.saturating_sub(buf.len() + 64);
                let mut cut = remaining.min(entry.len());
                while cut > 0 && !entry.is_char_boundary(cut) {
                    cut -= 1;
                }
                buf.push_str(&entry[..cut]);
                buf.push_str(" ...[post truncated]\n");
                consumed_seq = post.seq;
            }
            break;
        }
        buf.push_str(&entry);
        consumed_seq = post.seq;
    }
    if consumed_seq < latest_seq {
        buf.push_str(&format!(
            "\n[Board injection truncated at seq #{consumed_seq} of #{latest_seq} to stay <= 10K tokens. Call `board_read` with `afterSeq: {consumed_seq}` to continue reading.]"
        ));
    }
    consumed_seq
}

pub(super) fn select_stall_target(
    members: &[SwarmMemberRecord],
    recent_posts: &[SwarmBoardPost],
) -> (Vec<String>, String) {
    let paused: Vec<String> = members
        .iter()
        .filter(|m| {
            matches!(
                m.activity_state,
                SwarmMemberActivityState::PausedApproval
                    | SwarmMemberActivityState::PausedQuota
                    | SwarmMemberActivityState::PausedAuth
            )
        })
        .map(|m| format!("@{} ({:?})", m.member_name, m.activity_state))
        .collect();
    if !paused.is_empty() {
        return (
            vec!["@coordinator".into()],
            format!(
                "Swarm is quiescent with paused member(s): {}. Resolve approval/quota/auth or adjust the plan.",
                paused.join(", ")
            ),
        );
    }
    for post in recent_posts.iter().rev() {
        if post.kind == SwarmBoardPostKind::Question
            || post.outcome == Some(SwarmBoardPostOutcome::ChangesRequested)
        {
            for recip in &post.recipients {
                if recip == "@coordinator" {
                    return (
                        vec!["@coordinator".into()],
                        format!(
                            "Swarm stalled awaiting @coordinator response to #{}.",
                            post.seq
                        ),
                    );
                }
                let target_name = recip.trim_start_matches('@');
                if let Some(member) = members.iter().find(|m| {
                    m.member_name == target_name
                        && m.activity_state == SwarmMemberActivityState::Waiting
                        && m.last_post_seq < post.seq
                }) {
                    return (
                        vec![format!("@{}", member.member_name)],
                        format!(
                            "Swarm stalled awaiting @{} action on #{}.",
                            member.member_name, post.seq
                        ),
                    );
                }
            }
        }
    }
    (
        vec!["@coordinator".into()],
        "Swarm is quiescent with 0 active turns; review board state to dispatch follow-up work or complete the swarm.".into(),
    )
}

#[cfg(test)]
mod tests {
    use super::build_coordinator_wakeup_prompt;
    use talos_store::swarm::SwarmRecord;
    use talos_types::SwarmStatus;

    #[test]
    fn coordinator_wakeup_prompt_guides_progress_narration_and_standing_team_preservation() {
        let swarm = SwarmRecord {
            swarm_id: "sw-1".into(),
            user_id: "alice".into(),
            coordinator_session_id: "sess-1".into(),
            client_request_id: "req-1".into(),
            title: "Wave 6".into(),
            objective: "Polish UX".into(),
            status: SwarmStatus::Active,
            plan_confirmed: true,
            plan_preview: None,
            max_concurrency: 4,
            budget: None,
            latest_seq: 1,
            coordinator_last_read_seq: 0,
            coordinator_wakeup_pending: false,
            last_board_at: None,
            stall_notified_seq: None,
            created_at: 1,
            closed_at: None,
        };
        let (prompt, _) = build_coordinator_wakeup_prompt(&swarm, &[], &[]);
        assert!(prompt.contains("progress update in the main session"));
        assert!(prompt.contains("verifier"));
        assert!(prompt.contains("integrator"));
        assert!(prompt.contains("waiting` (0 tokens)"));
    }
}
