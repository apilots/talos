use super::*;
use talos_config::ReservedOutputPolicy;
use talos_skills::{
    LocalSkillProvider, SkillPromptBudget, SkillPromptContext, SkillPromptInjection,
    SkillPromptRequest, SkillRoot, SkillRoots, SkillSelector,
};

fn model_info(id: &str, context_window: u32) -> ModelInfo {
    ModelInfo::from_provider_model(
        "test",
        talos_types::ProviderModelConfig {
            name: id.to_string(),
            context_window,
            ..talos_types::ProviderModelConfig::new(id)
        },
    )
}

#[tokio::test]
async fn test_prompt_builder_basic() {
    let assembly = PromptBuilder::new()
        .agent("talos", "assistant")
        .phase(PromptPhase::Execution)
        .user_input("hello")
        .assemble()
        .await
        .expect("prompt build should succeed");

    assert!(assembly
        .static_prefix_sections
        .iter()
        .any(|section| section.kind == PromptSectionKind::IdentityCore));
    let evidence_policy = assembly
        .static_prefix_sections
        .iter()
        .find(|section| section.kind == PromptSectionKind::EvidenceToolingPolicy)
        .expect("evidence policy should exist");
    assert!(evidence_policy.payload.lines().any(|line| {
        line == "- verification_rule: stop exploring once enough evidence exists to answer"
    }));
    assert!(evidence_policy.payload.contains("Do not read `.env`"));
    assert!(evidence_policy
        .payload
        .contains("Never print sensitive values"));
    assert_eq!(assembly.user_input, "hello");
    assert!(assembly
        .request_context_injection
        .prepended_user_context_message
        .as_ref()
        .expect("time reminder should exist")
        .contains("<current-date>"));

    let messages = render_prompt_assembly(&assembly);
    assert_eq!(
        messages.last().expect("user message should exist").role,
        Role::User
    );
    assert_eq!(
        messages.last().expect("user message should exist").content,
        "hello"
    );
}

#[tokio::test]
async fn communication_policy_reaches_the_prompt_with_the_original_user_message() {
    let user_text = "请用中文思考，执行过程中简短反馈。";
    let assembly = PromptBuilder::new()
        .phase(PromptPhase::Execution)
        .user_input(user_text)
        .assemble()
        .await
        .expect("prompt assembly should succeed");
    let messages = render_prompt_assembly(&assembly);
    let policy = messages
        .iter()
        .find(|message| {
            message.role == Role::System && message.content.contains("- commentary_purpose:")
        })
        .expect("the system prompt should include the communication policy");
    for instruction in [
        "verified progress that affects the goal",
        "including repeated short lookups",
        "use the requested reply language",
        "When announcing an immediate tool action, include the tool call in the same response",
        "Honor explicit requests for a reasoning language",
    ] {
        assert!(policy.content.contains(instruction), "{instruction}");
    }
    let user_message = messages.last().expect("the user message should exist");
    assert_eq!(user_message.role, Role::User);
    assert_eq!(user_message.content, user_text);
}

#[tokio::test]
async fn test_prompt_blocks_follow_expected_order() {
    let registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));

    let assembly = PromptBuilder::new()
        .phase(PromptPhase::Planning)
        .planner_mode("built_in")
        .expect("planner mode should parse")
        .planning_instruction(Some("build a short plan first".to_string()))
        .tools(&registry)
        .user_input("hello")
        .assemble()
        .await
        .expect("prompt assembly should succeed");

    let blocks = render_prompt_blocks(&assembly);
    let kinds = blocks.iter().map(|block| block.kind).collect::<Vec<_>>();
    assert!(matches!(kinds.first(), Some(PromptBlockKind::StaticPrefix)));
    assert!(kinds.contains(&PromptBlockKind::DynamicSuffix));
    assert!(kinds.contains(&PromptBlockKind::AppendedSystemContext));
    assert!(kinds.contains(&PromptBlockKind::PrependedUserContextMessage));
    assert!(matches!(kinds.last(), Some(PromptBlockKind::UserInput)));
}

