use super::*;

fn build_continuity_last_failure(executed: &ExecutedTurnArtifacts) -> Option<String> {
    executed
        .context
        .tool_result_log
        .iter()
        .rev()
        .find(|log| log.is_error)
        .map(|log| format!("{} returned an error", log.tool))
}

fn build_continuity_suggested_next_step(
    last_failure: Option<&str>,
    verified_paths: &[talos_prompt::VerifiedPathEvidence],
    tool_summaries: &[talos_prompt::ContinuityToolSummary],
) -> String {
    if last_failure.is_some() {
        "adjust the failing path, command, or tool arguments before retrying".to_string()
    } else if !verified_paths.is_empty() {
        "answer from the verified evidence without re-reading the same paths".to_string()
    } else if tool_summaries.is_empty() {
        "answer directly unless new evidence is required".to_string()
    } else {
        "continue with a narrower follow-up tool step".to_string()
    }
}

fn build_continuity_pending_tasks(
    last_failure: Option<&str>,
    verified_paths: &[talos_prompt::VerifiedPathEvidence],
    tool_summaries: &[talos_prompt::ContinuityToolSummary],
) -> Vec<String> {
    if last_failure.is_some() {
        vec!["fix the failing tool step and retry".to_string()]
    } else if !verified_paths.is_empty() {
        vec!["complete the answer from the verified evidence".to_string()]
    } else if tool_summaries.is_empty() {
        Vec::new()
    } else {
        vec!["continue with a narrower follow-up tool step".to_string()]
    }
}

pub(crate) fn build_session_continuity(
    input: &str,
    executed: &ExecutedTurnArtifacts,
) -> Option<SessionContinuity> {
    let recent_goal = input.trim().to_string();
    let mut verified_paths: Vec<talos_prompt::VerifiedPathEvidence> = Vec::new();
    let mut tool_summaries: Vec<talos_prompt::ContinuityToolSummary> = Vec::new();
    let mut grep_patterns = Vec::new();

    for result in &executed.context.tool_result_log {
        let outcome = if result.is_error {
            talos_prompt::ContinuityToolOutcome::Failure
        } else {
            talos_prompt::ContinuityToolOutcome::Success
        };
        if !tool_summaries
            .iter()
            .any(|summary| summary.tool_name == result.tool && summary.outcome == outcome)
        {
            tool_summaries.push(talos_prompt::ContinuityToolSummary {
                tool_name: result.tool.clone(),
                outcome,
            });
        }
        if result.is_error {
            continue;
        }
        if let Some(path) = &result.path {
            if !verified_paths.iter().any(|item| &item.path == path) {
                verified_paths.push(talos_prompt::VerifiedPathEvidence {
                    path: path.clone(),
                    source_tool: result.tool.clone(),
                });
            }
        }
        grep_patterns.extend(result.grep_pattern.as_ref());
    }

    let mut recent_unhelpful_patterns = Vec::new();
    if tool_summaries
        .iter()
        .any(|summary| summary.outcome == talos_prompt::ContinuityToolOutcome::Failure)
    {
        recent_unhelpful_patterns
            .push("avoid retrying the same failing path or command".to_string());
    }
    if grep_patterns.len() > 1 {
        let unique_patterns = grep_patterns
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        if unique_patterns < grep_patterns.len() {
            recent_unhelpful_patterns.push(
                "avoid repeating grep on the same pattern without narrowing scope".to_string(),
            );
        }
    }
    if executed.context.tool_result_log.len() > 1
        && verified_paths.len() < executed.context.tool_result_log.len().min(3)
    {
        recent_unhelpful_patterns
            .push("avoid re-reading the same path when no new evidence is needed".to_string());
    }

    let recent_answer_mode = if tool_summaries.iter().any(|summary| {
        summary.outcome == talos_prompt::ContinuityToolOutcome::Success
            && matches!(summary.tool_name.as_str(), "Grep" | "Read" | "Glob")
    }) {
        Some(ContinuityAnswerMode::CodeFirst)
    } else if executed.context.tool_result_log.is_empty() {
        Some(ContinuityAnswerMode::DirectAnswer)
    } else {
        Some(ContinuityAnswerMode::Mixed)
    };

    let last_failure = build_continuity_last_failure(executed);
    let suggested_next_step = Some(build_continuity_suggested_next_step(
        last_failure.as_deref(),
        &verified_paths,
        &tool_summaries,
    ));
    let pending_tasks =
        build_continuity_pending_tasks(last_failure.as_deref(), &verified_paths, &tool_summaries);

    if recent_goal.is_empty()
        && verified_paths.is_empty()
        && tool_summaries.is_empty()
        && pending_tasks.is_empty()
        && recent_unhelpful_patterns.is_empty()
        && recent_answer_mode.is_none()
        && last_failure.is_none()
    {
        None
    } else {
        Some(SessionContinuity {
            recent_goal,
            verified_paths: verified_paths.into_iter().take(4).collect(),
            tool_summaries: tool_summaries.into_iter().take(4).collect(),
            pending_tasks: pending_tasks.into_iter().take(2).collect(),
            recent_unhelpful_patterns: recent_unhelpful_patterns.into_iter().take(3).collect(),
            recent_answer_mode,
            last_failure,
            suggested_next_step,
        })
    }
}
