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
