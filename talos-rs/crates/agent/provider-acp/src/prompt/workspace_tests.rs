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
