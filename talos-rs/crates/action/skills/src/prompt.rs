use crate::catalog::{refresh, resolve};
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
}

impl LocalSkillProvider {
    pub fn new(roots: crate::model::SkillRoots) -> Self {
        Self { roots }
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
        let available_summary = render_available_summary(
            snapshot.skills.iter().filter(|skill| skill.enabled),
            roots.max_available_summary_bytes,
        );
        let (selected, warnings) = resolve(&roots, &request.text, &request.selected)?;
        let mut prompt_warnings = warnings
            .into_iter()
            .map(SkillPromptWarning::from)
            .collect::<Vec<_>>();
        let mut injections = Vec::new();
        for skill in selected {
            match read_skill_contents(&skill.path, roots.max_skill_md_bytes) {
                Ok(contents) => injections.push(SkillPromptInjection {
                    name: skill.name,
                    root: skill.root,
                    path: skill.path,
                    contents,
                }),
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
        Ok(SkillPromptContext {
            available_summary,
            injections,
            warnings: prompt_warnings,
        })
    }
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
