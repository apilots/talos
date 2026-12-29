//! Bundled System Skills and protected automation selectors.
//! Filesystem provisioning belongs to the existing Plugin installation owner.

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{explicit_automation_mode, AgentUserContent, AgentUserInput, AutomationMode};

use crate::{refresh, SkillRoots, SkillScope, SkillSelector};

pub struct BuiltinAutomationSkill {
    pub mode: AutomationMode,
    pub contents: &'static str,
}

const AUTOMATION_SKILLS: &[BuiltinAutomationSkill] = &[
    BuiltinAutomationSkill {
        mode: AutomationMode::Goal,
        contents: include_str!("../builtins/goal/SKILL.md"),
    },
    BuiltinAutomationSkill {
        mode: AutomationMode::Loop,
        contents: include_str!("../builtins/loop/SKILL.md"),
    },
];

/// Shipped content used by PluginManager under its original state lock.
pub fn builtin_automation_skills() -> &'static [BuiltinAutomationSkill] {
    AUTOMATION_SKILLS
}

/// Portable documents use the same System root and selection rules as automation.
/// They grant no automation authority and can also be delivered to ACP agents.
#[derive(Clone, Copy)]
pub struct BuiltinSkill {
    pub name: &'static str,
    pub contents: &'static str,
}

pub const PORTABLE_SKILLS: &[BuiltinSkill] = &[
    BuiltinSkill {
        name: "worktree",
        contents: include_str!("../builtins/worktree/SKILL.md"),
    },
    BuiltinSkill {
        name: "git",
        contents: include_str!("../builtins/git/SKILL.md"),
    },
    BuiltinSkill {
        name: "artifacts",
        contents: include_str!("../builtins/artifacts/SKILL.md"),
    },
    BuiltinSkill {
        name: "swarm",
        contents: include_str!("../builtins/swarm/SKILL.md"),
    },
];

pub fn builtin_skills() -> impl Iterator<Item = BuiltinSkill> {
    builtin_automation_skills()
        .iter()
        .map(|skill| BuiltinSkill {
            name: skill.mode.skill_name(),
            contents: skill.contents,
        })
        .chain(PORTABLE_SKILLS.iter().copied())
}

/// Resolve a reserved entry or admitted automatic origin to its System document.
/// Project, Plugin and External names/paths cannot shadow this selection.
/// This is prompt selection only; the Service still authorizes each operation.
pub fn system_automation_selector(
    roots: &SkillRoots,
    mode: AutomationMode,
) -> TalosResult<SkillSelector> {
    system_skill_selector(roots, mode.skill_name())
}

pub fn system_skill_selector(roots: &SkillRoots, name: &str) -> TalosResult<SkillSelector> {
    let mut matches = refresh(roots)?.skills.into_iter().filter(|skill| {
        skill.scope == SkillScope::System && skill.read_only && skill.enabled && skill.name == name
    });
    let skill = matches.next().ok_or_else(|| {
        TalosError::new(ErrorCode::ResourceNotFound, "Built-in Skill is unavailable")
    })?;
    if matches.next().is_some() {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Built-in Skill has multiple System definitions",
        ));
    }
    Ok(SkillSelector::selection(skill.name, skill.path))
}

/// Validate metadata at admission. The body is still read only at prompt time.
pub fn validate_portable_selection(roots: &SkillRoots, name: &str, path: &str) -> TalosResult<()> {
    if PORTABLE_SKILLS.iter().any(|skill| skill.name == name) {
        let selector = system_skill_selector(roots, name)?;
        if selector
            .path
            .is_some_and(|expected| crate::loader::same_path(&expected, std::path::Path::new(path)))
        {
            return Ok(());
        }
    }
    Err(TalosError::new(
        ErrorCode::InvalidRequest,
        "Selected System Skill is unavailable for this ACP Agent.",
    ))
}

/// Resolve only explicit original User intent, not model prose or discovery.
/// The caller must supply original User input, never generated automatic input.
pub fn explicit_automation_selector(
    roots: &SkillRoots,
    input: &AgentUserInput,
) -> TalosResult<Option<SkillSelector>> {
    let Some(mode) = explicit_automation_mode(input)? else {
        return Ok(None);
    };
    let selected = system_automation_selector(roots, mode)?;
    for content in &input.content {
        if let AgentUserContent::SkillSelection { name, path } = content {
            if name == mode.skill_name()
                && !selected.path.as_ref().is_some_and(|expected| {
                    crate::loader::same_path(expected, std::path::Path::new(path))
                })
            {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Automation selection must identify the built-in System Skill",
                ));
            }
        }
    }
    Ok(Some(selected))
}

#[cfg(test)]
#[path = "system_tests.rs"]
mod tests;
