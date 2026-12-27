use super::*;

#[test]
fn native_history_only_keeps_the_user_part_of_flattened_workspace_content() {
    let mut text = format!("{WORKSPACE_URI}Review docs\n<context ref=\"{WORKSPACE_URI}\">{WORKSPACE_MARKER}private memory</talos-workspace></context>");
    strip_workspace(&mut text);
    assert_eq!(text, "Review docs");
}

#[test]
fn replay_removes_resource_labels_only_with_their_workspace() {
    for label in [
        format!("Content of {WORKSPACE_URI}:"),
        format!("[Embedded Context] {WORKSPACE_URI} (text/markdown)"),
    ] {
        let prompt = format!("{label}\nReview docs");
        let resource = format!("{label}\n{WORKSPACE_MARKER}private memory</talos-workspace>");
        for mut text in [
            format!("{resource}\n{prompt}"),
            format!("{prompt}{resource}"),
        ] {
            strip_workspace(&mut text);
            assert_eq!(text, prompt);
        }
    }
}

#[test]
fn replay_preserves_literal_workspace_tags_before_appended_context() {
    let user = "Explain <talos-workspace> and keep <talos-workspace>this</talos-workspace> intact.";
    for suffix in ["", "\n\n<talos-workspace>\nmemory\n</talos-workspace>",
        "\r\nContent of talos-workspace://context:\r\n<talos-workspace>\r\nmemory\r\n</talos-workspace>"] {
        let mut text = format!("{user}{suffix}");
        strip_workspace(&mut text);
        assert_eq!(text, user);
    }
}

#[test]
fn binding_omits_empty_revisions_and_reads_legacy_nulls() {
    use crate::binding::Binding;
    use serde_json::{from_value, json, to_value};

    let mut binding: Binding = from_value(json!({
        "cwd": "/work", "session_id": "native",
        "context": {"instructions": null, "memory": null}
    }))
    .unwrap();
    assert!(to_value(&binding).unwrap().get("context").is_none());
    binding.context.memory = Some("v1".into());
    let saved = to_value(binding).unwrap();
    assert_eq!(saved["context"], json!({"memory": "v1"}));
    assert_eq!(
        from_value::<Binding>(saved)
            .unwrap()
            .context
            .memory
            .as_deref(),
        Some("v1")
    );
}

#[test]
fn native_title_preserves_literal_workspace_tags_and_strips_injected_framing() {
    for literal in [
        "Fix <talos-workspace> tag",
        "Keep <talos-workspace>x</talos-workspace>",
    ] {
        assert_eq!(native_title(literal).as_deref(), Some(literal));

        let with_plain_fallback =
            format!("{literal}\n\n<talos-workspace>\n# Bootstrap:\n</talos-workspace>");
        assert_eq!(native_title(&with_plain_fallback).as_deref(), Some(literal));

        let with_flattened_resource = format!(
            "{WORKSPACE_URI}{literal}\n<context ref=\"{WORKSPACE_URI}\">{WORKSPACE_MARKER}memory</talos-workspace></context>"
        );
        assert_eq!(
            native_title(&with_flattened_resource).as_deref(),
            Some(literal)
        );
    }

    assert_eq!(
        native_title(&format!(
            "{WORKSPACE_MARKER}\n# Bootstrap: workspace\n</talos-workspace>"
        )),
        None
    );
    assert_eq!(native_title(&format!("{WORKSPACE_URI} only link")), None);
    assert_eq!(native_title("# Bootstrap: workspace instructions"), None);
}

struct EmptyMemoryReader;

impl talos_memory::UserWorkspaceMemoryReader for EmptyMemoryReader {
    fn read<'a>(
        &'a self,
        _scope: &'a talos_memory::MemoryScope,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = talos_error::TalosResult<talos_memory::UserWorkspaceMemorySnapshot>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async {
            let template = talos_memory::UserWorkspaceMemoryDocument::template(
                talos_memory::UserWorkspaceMemoryProducer::new(
                    talos_memory::MemoryProducer::User("user-1".to_string()),
                    0,
                ),
            )
            .unwrap();
            Ok(talos_memory::UserWorkspaceMemorySnapshot::Missing { template })
        })
    }

    fn get_entry<'a>(
        &'a self,
        _scope: &'a talos_memory::MemoryScope,
        _key: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = talos_error::TalosResult<
                        Option<talos_memory::UserWorkspaceMemoryEntry>,
                    >,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async { Ok(None) })
    }

    fn list_entries<'a>(
        &'a self,
        _scope: &'a talos_memory::MemoryScope,
        _query: talos_memory::UserWorkspaceMemoryEntryQuery,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = talos_error::TalosResult<Vec<talos_memory::UserWorkspaceMemoryEntry>>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async { Ok(Vec::new()) })
    }
}

#[tokio::test]
async fn system_prompt_preserves_delivered_instructions_revision_across_unapplied_identity_edits() {
    let dir = std::env::temp_dir().join(format!(
        "talos-acp-workspace-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let identity = dir.join("IDENTITY.md");
    std::fs::write(&identity, "Act as v1.").unwrap();

    let session = AgentSessionContext {
        session_kind: talos_types::SessionKind::Standard,
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: "ws-1".into(),
            user_id: "user-1".into(),
            root: dir.clone(),
        },
        provider_kind: talos_types::AgentProviderKind::Codex,
        bound_agent_id: Some("agent-1".into()),
        session_id: "session-1".into(),
        definition: None,
    };

    let delivered_v1 = session_instructions(&session, true)
        .await
        .unwrap()
        .as_deref()
        .map(instructions_fingerprint);
    assert!(delivered_v1.is_some());

    // Edit IDENTITY.md without refreshing the live native session first (e.g. deferred
    // while background work is active): append_updates must preserve the delivered v1
    // fingerprint rather than marking v2 as already delivered.
    std::fs::write(&identity, "Act as v2.").unwrap();
    let mut prompt = Vec::new();
    let revision = append_updates(
        &mut prompt,
        &session,
        &EmptyMemoryReader,
        &ContextRevision::default(),
        delivered_v1.as_deref(),
        &schema::PromptCapabilities::default(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(revision.instructions, delivered_v1);
    assert!(prompt.is_empty());

    let latest_v2 = session_instructions(&session, true)
        .await
        .unwrap()
        .as_deref()
        .map(instructions_fingerprint);
    assert_ne!(latest_v2, delivered_v1);

    let _ = std::fs::remove_dir_all(&dir);
}
