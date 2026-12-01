use super::SessionService;
use agent_protocol::WorkerWorktreeRequest;
use std::path::PathBuf;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::{
    PatchSessionParams, SessionRecord, SessionRecordPatch, SessionTreeIdentity,
};
use talos_types::{AgentUserContent, AgentUserInput, GitPlacement, SessionWorktreeBinding};

pub(crate) enum WorktreeDirective {
    Place(GitPlacement),
    UseWorktree,
}

impl WorktreeDirective {
    pub(crate) fn resolve(
        session: &SessionRecord,
        input: &AgentUserInput,
        placement: Option<GitPlacement>,
        explicit_message: bool,
    ) -> TalosResult<Option<Self>> {
        if !explicit_message
            || session.session_kind != talos_types::SessionKind::Standard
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
        let directive = Self::from_input(input)?;
        let Some(placement) = placement else {
            return Ok(directive);
        };
        match &directive {
            None => {}
            Some(
                Self::UseWorktree | Self::Place(GitPlacement::CreateWorktree { base_ref: None }),
            ) if matches!(placement, GitPlacement::CreateWorktree { .. }) => {}
            Some(Self::Place(requested)) if requested == &placement => {}
            _ => {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The message and composer request different Git placement.",
                ))
            }
        }
        Ok(Some(Self::Place(placement)))
    }

    pub(crate) fn from_input(input: &AgentUserInput) -> TalosResult<Option<Self>> {
        let Some(text) = input.content.iter().find_map(|item| match item {
            AgentUserContent::Text { text } => Some(text.trim_start()),
            _ => None,
        }) else {
            return Ok(None);
        };
        let mut text = text;
        // Accept the common polite prefixes in English and Chinese.
        for prefix in [
            "please ",
            "\u{8bf7}",
            "\u{5e2e}\u{6211}",
            "\u{6307}\u{5b9a}",
            "\u{5148}",
        ] {
            if text.to_ascii_lowercase().starts_with(prefix) {
                text = text[prefix.len()..].trim_start();
            }
        }
        let lower = text.to_ascii_lowercase();
        for prefix in [
            "/worktree bind ",
            "bind existing worktree ",
            "use existing worktree ",
            "switch to existing worktree ",
            "\u{7ed1}\u{5b9a}\u{5df2}\u{6709} worktree",
            "\u{4f7f}\u{7528}\u{5df2}\u{6709} worktree",
            "\u{5207}\u{5230}\u{5df2}\u{6709} worktree",
        ] {
            if lower.starts_with(prefix) {
                return checkout_path(text[prefix.len()..].trim())
                    .map(|checkout| Self::Place(GitPlacement::BindWorktree { checkout }))
                    .map(Some);
            }
        }
        let first_clause = lower
            .split(['\n', ';', '\u{3002}', '\u{ff1b}'])
            .next()
            .unwrap_or_default();
        if first_clause.trim_end().ends_with(['?', '\u{ff1f}']) {
            return Ok(natural_worktree_request(&lower));
        }
        let english = [
            "create a new worktree ",
            "create new worktree ",
            "create a worktree ",
            "start a new worktree ",
        ]
        .iter()
        .find_map(|prefix| first_clause.strip_prefix(prefix))
        .and_then(|tail| {
            ["from ", "based on ", "using "]
                .iter()
                .find_map(|prefix| tail.strip_prefix(prefix))
        })
        .is_some_and(|tail| {
            let tail = tail.trim_start_matches('\x60');
            ["origin/main", "remote main"].iter().any(|reference| {
                tail.strip_prefix(reference).is_some_and(|suffix| {
                    suffix.is_empty()
                        || suffix == "."
                        || suffix.starts_with(['\x60', ' ', ',', '\u{ff0c}'])
                })
            })
        });
        let clause = first_clause.replace(['\x60', ' '], "");
        let chinese = ["\u{57fa}\u{4e8e}", "\u{4ece}"]
            .iter()
            .find_map(|prefix| clause.strip_prefix(prefix))
            .and_then(|tail| {
                ["origin/main", "\u{8fdc}\u{7aef}main"]
                    .iter()
                    .find_map(|reference| tail.strip_prefix(reference))
            })
            .is_some_and(|action| {
                [
                    "\u{65b0}\u{5efa}worktree",
                    "\u{5f00}\u{4e2a}\u{65b0}worktree",
                    "\u{5f00}\u{4e00}\u{4e2a}\u{65b0}worktree",
                    "\u{5f00}\u{65b0}worktree",
                    "\u{5f00}\u{65b0}\u{7684}worktree",
                ]
                .iter()
                .any(|prefix| action.starts_with(prefix))
            });
        if first_clause == "/worktree create origin/main" || english || chinese {
            return Ok(Some(Self::Place(GitPlacement::CreateWorktree {
                base_ref: Some("refs/remotes/origin/main".into()),
            })));
        }
        Ok(natural_worktree_request(&lower))
    }
}

