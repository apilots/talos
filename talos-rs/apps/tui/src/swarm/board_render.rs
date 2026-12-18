//! Formatting for `/swarm board` paginated post listings and evidence summaries.

use talos_sdk::{SwarmBoardListResponse, SwarmBoardPost};

use super::labels::{kind_label, outcome_label};
use super::parser::SwarmBoardFilter;

pub(crate) fn format_swarm_board(
    res: &SwarmBoardListResponse,
    filter: &SwarmBoardFilter,
) -> String {
    let filters: Vec<String> = [
        filter.after_seq.map(|n| format!("after=#{n}")),
        filter.before_seq.map(|n| format!("before=#{n}")),
        filter.sender.as_ref().map(|s| format!("sender={s}")),
        filter.recipient.as_ref().map(|r| format!("recipient={r}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let suffix = if filters.is_empty() {
        String::new()
    } else {
        format!(" · filters: {}", filters.join(", "))
    };
    let mut lines = vec![format!(
        "◈ Swarm Board ({}) · latest=#{} · showing {} post(s){suffix}",
        res.swarm_id,
        res.latest_seq,
        res.posts.len()
    )];
    if res.posts.is_empty() {
        lines.push("  (no board posts)".to_string());
    } else {
        for post in &res.posts {
            lines.extend(format_post_lines(post));
        }
        if res.has_more {
            let first = res.posts.first().map_or(0, |p| p.seq);
            let last = res.posts.last().map_or(0, |p| p.seq);
            lines.push(format!(
                "  … more posts available (try /swarm board {} --after {last} or --before {first})",
                res.swarm_id
            ));
        }
    }
    lines.join("\n")
}

fn format_post_lines(post: &SwarmBoardPost) -> Vec<String> {
    let recipients = if post.recipients.is_empty() {
        "broadcast".to_string()
    } else {
        post.recipients.join(", ")
    };
    let outcome = post
        .outcome
        .map(|o| format!("/{}", outcome_label(o)))
        .unwrap_or_default();
    let reply = post
        .reply_to_seq
        .map(|s| format!(" (reply #{s})"))
        .unwrap_or_default();
    let mut lines = vec![format!(
        "  #{} [{}{}] {} -> {}{}",
        post.seq,
        kind_label(post.kind),
        outcome,
        post.sender,
        recipients,
        reply
    )];
    lines.extend(post.body.trim().lines().map(|l| format!("    {l}")));
    if let Some(ev) = &post.evidence {
        if let Some(l) = &ev.landing {
            lines.push(format!(
                "    [landed {} {}->{} (+{}/-{}, {} files)]",
                l.author_member,
                l.source_rev,
                l.target_rev,
                l.insertions,
                l.deletions,
                l.files_changed
            ));
        }
        if !ev.checks.is_empty() {
            let passed = ev.checks.iter().filter(|c| c.passed).count();
            lines.push(format!("    [checks: {passed}/{} passed]", ev.checks.len()));
        }
    }
    lines
}
