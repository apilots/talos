use super::typescript;

fn declarations() -> Vec<(String, String)> {
    typescript::declarations!(
        talos_types::UserActionState,
        talos_types::DynamicToolResultParams,
        talos_types::DynamicToolResult,
        talos_types::QuestionParams,
        talos_types::QuestionOption,
        talos_types::QuestionAnswer,
        talos_types::UserFormParams,
        talos_types::UserFormField,
        talos_types::UserFormFieldKind,
        talos_types::UserFormTextFormat,
        talos_types::UserFormOption,
        talos_types::UserFormNumber,
        talos_types::UserFormResponse,
        talos_types::UserFormValue,
        talos_types::SandboxApprovalParams,
        talos_types::SandboxApprovalReason,
        talos_types::SandboxApprovalPresentation,
        talos_types::SandboxFileOperation,
        talos_types::SandboxApprovalDecision,
    )
}

pub(super) fn imports() -> String {
    typescript::imports("user-action", declarations())
}

pub fn generate_typescript() -> String {
    typescript::generate(declarations(), "SessionSendInput")
}
