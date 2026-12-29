use crate::catalog::{refresh, resolve_snapshot};
use crate::loader::read_skill_contents;
use crate::model::SkillWarningCode;
use talos_error::{TalosError, TalosResult};
pub use talos_types::skills::{
    SkillPromptBudget, SkillPromptContext, SkillPromptInjection, SkillPromptRequest,
    SkillPromptWarning, SkillProvider,
};

#[derive(Debug, Clone)]
pub struct LocalSkillProvider {
    roots: crate::model::SkillRoots,
    session_id: Option<String>,
    portable_only: bool,
    worktree: bool,
    git_preferences: Option<talos_types::GitConfig>,
}

impl LocalSkillProvider {
    pub fn new(roots: crate::model::SkillRoots) -> Self {
        Self {
            roots,
            session_id: None,
            portable_only: false,
            worktree: false,
            git_preferences: None,
        }
    }

    /// Session data lives only in this request's instructions, never in the catalog.
    pub fn with_publication_target(mut self, session: &str) -> Self {
        self.session_id = Some(session.to_owned());
        self
    }

    /// A Git marker is a discovery hint. Management validates the actual repository.
    pub fn git_directory(directory: Option<&std::path::Path>) -> bool {
        directory
            .and_then(|root| root.canonicalize().ok())
            .is_some_and(|root| root.ancestors().any(|p| p.join(".git").exists()))
    }

    pub fn with_worktree(mut self, enabled: bool) -> Self {
        self.worktree = enabled;
        self
    }

    pub fn with_git_preferences(mut self, preferences: Option<talos_types::GitConfig>) -> Self {
        self.git_preferences = preferences;
        self
    }

    /// Render only managed portable documents. Native agents own all other Skills.
    pub fn portable_injections(
        mut self,
        text: String,
        selected: Vec<crate::SkillSelector>,
    ) -> TalosResult<Vec<SkillPromptInjection>> {
        self.portable_only = true;
        let context = self.prompt_context(SkillPromptRequest {
            text,
            selected,
            budget: SkillPromptBudget {
                max_available_summary_bytes: 0,
                max_skill_md_bytes: self.roots.max_skill_md_bytes,
            },
        })?;
        Ok(context.injections)
    }

    pub fn roots(&self) -> &crate::model::SkillRoots {
        &self.roots
    }
}

