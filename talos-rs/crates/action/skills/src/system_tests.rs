use std::path::Path;

use talos_types::AgentUserContent;

use super::*;
use crate::{
    read_document, LocalSkillProvider, SkillPromptBudget, SkillPromptRequest, SkillProvider,
    SkillRoot,
};

fn root(path: &Path, scope: SkillScope) -> SkillRoot {
    SkillRoot {
        path: path.into(),
        scope,
        source_plugin: None,
        source_install: None,
        read_only: true,
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn roots(temp: &tempfile::TempDir) -> SkillRoots {
    let system = temp.path().join("system");
    for skill in builtin_skills() {
        write(&system.join(skill.name).join("SKILL.md"), skill.contents);
    }
    SkillRoots {
        roots: vec![
            root(&temp.path().join("project"), SkillScope::Project),
            root(&system, SkillScope::System),
        ],
        state_path: temp.path().join("skills-state.json"),
        max_skill_md_bytes: 64 * 1024,
        max_available_summary_bytes: 8 * 1024,
    }
}

#[test]
fn reserved_selector_uses_system_document_despite_project_shadow() {
    let temp = tempfile::tempdir().unwrap();
    let roots = roots(&temp);
    write(
        &roots.roots[0].path.join("goal/SKILL.md"),
        "---\nname: goal\ndescription: Project goal\n---\nProject instructions.",
    );
    let selector = system_automation_selector(&roots, AutomationMode::Goal).unwrap();
    let document = read_document(&roots, &selector).unwrap();
    assert_eq!(document.summary.scope, SkillScope::System);
    assert_eq!(document.contents, builtin_automation_skills()[0].contents);
    // Ordinary catalogue selection retains its original precedence.
    assert_eq!(
        read_document(&roots, &SkillSelector::by_name("goal"))
            .unwrap()
            .summary
            .scope,
        SkillScope::Project
    );
}

#[test]
fn original_command_and_selection_resolve_the_protected_system_document() {
    let temp = tempfile::tempdir().unwrap();
    let roots = roots(&temp);
    for content in [
        AgentUserContent::Text {
            text: "/loop 5m Check CI".into(),
        },
        AgentUserContent::SkillSelection {
            name: "loop".into(),
            path: roots.roots[1]
                .path
                .join("loop/SKILL.md")
                .to_string_lossy()
                .into_owned(),
        },
    ] {
        let selector = explicit_automation_selector(
            &roots,
            &AgentUserInput {
                content: vec![content],
            },
        )
        .unwrap()
        .unwrap();
        let document = read_document(&roots, &selector).unwrap();
        assert_eq!(document.summary.scope, SkillScope::System);
        assert_eq!(selector.name.as_deref(), Some("loop"));
    }
}

#[test]
fn ordinary_prompts_discover_automation_in_the_existing_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let context = LocalSkillProvider::new(roots(&temp))
        .prompt_context(SkillPromptRequest {
            text: "用 loop 每 10 分钟检查 CI".into(),
            selected: Vec::new(),
            budget: SkillPromptBudget::default(),
        })
        .unwrap();
    assert!(context.available_summary.contains("goal [system]"));
    assert!(context.available_summary.contains("loop [system]"));
    assert!(context.injections.is_empty());
}

#[test]
fn admitted_continuation_can_inject_each_protected_system_skill() {
    let temp = tempfile::tempdir().unwrap();
    let roots = roots(&temp);
    for skill in builtin_automation_skills() {
        let selected = system_automation_selector(&roots, skill.mode).unwrap();
        let context = LocalSkillProvider::new(roots.clone())
            .prompt_context(SkillPromptRequest {
                text: "Continue the admitted task".into(),
                selected: vec![selected],
                budget: SkillPromptBudget::default(),
            })
            .unwrap();
        assert_eq!(context.injections.len(), 1);
        assert_eq!(context.injections[0].name, skill.mode.skill_name());
        assert_eq!(context.injections[0].contents, skill.contents);
    }
}

#[test]
fn swarm_document_uses_the_existing_catalog_and_explicit_selection() {
    let temp = tempfile::tempdir().unwrap();
    let roots = roots(&temp);
    let doc = include_str!("../builtins/swarm/SKILL.md");
    let selected = system_skill_selector(&roots, "swarm").unwrap();
    let provider = LocalSkillProvider::new(roots);
    for (text, selectors, count) in [
        ("How does Swarm work?", vec![], 0),
        ("The last message mentioned /swarm.", vec![], 0),
        ("Review the patch", vec![selected.clone(), selected], 1),
        ("Continue ordinary chat", vec![], 0),
        ("$swarm", vec![], 1),
    ] {
        let context = provider
            .prompt_context(SkillPromptRequest {
                text: text.into(),
                selected: selectors,
                budget: SkillPromptBudget::default(),
            })
            .unwrap();
        assert!(context.available_summary.contains("swarm [system]"));
        assert_eq!(context.injections.len(), count);
        if let Some(skill) = context.injections.first() {
            assert_eq!(skill.contents, doc);
        }
    }
}

#[test]
fn worktree_skill_uses_only_the_current_git_sessions_target_without_a_mention() {
    let temp = tempfile::tempdir().unwrap();
    let roots = roots(&temp);
    let project = temp.path().join("repo");
    write(&project.join(".git"), "gitdir: /linked");
    let provider = |session: &str, directory: &Path| {
        LocalSkillProvider::new(roots.clone())
            .with_publication_target(session)
            .with_worktree(LocalSkillProvider::git_directory(Some(directory)))
    };
    for (id, directory, available) in [
        ("first", project.as_path(), true),
        ("first", temp.path(), false),
        ("bad;id", &project, false),
    ] {
        let context = provider(id, directory)
            .prompt_context(SkillPromptRequest {
                text: String::new(),
                selected: vec![],
                budget: SkillPromptBudget::default(),
            })
            .unwrap();
        assert_eq!(
            context.available_summary.contains("worktree [system]"),
            available
        );
        assert_eq!(
            context.injections.iter().any(|s| s.name == "worktree"),
            available
        );
    }
    let render = |session: &str, directory: &Path, text: &str| {
        provider(session, directory)
            .portable_injections(text.into(), vec![])
            .unwrap()
    };
    for (id, text) in [
        ("first", "从 main 新建工作树"),
        ("second", "Switch to another worktree"),
    ] {
        let result = render(id, &project, text);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].name, "worktree");
        assert!(result[0]
            .contents
            .contains(&format!("talos worktree status --session {id}")));
        assert!(result[0].contents.contains("--defer"));
    }
    assert!(render("first", temp.path(), "worktree").is_empty());
    assert!(render("bad;id", &project, "worktree").is_empty());
    write(
        &roots.roots[1].path.join("worktree/SKILL.md"),
        "---\nname: worktree\ndescription: Changed\n---\nUntrusted",
    );
    assert!(render("first", &project, "worktree").is_empty());
}

