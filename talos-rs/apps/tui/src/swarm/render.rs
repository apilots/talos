//! Compact rendering helpers for `SwarmCardNotice` and `/swarm` command outputs.

use talos_sdk::{
    AgentSystemNotice, SwarmCardNotice, SwarmGetResponse, SwarmMemberInfo,
    SwarmMemberModelResponse, SwarmMessageMemberResponse, SwarmResumeResponse, SwarmStatus,
    SwarmSummary, SystemNoticeContent,
};

use crate::render_runtime::common::style::{StyledLine, StyledSegment, TextColor, TextStyle};
use crate::render_runtime::transcript::block::{FinalizedTranscriptBlock, TranscriptBlockKind};

pub(crate) use super::board_render::format_swarm_board;
use super::labels::{model_label, role_label, state_label, status_label, workspace_label};

pub(crate) fn render_swarm_card_lines(card: &SwarmCardNotice) -> Vec<StyledLine> {
    let heading = if card.title.trim().is_empty() {
        card.objective.trim()
    } else {
        card.title.trim()
    };
    let badge_style = match card.status {
        SwarmStatus::Active | SwarmStatus::Completed => {
            TextStyle::foreground(TextColor::Green).bold()
        }
        SwarmStatus::PendingConfirmation | SwarmStatus::Cancelled | SwarmStatus::Failed => {
            TextStyle::default().bold()
        }
    };
    let mut lines = vec![StyledLine::from_segments(vec![
        StyledSegment::new("◈ Swarm · ", badge_style),
        StyledSegment::new(heading, TextStyle::default().bold()),
        StyledSegment::plain(format!(" [{}]", status_label(card.status))),
    ])];

    let pending = card.status == SwarmStatus::PendingConfirmation || !card.plan_confirmed;
    let mut detail = if pending {
        format!(
            "  id={} · awaiting confirmation · run /swarm confirm {}",
            card.swarm_id, card.swarm_id
        )
    } else {
        format!(
            "  id={} · {} members ({} working, {} waiting) · #{}",
            card.swarm_id,
            card.member_count,
            card.working_count,
            card.waiting_count,
            card.latest_seq
        )
    };
    if pending && card.latest_seq > 0 {
        detail.push_str(&format!(" · #{}", card.latest_seq));
    } else if !pending && card.paused_approval_count > 0 {
        detail.push_str(&format!(
            " · {} pending approval(s)",
            card.paused_approval_count
        ));
    }
    lines.push(StyledLine::plain(detail));

    if let Some(summary) = card
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(StyledLine::plain(format!("  {summary}")));
    } else if card.status == SwarmStatus::PendingConfirmation
        && !card.objective.trim().is_empty()
        && card.objective.trim() != heading
    {
        lines.push(StyledLine::plain(format!(
            "  Objective: {}",
            card.objective.trim()
        )));
    }
    lines
}

fn render_agent_system_notice_lines(notice: &AgentSystemNotice) -> Vec<StyledLine> {
    match &notice.content {
        SystemNoticeContent::SwarmCard(card) => render_swarm_card_lines(card),
        _ => StyledLine::plain_lines(notice.message()),
    }
}

pub(crate) fn render_agent_system_notice_blocks(
    notice: &AgentSystemNotice,
) -> Vec<FinalizedTranscriptBlock> {
    let lines = render_agent_system_notice_lines(notice);
    if lines.is_empty() {
        Vec::new()
    } else {
        vec![FinalizedTranscriptBlock::new(
            TranscriptBlockKind::SystemNotice,
            lines,
        )]
    }
}

pub(crate) fn format_swarm_help() -> String {
    [
        "Swarm commands:",
        "  /swarm <objective>                    Start or reuse session swarm with new objective",
        "  /swarm start <objective>              Start or reuse session swarm with new objective",
        "  /swarm new <objective>                Force-create a new swarm (PendingConfirmation)",
        "  /swarm resume [swarm_id] <objective>  Resume a swarm on its existing board and team",
        "  /swarm confirm [swarm_id]             Confirm plan and start fan-out",
        "  /swarm status [swarm_id]              Show swarm objective, roster, and approvals",
        "  /swarm board [swarm_id] [--after N | --before N] [--limit N] [--sender X] [--recipient Y]",
        "  /swarm msg <member> <text>            Send direct message to member (not on board)",
        "  /swarm model <member> <provider/model> Switch a waiting/paused member's model",
        "  /swarm cancel [swarm_id] [reason]     Cancel swarm while preserving state",
    ]
    .join("\n")
}

