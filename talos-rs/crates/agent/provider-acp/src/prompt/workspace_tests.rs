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