#[tokio::test]
async fn test_prompt_builder_includes_tool_summary_and_planning_instruction() {
    let registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));

    let blocks = render_prompt_blocks(
        &PromptBuilder::new()
            .phase(PromptPhase::Planning)
            .planner_mode("built_in")
            .expect("planner mode should parse")
            .planning_instruction(Some("build a short plan first".to_string()))
            .tools(&registry)
            .user_input("help me")
            .assemble()
            .await
            .expect("prompt build should succeed"),
    );

    let dynamic = blocks
        .iter()
        .find(|block| block.kind == PromptBlockKind::DynamicSuffix)
        .expect("dynamic block should exist");
    assert!(dynamic.text.contains("build a short plan first"));
    assert!(dynamic.text.contains("echo"));
}

#[tokio::test]
async fn test_prompt_builder_includes_skills_summary_and_active_skill_instructions() {
    let temp = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let skill_root = temp.join("skills").join("review");
    std::fs::create_dir_all(&skill_root).expect("skill root should be created");
    std::fs::write(
        skill_root.join("SKILL.md"),
        "---\nname: review\ndescription: Review code changes.\n---\n\n# Review\n\nUse the repository evidence first.",
    )
    .expect("skill document should be written");

    let roots = SkillRoots {
        roots: vec![SkillRoot::configured(temp.join("skills"))],
        state_path: temp
            .join("plugins")
            .join("skills")
            .join("skills-state.json"),
        max_skill_md_bytes: 64 * 1024,
        max_available_summary_bytes: 8 * 1024,
    };
    let provider = Arc::new(LocalSkillProvider::new(roots));

    let assembly = PromptBuilder::new()
        .skills(
            provider,
            SkillPromptRequest {
                text: "Use $review".to_string(),
                selected: vec![SkillSelector::selection(
                    "review",
                    skill_root.join("SKILL.md"),
                )],
                budget: SkillPromptBudget::default(),
            },
        )
        .user_input("Use $review")
        .assemble()
        .await
        .expect("prompt should build with skills");

    let skill_catalog = assembly
        .dynamic_suffix_sections
        .iter()
        .find(|section| section.kind == PromptSectionKind::SkillCatalog)
        .expect("skill catalog section should exist");
    assert!(skill_catalog.payload.contains("review"));

    let active = assembly
        .dynamic_suffix_sections
        .iter()
        .find(|section| section.kind == PromptSectionKind::ActiveSkillInstructions)
        .expect("active skill instructions should exist");
    assert!(active.payload.contains("<skill name=\"review\""));
    assert!(active
        .payload
        .contains("Relative paths mentioned by this skill"));
    assert!(active
        .payload
        .contains("Use the repository evidence first."));
}

#[tokio::test]
async fn test_prompt_builder_keeps_active_skill_instructions_when_trimming_dynamic_budget() {
    let mut config = PromptBuildConfig::default();
    config.prompt.window.reserved_output_tokens = ReservedOutputPolicy::Fixed { tokens: 0 };
    config.prompt.window.compaction_buffer_tokens = 0;

    let assembly = PromptBuilder::new()
        .config(config)
        .model_info(model_info("tiny-window", 256))
        .skill_prompt_context(SkillPromptContext {
            available_summary: "available skill summary\n".repeat(500),
            injections: vec![SkillPromptInjection {
                name: "large".to_string(),
                root: "/tmp/skills/large".into(),
                path: "/tmp/skills/large/SKILL.md".into(),
                contents: "# Large\n\nACTIVE_SKILL_MARKER\n".repeat(200),
            }],
            warnings: Vec::new(),
        })
        .user_input("Use $large")
        .assemble()
        .await
        .expect("prompt should build with active skill under tiny budget");

    assert!(assembly
        .diagnostics
        .dropped_sections
        .contains(&PromptSectionKind::SkillCatalog));
    assert!(!assembly
        .diagnostics
        .dropped_sections
        .contains(&PromptSectionKind::ActiveSkillInstructions));
    let active = assembly
        .dynamic_suffix_sections
        .iter()
        .find(|section| section.kind == PromptSectionKind::ActiveSkillInstructions)
        .expect("active skill instructions should be retained");
    assert!(active.payload.contains("ACTIVE_SKILL_MARKER"));
}