fn natural_worktree_request(text: &str) -> Option<WorktreeDirective> {
    // Only recognize explicit positive instructions, never a bare mention,
    // question, Markdown quote, or fenced example.
    if text.contains("do not") || text.contains("don't") || text.contains("\u{4e0d}\u{8981}") {
        return None;
    }
    let mut fenced = false;
    for line in text.lines() {
        let line = line.trim_start();
        if line.starts_with('`') || line.starts_with("~~~") {
            if line.starts_with("```") || line.starts_with("~~~") {
                fenced = !fenced;
            }
            continue;
        }
        if fenced || line.starts_with(['>', '"', '\'', '“']) {
            continue;
        }
        for phrase in line.split(['.', ';', '\u{3002}', '\u{ff1b}']) {
            let phrase = phrase
                .trim()
                .trim_start_matches("please ")
                .trim_start_matches("\u{8bf7}")
                .trim();
            if phrase.ends_with(['?', '\u{ff1f}']) {
                continue;
            }
            let compact = phrase.replace(' ', "");
            let new = [
                "use a new worktree",
                "create a new worktree",
                "start a new worktree",
            ]
            .iter()
            .any(|prefix| {
                phrase == *prefix
                    || phrase
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with(" to ") || rest.starts_with(','))
            }) || ["implement ", "develop ", "make "]
                .iter()
                .any(|prefix| phrase.starts_with(prefix))
                && phrase.ends_with(" in a new worktree")
                || [
                    "\u{7528}\u{65b0}worktree",
                    "\u{4f7f}\u{7528}\u{65b0}worktree",
                    "\u{65b0}\u{5efa}worktree",
                    "\u{5f00}\u{4e00}\u{4e2a}\u{65b0}worktree",
                ]
                .iter()
                .any(|prefix| compact.starts_with(prefix));
            if new {
                return Some(WorktreeDirective::Place(GitPlacement::CreateWorktree {
                    base_ref: None,
                }));
            }
            if ["use a worktree", "work in a worktree"]
                .iter()
                .any(|prefix| {
                    phrase == *prefix
                        || phrase
                            .strip_prefix(prefix)
                            .is_some_and(|rest| rest.starts_with(" to "))
                })
                || [
                    "\u{7528}worktree\u{5f00}\u{53d1}",
                    "\u{4f7f}\u{7528}worktree\u{5f00}\u{53d1}",
                ]
                .iter()
                .any(|prefix| compact.starts_with(prefix))
            {
                return Some(WorktreeDirective::UseWorktree);
            }
        }
    }
    None
}