impl SkillProvider for LocalSkillProvider {
    fn prompt_context(&self, request: SkillPromptRequest) -> TalosResult<SkillPromptContext> {
        let mut roots = self.roots.clone();
        roots.max_available_summary_bytes = request.budget.max_available_summary_bytes;
        roots.max_skill_md_bytes = request.budget.max_skill_md_bytes;
        let snapshot = refresh(&roots)?;
        let worktree_id = self
            .session_id
            .as_deref()
            .filter(|id| self.worktree && safe_session_id(id));
        let builtin_worktree = |s: &crate::SkillSummary| {
            s.name == "worktree" && s.read_only && s.scope == crate::SkillScope::System
        };
        let builtin_git = |s: &crate::SkillSummary| {
            s.name == "git" && s.read_only && s.scope == crate::SkillScope::System
        };
        let available_summary = if self.portable_only {
            String::new()
        } else {
            render_available_summary(
                snapshot.skills.iter().filter(|skill| {
                    skill.enabled
                        && (worktree_id.is_some() || !builtin_worktree(skill))
                        && (self.git_preferences.is_some() || !builtin_git(skill))
                }),
                roots.max_available_summary_bytes,
            )
        };
        let (mut selected, warnings) =
            resolve_snapshot(&snapshot, &request.text, &request.selected);
        if worktree_id.is_some() && !selected.iter().any(|s| s.name == "worktree") {
            if let Some(skill) = snapshot
                .skills
                .iter()
                .find(|s| s.enabled && builtin_worktree(s))
            {
                selected.push(skill.clone());
            }
        }
        if self.git_preferences.is_some() && !selected.iter().any(|s| s.name == "git") {
            if let Some(skill) = snapshot.skills.iter().find(|s| s.enabled && builtin_git(s)) {
                selected.push(skill.clone());
            }
        }
        let mut prompt_warnings = warnings
            .into_iter()
            .map(SkillPromptWarning::from)
            .collect::<Vec<_>>();
        let mut injections = Vec::new();
        for skill in selected {
            let portable = crate::PORTABLE_SKILLS.iter().find(|entry| {
                skill.scope == crate::SkillScope::System
                    && skill.read_only
                    && entry.name == skill.name
            });
            if self.portable_only && portable.is_none() {
                continue;
            }
            match read_skill_contents(&skill.path, roots.max_skill_md_bytes) {
                Ok(mut contents) => {
                    let managed = portable.is_some_and(|entry| entry.contents == contents);
                    if self.portable_only && !managed {
                        continue;
                    }
                    if let Some(id) = self
                        .session_id
                        .as_deref()
                        .filter(|id| managed && skill.name == "artifacts" && safe_session_id(id))
                    {
                        contents.push_str(&format!(
                                "\nCurrent Talos Session only: `talos artifacts publish --session {id} -- ./report.pdf`\n"
                            ));
                    }
                    if skill.name == "worktree" && portable.is_some() {
                        let Some(id) = worktree_id.filter(|_| managed) else {
                            continue;
                        };
                        contents.push_str(&format!("\nCurrent Talos Session only: `talos worktree status --session {id}`. Replace S with {id}.\n"));
                    }
                    if skill.name == "git" && portable.is_some() {
                        let Some(preferences) = self.git_preferences.as_ref().filter(|_| managed)
                        else {
                            continue;
                        };
                        contents.push_str(&render_git_preferences(preferences));
                    }
                    injections.push(SkillPromptInjection {
                        name: skill.name,
                        root: skill.root,
                        path: skill.path,
                        contents,
                    });
                }
                Err(err) => prompt_warnings.push(SkillPromptWarning {
                    code: SkillWarningCode::SkillInjectionFailed,
                    message: format!(
                        "failed to read skill `{}` at `{}`: {err}",
                        skill.name,
                        skill.path.display()
                    ),
                }),
            }
        }
        if self.portable_only {
            for selector in &request.selected {
                if !injections.iter().any(|item| {
                    selector.name.as_ref() == Some(&item.name)
                        && selector
                            .path
                            .as_ref()
                            .is_some_and(|path| crate::loader::same_path(path, &item.path))
                }) {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        "Selected System Skill is unavailable for this Agent.",
                    ));
                }
            }
        }
        Ok(SkillPromptContext {
            available_summary,
            injections,
            warnings: prompt_warnings,
        })
    }
}

fn render_git_preferences(config: &talos_types::GitConfig) -> String {
    let mut output = String::from("\nConfigured Git preferences:\n");
    if config.branch_prefix.is_empty() {
        output.push_str("- Branch prefix: none (do not prepend a branch prefix)\n");
    } else {
        output.push_str(&format!("- Branch prefix: `{}`\n", config.branch_prefix));
    }
    output.push_str(&format!(
        "- Default pull request merge method: `{}`\n",
        config.pr_merge_method.as_str()
    ));
    if config.always_force_push {
        output.push_str(
            "- Always force push: enabled (use `git push --force-with-lease` when pushing updated branches)\n",
        );
    }
    if config.create_draft_prs {
        output.push_str(
            "- Create draft pull requests: enabled (open new pull requests as drafts by default)\n",
        );
    }
    let commit = config.commit_instructions.trim();
    if !commit.is_empty() {
        output.push_str("\nCommit instructions:\n");
        output.push_str(commit);
        output.push('\n');
    }
    let pr = config.pr_instructions.trim();
    if !pr.is_empty() {
        output.push_str("\nPull request instructions:\n");
        output.push_str(pr);
        output.push('\n');
    }
    output
}

// Only render a single literal shell word. Never interpolate arbitrary input.
fn safe_session_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:@".contains(&b))
}

fn render_available_summary<'a>(
    skills: impl Iterator<Item = &'a crate::model::SkillSummary>,
    max_bytes: usize,
) -> String {
    let mut output = String::from("Available skills:\n");
    for skill in skills {
        let source = skill
            .source_plugin
            .as_deref()
            .map(|plugin| format!("plugin:{plugin}"))
            .unwrap_or_else(|| skill.scope.source_hint().to_string());
        let line = format!("- {} [{}]: {}\n", skill.name, source, skill.description);
        if output.len() + line.len() > max_bytes {
            output.push_str("- ...\n");
            break;
        }
        output.push_str(&line);
    }
    output
}

pub fn ensure_prompt_context(context: SkillPromptContext) -> TalosResult<SkillPromptContext> {
    if context.available_summary.len() > 1024 * 1024 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "skill prompt context summary is unexpectedly large".to_string(),
        ));
    }
    Ok(context)
}