#[tokio::test]
async fn test_prompt_builder_keeps_history_without_legacy_budget_caps() {
    let recent_messages = (0..6)
        .flat_map(|index| {
            let message = |role, label: &str, text| SessionPromptMessage {
                header: SessionPromptEntryHeader {
                    id: format!("{label}-{index}"),
                    turn_id: index.to_string(),
                    completed_at: index,
                },
                role,
                text,
            };
            [
                message(
                    TalosMessageRole::User,
                    "user",
                    format!("historical user {index}"),
                ),
                message(
                    TalosMessageRole::Assistant,
                    "assistant",
                    format!("historical message {index}"),
                ),
            ]
        })
        .collect();

    let assembly = PromptBuilder::new()
        .session_prompt_context(
            "s1",
            SessionPromptContext {
                recent_messages,
                ..Default::default()
            },
        )
        .user_input("latest")
        .assemble()
        .await
        .expect("prompt build should succeed");

    assert!(assembly
        .dynamic_suffix_sections
        .iter()
        .any(|section| section.kind == PromptSectionKind::RecentMessages));
    assert_eq!(
        assembly
            .dynamic_suffix_sections
            .iter()
            .filter(|section| section.kind == PromptSectionKind::RecentMessages)
            .count(),
        1
    );
    assert!(assembly.diagnostics.dropped_sections.is_empty());
}

#[test]
fn test_prompt_window_usage_derives_default_reserved_output_tokens() {
    let window_usage =
        PromptWindowUsage::resolve(&PromptBuildConfig::default().prompt, 32_768, 1_024, 2_048);

    assert!(window_usage.window_resolved);
    assert_eq!(window_usage.context_window, 32_768);
    assert_eq!(window_usage.reserved_output_tokens, 4_096);
    assert_eq!(window_usage.compaction_buffer_tokens, 4_096);
    assert_eq!(window_usage.effective_prompt_budget, 24_576);
}

#[test]
fn test_prompt_window_usage_clamps_derived_reserved_output_tokens() {
    let window_usage =
        PromptWindowUsage::resolve(&PromptBuildConfig::default().prompt, 16_384, 1_024, 2_048);

    assert_eq!(window_usage.reserved_output_tokens, 2_048);
    assert_eq!(window_usage.compaction_buffer_tokens, 4_096);
    assert_eq!(window_usage.effective_prompt_budget, 10_240);
}

#[test]
fn test_prompt_window_usage_has_no_default_reserved_output_when_context_window_is_unresolved() {
    let window_usage =
        PromptWindowUsage::resolve(&PromptBuildConfig::default().prompt, 0, 1_024, 2_048);

    assert!(!window_usage.window_resolved);
    assert_eq!(window_usage.reserved_output_tokens, 0);
    assert_eq!(window_usage.compaction_buffer_tokens, 4_096);
    assert_eq!(window_usage.effective_prompt_budget, 0);
    assert!(window_usage.within_effective_budget);
}

#[test]
fn test_prompt_window_usage_clamps_fixed_policy_and_ratio_branches_independently() {
    let mut fixed_config = PromptBuildConfig::default();
    fixed_config.prompt.window.reserved_output_tokens =
        talos_config::ReservedOutputPolicy::Fixed { tokens: 512 };
    let fixed_usage = PromptWindowUsage::resolve(&fixed_config.prompt, 4_096, 256, 256);
    assert_eq!(fixed_usage.reserved_output_tokens, 512);
    assert_eq!(fixed_usage.compaction_buffer_tokens, 1_024);
    assert_eq!(fixed_usage.effective_prompt_budget, 2_560);

    let mut ratio_config = PromptBuildConfig::default();
    ratio_config.prompt.window.reserved_output_tokens = talos_config::ReservedOutputPolicy::Ratio {
        numerator: 1,
        denominator: 4,
    };
    let ratio_usage = PromptWindowUsage::resolve(&ratio_config.prompt, 8_192, 256, 256);
    assert_eq!(ratio_usage.reserved_output_tokens, 2_048);
    assert_eq!(ratio_usage.compaction_buffer_tokens, 2_048);
    assert_eq!(ratio_usage.effective_prompt_budget, 4_096);
}