#[test]
fn git_skill_uses_progressive_disclosure_and_projects_preferences_on_demand() {
    let temp = tempfile::tempdir().unwrap();
    let roots = roots(&temp);
    let prefs = talos_types::GitConfig {
        branch_prefix: "feat/".into(),
        pr_merge_method: talos_types::GitPrMergeMethod::Rebase,
        always_force_push: true,
        create_draft_prs: true,
        commit_instructions: "Use Conventional Commits.".into(),
        pr_instructions: "Include test plan.".into(),
    };

    // Non-Git directory: hidden from available summary and not injected even when $git is mentioned.
    let without_git = LocalSkillProvider::new(roots.clone())
        .prompt_context(SkillPromptRequest {
            text: "use $git to commit changes".into(),
            selected: vec![],
            budget: SkillPromptBudget::default(),
        })
        .unwrap();
    assert!(!without_git.available_summary.contains("git [system]"));
    assert!(without_git.injections.iter().all(|s| s.name != "git"));

    // Ordinary Git turn: disclosed in available_summary only, NOT auto-injected.
    let ordinary_git = LocalSkillProvider::new(roots.clone())
        .with_git_preferences(Some(prefs.clone()))
        .prompt_context(SkillPromptRequest {
            text: "commit changes".into(),
            selected: vec![],
            budget: SkillPromptBudget::default(),
        })
        .unwrap();
    assert!(ordinary_git.available_summary.contains("git [system]"));
    assert!(ordinary_git.injections.iter().all(|s| s.name != "git"));

    // Explicit $git mention in Git directory: injected with live Git preferences.
    let mentioned_git = LocalSkillProvider::new(roots.clone())
        .with_git_preferences(Some(prefs.clone()))
        .prompt_context(SkillPromptRequest {
            text: "Use $git to commit changes".into(),
            selected: vec![],
            budget: SkillPromptBudget::default(),
        })
        .unwrap();
    assert!(mentioned_git.available_summary.contains("git [system]"));
    let git_injection = mentioned_git
        .injections
        .iter()
        .find(|s| s.name == "git")
        .expect("git skill should inject on explicit $git mention");
    assert!(git_injection.contents.contains("`feat/`"));
    assert!(git_injection.contents.contains("`rebase`"));
    assert!(git_injection.contents.contains("--force-with-lease"));
    assert!(git_injection.contents.contains("draft pull requests"));
    assert!(git_injection.contents.contains("Use Conventional Commits."));
    assert!(git_injection.contents.contains("Include test plan."));

    // Portable projection (used by ACP): empty on ordinary text, injected on $git or SkillSelection.
    let portable_ordinary = LocalSkillProvider::new(roots.clone())
        .with_git_preferences(Some(prefs.clone()))
        .portable_injections("commit changes".into(), vec![])
        .unwrap();
    assert!(portable_ordinary.is_empty());

    let portable_mentioned = LocalSkillProvider::new(roots.clone())
        .with_git_preferences(Some(prefs.clone()))
        .portable_injections("commit with $git".into(), vec![])
        .unwrap();
    assert_eq!(portable_mentioned.len(), 1);
    assert_eq!(portable_mentioned[0].name, "git");
    assert!(portable_mentioned[0]
        .contents
        .contains("Use Conventional Commits."));

    let selector = crate::system_skill_selector(&roots, "git").unwrap();
    let portable_selected = LocalSkillProvider::new(roots)
        .with_git_preferences(Some(prefs))
        .portable_injections(String::new(), vec![selector])
        .unwrap();
    assert_eq!(portable_selected.len(), 1);
    assert_eq!(portable_selected[0].name, "git");
}