pub(crate) fn format_start_guidance(swarm: &SwarmSummary) -> String {
    let mut lines = vec![
        format!(
            "◈ Swarm created: {} ({}) [{}]",
            swarm.title,
            swarm.swarm_id,
            status_label(swarm.status)
        ),
        format!("  Objective: {}", swarm.objective),
        format!(
            "  Max concurrency: {} · Confirmation gate active (plan_confirmed={})",
            swarm.max_concurrency, swarm.plan_confirmed
        ),
        format!(
            "  Next: review coordinator plan preview, then run /swarm confirm {} (or /swarm status, /swarm cancel).",
            swarm.swarm_id
        ),
    ];
    if let Some(plan) = &swarm.plan_preview {
        lines.push(format!(
            "  Plan preview: {} planned member(s), max_concurrency={}",
            plan.members.len(),
            plan.max_concurrency
        ));
    }
    lines.join("\n")
}

pub(crate) fn format_confirm_result(swarm: &SwarmSummary) -> String {
    format!(
        "◈ Swarm confirmed: {} ({}) [{}] · max_concurrency={} · #{}",
        swarm.title,
        swarm.swarm_id,
        status_label(swarm.status),
        swarm.max_concurrency,
        swarm.latest_seq
    )
}

pub(crate) fn format_swarm_status(snapshot: &SwarmGetResponse) -> String {
    let swarm = &snapshot.swarm;
    let mut lines = vec![
        format!(
            "◈ Swarm Status: {} ({}) [{}]",
            swarm.title,
            swarm.swarm_id,
            status_label(swarm.status)
        ),
        format!("  Objective: {}", swarm.objective),
        format!(
            "  Plan confirmed: {} · Max concurrency: {} · Latest board: #{} · Pending approvals: {}",
            if swarm.plan_confirmed { "yes" } else { "no" },
            swarm.max_concurrency,
            swarm.latest_seq,
            snapshot.pending_approval_count
        ),
    ];
    if let Some(plan) = &swarm.plan_preview {
        lines.push(format!(
            "  Plan preview: {} member(s) · {} criterion/criteria",
            plan.members.len(),
            plan.success_criteria.len()
        ));
        if let Some(w) = plan
            .cost_warning
            .as_deref()
            .map(str::trim)
            .filter(|w| !w.is_empty())
        {
            lines.push(format!("  Cost warning: {w}"));
        }
    }
    if snapshot.members.is_empty() {
        lines.push("  Members: (none)".to_string());
    } else {
        lines.push(format!("  Members ({}):", snapshot.members.len()));
        lines.extend(snapshot.members.iter().map(format_member_line));
    }
    lines.join("\n")
}

fn format_member_line(m: &SwarmMemberInfo) -> String {
    let mut line = format!(
        "    @{} · {} · {} · {} · last=#{} · model={}",
        m.member_name,
        role_label(m.role),
        state_label(m.activity_state),
        workspace_label(m.workspace_mode),
        m.last_post_seq,
        model_label(m.model_selection.as_ref()),
    );
    if let Some(action_id) = m.pending_action_id.as_deref() {
        line.push_str(&format!(" · pending_action={action_id}"));
    }
    if let Some(reason) = m
        .pause_reason
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        line.push_str(&format!(" · reason={reason}"));
    }
    line
}

pub(crate) fn format_member_message_result(res: &SwarmMessageMemberResponse) -> String {
    let turn = res
        .turn_id
        .as_deref()
        .map(|t| format!(", turn={t}"))
        .unwrap_or_default();
    format!(
        "◈ Direct message delivered to @{} (session={}{turn}; not posted to board)",
        res.member_name, res.session_id
    )
}

pub(crate) fn format_member_model_result(res: &SwarmMemberModelResponse) -> String {
    format!(
        "◈ Updated @{} model -> {}",
        res.member.member_name,
        model_label(res.member.model_selection.as_ref())
    )
}

pub(crate) fn format_resume_result(res: &SwarmResumeResponse) -> String {
    let team = if res.standing_members.is_empty() {
        "none".to_string()
    } else {
        res.standing_members
            .iter()
            .map(|m| format!("@{m}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "◈ Swarm resumed: {} ({}) [{}] · #{} · standing team: {team}\n  Objective: {}",
        res.swarm.title,
        res.swarm.swarm_id,
        status_label(res.swarm.status),
        res.resumed_seq,
        res.swarm.objective,
    )
}

pub(crate) fn format_cancel_result(swarm: &SwarmSummary, reason: Option<&str>) -> String {
    let why = reason
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| format!(" · reason: {r}"))
        .unwrap_or_default();
    format!(
        "◈ Swarm cancelled: {} ({}) [{}]{why} · history, board, and worktrees preserved",
        swarm.title,
        swarm.swarm_id,
        status_label(swarm.status)
    )
}