#[tokio::test]
async fn test_prompt_builder_drops_expanded_tool_catalog_before_higher_priority_dynamic_regions() {
    let mut config = PromptBuildConfig::default();
    config.prompt.window.reserved_output_tokens =
        talos_config::ReservedOutputPolicy::Fixed { tokens: 256 };
    config.prompt.window.compaction_buffer_tokens = 128;
    config.load_policy.include_session_summary = false;
    config.load_policy.include_recent_messages = false;

    let baseline = PromptBuilder::new()
        .config(config.clone())
        .model_info(model_info("baseline", 16_384))
        .planning_instruction(Some("keep planning".to_string()))
        .user_input("hello")
        .assemble()
        .await
        .expect("baseline prompt should build");

    let effective_budget = baseline.diagnostics.total_estimated_tokens + 32;
    let registry = ToolRegistry::new();
    for index in 0..6 {
        registry.register(Arc::new(VerboseTool {
            name: match index {
                0 => "alpha_tool",
                1 => "beta_tool",
                2 => "gamma_tool",
                3 => "delta_tool",
                4 => "epsilon_tool",
                _ => "zeta_tool",
            },
            description: "Inspect repository structure, ownership boundaries, runtime behavior, test surfaces, deployment assumptions, and implementation drift across subsystems with detailed evidence requirements.",
        }));
    }

    let assembly = PromptBuilder::new()
        .tools(&registry)
        .config(config)
        .planning_instruction(Some("keep planning".to_string()))
        .model_info(model_info(
            "tight-window",
            (effective_budget + 256 + 128) as u32,
        ))
        .user_input("hello")
        .assemble()
        .await
        .expect("prompt should build");

    assert!(assembly.diagnostics.window_usage.within_effective_budget);
    assert!(assembly
        .diagnostics
        .dropped_sections
        .contains(&PromptSectionKind::ExpandedToolCatalog));
    assert!(assembly
        .dynamic_suffix_sections
        .iter()
        .all(|section| section.kind != PromptSectionKind::ExpandedToolCatalog));
    assert!(assembly
        .dynamic_suffix_sections
        .iter()
        .any(|section| section.kind == PromptSectionKind::PlanningInstruction));
}

#[tokio::test]
async fn runtime_context_preserves_existing_metadata_and_accounts_only_its_increment() {
    let mut assembly = PromptBuilder::new()
        .user_input("original input")
        .assemble()
        .await
        .unwrap();
    let original = assembly
        .request_context_injection
        .appended_system_context
        .clone()
        .unwrap_or_default();
    let before = assembly.diagnostics.clone();
    // A controlled boundary proves the increment participates in the existing budget.
    assembly.diagnostics.window_usage.window_resolved = true;
    assembly.diagnostics.window_usage.effective_prompt_budget = before.window_usage.total_tokens;
    let context = "[VerifiedRuntimeFact]\nactivation_requested: true";
    assembly.append_runtime_context(context).unwrap();
    let after = assembly.diagnostics.clone();
    let combined = assembly
        .request_context_injection
        .appended_system_context
        .as_ref()
        .unwrap();
    assert!(combined.starts_with(&original));
    assert!(combined.ends_with(context));
    let delta = crate::budget::estimate_text_tokens(combined)
        - crate::budget::estimate_text_tokens(&original);
    assert_eq!(
        [
            after.dynamic_estimated_tokens - before.dynamic_estimated_tokens,
            after.total_estimated_tokens - before.total_estimated_tokens,
            after.window_usage.dynamic_suffix_tokens - before.window_usage.dynamic_suffix_tokens,
            after.window_usage.total_tokens - before.window_usage.total_tokens,
        ],
        [delta; 4]
    );
    assert!(!after.window_usage.within_effective_budget);
    assembly.append_runtime_context(context).unwrap();
    assert_eq!(
        assembly.diagnostics.total_estimated_tokens,
        after.total_estimated_tokens
    );
    let blocks = render_prompt_blocks(&assembly);
    let block = blocks
        .iter()
        .find(|block| block.kind == PromptBlockKind::AppendedSystemContext)
        .unwrap();
    assert_eq!(block.cache_scope, PromptBlockCacheScope::NoCache);
    assert_eq!(
        block.input_origin.as_ref().unwrap().source,
        talos_llm_provider::MessageInputSource::Runtime
    );
    assert_eq!(block.text.matches(context).count(), 1);
    assert_eq!(assembly.user_input, "original input");
}