fn checkout_path(input: &str) -> TalosResult<PathBuf> {
    let input = input.trim_start_matches([':', '\u{ff1a}']).trim_start();
    let input = input.strip_prefix("at ").unwrap_or(input).trim_start();
    let path = match input.chars().next() {
        Some(delimiter @ ('`' | '"' | '\'')) => input[delimiter.len_utf8()..]
            .split_once(delimiter)
            .map(|(path, _)| path),
        _ => input
            .split(|ch: char| {
                ch.is_whitespace() || [',', ';', '\u{ff0c}', '\u{3002}'].contains(&ch)
            })
            .next(),
    };
    match path {
        Some(path) if std::path::Path::new(path).is_absolute() => Ok(path.into()),
        _ => Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Provide an absolute path to the existing worktree. Quote paths that contain spaces.",
        )),
    }
}

impl SessionService {
    pub(super) async fn verify_worktree(
        &self,
        record: &SessionRecord,
        binding: SessionWorktreeBinding,
    ) -> TalosResult<SessionWorktreeBinding> {
        self.worktree_operation(record, WorkerWorktreeRequest::Verify(binding))
            .await
    }

    pub(crate) async fn apply_worktree_directive(
        &self,
        record: &SessionRecord,
        directive: WorktreeDirective,
        operation_id: uuid::Uuid,
    ) -> TalosResult<(SessionRecord, PathBuf)> {
        if !matches!(record.tree_identity, SessionTreeIdentity::Primary)
            || self.has_active_subagent_turn(&record.id).await?
        {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                "The working directory can only be changed in the main Session after its agents finish.",
            ));
        }
        self.ensure_worker_idle(record).await?;
        let placement = match directive {
            WorktreeDirective::UseWorktree if record.worktree_binding.is_some() => {
                let directory = self
                    .resolve_working_directory(record)
                    .await?
                    .ok_or_else(missing_checkout)?;
                return Ok((record.clone(), directory));
            }
            WorktreeDirective::UseWorktree => GitPlacement::CreateWorktree { base_ref: None },
            WorktreeDirective::Place(placement) => placement,
        };
        let directory = self
            .resolve_working_directory(record)
            .await?
            .ok_or_else(missing_checkout)?;
        let bind_checkout = matches!(
            placement,
            GitPlacement::CreateWorktree { .. } | GitPlacement::BindWorktree { .. }
        );
        let binding = self
            .worktree_operation(
                record,
                WorkerWorktreeRequest::Place {
                    directory: directory.clone(),
                    expected_common_directory: record
                        .worktree_binding
                        .as_ref()
                        .map(|binding| binding.git_common_directory.clone()),
                    operation_id,
                    placement,
                },
            )
            .await?;
        if !bind_checkout {
            return Ok((record.clone(), directory));
        }
        self.persist_worktree(record, binding).await
    }

    async fn persist_worktree(
        &self,
        record: &SessionRecord,
        binding: SessionWorktreeBinding,
    ) -> TalosResult<(SessionRecord, PathBuf)> {
        if record
            .worktree_binding
            .as_ref()
            .is_some_and(|previous| previous.git_common_directory != binding.git_common_directory)
        {
            return Err(TalosError::authorization_denied());
        }
        let checkout_root = binding.checkout_root.clone();
        let updated = self
            .session_store
            .patch_session(PatchSessionParams {
                session_id: record.id.clone(),
                change: SessionRecordPatch::Worktree(binding),
                last_activity: chrono::Utc::now()
                    .timestamp_millis()
                    .try_into()
                    .unwrap_or_default(),
            })
            .await?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::ResourceNotFound, "The Session no longer exists.")
            })?;
        Ok((updated, checkout_root))
    }

    async fn worktree_operation(
        &self,
        record: &SessionRecord,
        request: WorkerWorktreeRequest,
    ) -> TalosResult<SessionWorktreeBinding> {
        self.worker_environment(&record.execution_node_id, &record.user_id)
            .await?
            .session_worktree(
                Self::environment_context(&record.user_id, Some(record.workspace_id.clone())),
                request,
            )
            .await
    }
}

fn missing_checkout() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Select a Git project or provide its working directory.",
    )
}

#[cfg(test)]
#[path = "worktree_tests.rs"]
mod tests;
