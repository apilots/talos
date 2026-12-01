//! Recognize explicit worktree clauses in the current human message.
use std::path::PathBuf;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::{SessionRecord, SessionTreeIdentity};
use talos_types::{AgentUserContent, AgentUserInput, GitPlacement, SessionKind};

pub(crate) fn resolve_git_placement(
    session: &SessionRecord,
    input: &AgentUserInput,
    placement: Option<GitPlacement>,
    human_message: bool,
) -> TalosResult<Option<GitPlacement>> {
    if !human_message
        || session.session_kind != SessionKind::Standard
        || !matches!(session.tree_identity, SessionTreeIdentity::Primary)
    {
        return if placement.is_some() {
            Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Git placement requires a standard primary Session.",
            ))
        } else {
            Ok(None)
        };
    }
    let text = input.content.iter().find_map(|item| match item {
        AgentUserContent::Text { text } => Some(text.as_str()),
        _ => None,
    });
    let Some(clause) = worktree_clause(text.unwrap_or_default())? else {
        return Ok(placement);
    };
    let request = match clause {
        WorktreeClause::Place(request) => request,
        WorktreeClause::Reuse if matches!(placement, Some(GitPlacement::CreateWorktree { .. })) => {
            return Ok(placement);
        }
        WorktreeClause::Reuse => match &session.worktree_binding {
            Some(binding) => GitPlacement::BindWorktree {
                checkout: binding.checkout_root.clone(),
            },
            None => GitPlacement::CreateWorktree { base_ref: None },
        },
    };
    match placement {
        Some(selected)
            if selected == request
                || matches!(
                    (&request, &selected),
                    (
                        GitPlacement::CreateWorktree { base_ref: None },
                        GitPlacement::CreateWorktree { .. },
                    )
                ) =>
        {
            Ok(Some(selected))
        }
        Some(_) => Err(TalosError::new(
            ErrorCode::Conflict,
            "The message and composer request different Git placement.",
        )),
        None => Ok(Some(request)),
    }
}

enum WorktreeClause {
    Place(GitPlacement),
    Reuse,
}

fn worktree_clause(text: &str) -> TalosResult<Option<WorktreeClause>> {
    let mut fence = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some((marker, width)) = fence {
            if trimmed.len() >= width && trimmed.trim_end_matches(marker).is_empty() {
                fence = None;
            }
            continue;
        }
        if line.starts_with("    ") || line.starts_with('\t') {
            continue;
        }
        if let Some(marker) = trimmed.chars().next().filter(|ch| matches!(ch, '`' | '~')) {
            let width = trimmed.len() - trimmed.trim_start_matches(marker).len();
            if width >= 3 {
                fence = Some((marker, width));
                continue;
            }
        }
        if trimmed.starts_with(['>', '`', '"', '\'', '\u{201c}']) {
            continue;
        }
        let mut remaining = trimmed;
        while !remaining.is_empty() {
            let phrase = remaining.trim_start_matches('\u{8bf7}').trim_start();
            let lower = phrase.to_ascii_lowercase();
            let instruction = lower.strip_prefix("please ").unwrap_or(&lower);
            // Consume a path before scanning for punctuation that may be part of its name.
            if !instruction.ends_with(['?', '\u{ff1f}']) {
                let path = [
                    "bind existing worktree ",
                    "use existing worktree ",
                    "use the existing worktree at ",
                    "\u{7ed1}\u{5b9a}\u{5df2}\u{6709} worktree ",
                ]
                .iter()
                .find_map(|prefix| instruction.strip_prefix(prefix));
                if let Some(path) = path {
                    let original = &phrase[phrase.len() - path.len()..];
                    return checkout_path(original).map(|checkout| {
                        Some(WorktreeClause::Place(GitPlacement::BindWorktree {
                            checkout,
                        }))
                    });
                }
            }
            let (sentence, rest) = split_clause(remaining);
            if let Some(clause) = creation_clause(sentence) {
                return Ok(Some(clause));
            }
            remaining = rest.trim_start();
        }
    }
    Ok(None)
}

fn split_clause(text: &str) -> (&str, &str) {
    let mut quote = None;
    for (index, ch) in text.char_indices() {
        if let Some(end) = quote {
            if ch == end {
                quote = None;
            }
            continue;
        }
        quote = match ch {
            '"' | '`' => Some(ch),
            '\'' if text[..index]
                .ends_with(|prev: char| prev.is_whitespace() || matches!(prev, '(' | '[')) =>
            {
                Some(ch)
            }
            '\u{2018}' => Some('\u{2019}'),
            '\u{201c}' => Some('\u{201d}'),
            _ => None,
        };
        if matches!(ch, ';' | '\u{3002}' | '\u{ff1b}')
            || (ch == '.' && text[index + 1..].starts_with(' '))
        {
            return (&text[..index], &text[index + ch.len_utf8()..]);
        }
    }
    (text, "")
}

fn creation_clause(sentence: &str) -> Option<WorktreeClause> {
    let sentence = sentence.trim().trim_end_matches('.').to_ascii_lowercase();
    let sentence = sentence
        .strip_prefix('\u{8bf7}')
        .unwrap_or(&sentence)
        .trim_start();
    let sentence = sentence.strip_prefix("please ").unwrap_or(sentence);
    if sentence.ends_with(['?', '\u{ff1f}']) {
        return None;
    }
    let instruction = sentence
        .split_once(',')
        .map_or(sentence, |(clause, _)| clause);
    let compact = instruction.replace(' ', "");
    if matches!(instruction, "use a worktree" | "work in a worktree")
        || instruction.starts_with("use a worktree to ")
        || compact == "\u{7528}worktree\u{5f00}\u{53d1}"
    {
        return Some(WorktreeClause::Reuse);
    }
    let base_ref = if matches!(
        instruction,
        "create a new worktree from origin/main" | "create a new worktree from `origin/main`"
    ) || compact
        == "\u{57fa}\u{4e8e}\u{8fdc}\u{7aef}main\u{5f00}\u{4e2a}\u{65b0}worktree"
    {
        Some("refs/remotes/origin/main".into())
    } else if matches!(instruction, "create a new worktree" | "use a new worktree")
        || instruction.starts_with("use a new worktree to ")
        || compact.starts_with("\u{7528}\u{65b0}worktree")
        || compact.starts_with("\u{65b0}\u{5efa}worktree")
        || instruction
            .strip_suffix(" in a new worktree")
            .is_some_and(|task| {
                ["implement ", "develop ", "fix "]
                    .iter()
                    .any(|verb| task.starts_with(verb))
                    && !task.contains(" do not ")
                    && !task.contains(" don't ")
            })
    {
        None
    } else {
        return None;
    };
    Some(WorktreeClause::Place(GitPlacement::CreateWorktree {
        base_ref,
    }))
}

fn checkout_path(input: &str) -> TalosResult<PathBuf> {
    let input = input.strip_prefix("at ").unwrap_or(input).trim_start();
    let path = match input.chars().next() {
        Some(delimiter @ ('`' | '"' | '\'')) => {
            input[1..].split_once(delimiter).map(|(path, _)| path)
        }
        _ => input
            .split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ';'))
            .next(),
    };
    path.filter(|path| std::path::Path::new(path).is_absolute())
        .map(PathBuf::from)
        .ok_or_else(|| {
            TalosError::new(
            ErrorCode::InvalidRequest,
            "Provide an absolute path to the existing worktree. Quote paths that contain spaces.",
        )
        })
}

#[cfg(test)]
#[path = "worktree_tests.rs"]
mod tests;
