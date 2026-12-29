use super::typescript;

fn declarations() -> Vec<(String, String)> {
    typescript::declarations!(
        talos_types::NativeWorktreeRecovery,
        talos_types::WorktreeSwitch,
        talos_types::WorktreeSwitchState,
        talos_types::WorktreeSwitchStatus,
        talos_types::GitWorktreeRequest,
        talos_types::GitWorktreeRemovalState,
        talos_types::GitWorktreeRemoval,
        talos_types::GitWorktreeResponse,
        talos_types::WorktreeEntry,
        talos_types::GitCheckoutRequest,
        talos_types::GitCheckoutSource,
        talos_types::GitCheckoutResponse,
        talos_types::GitCheckoutContext,
        talos_types::GitBranchRef,
        talos_types::GitBranchKind,
        talos_types::GitPrMergeMethod,
        talos_types::GitConfig,
        talos_types::WorktreeConfig,
        talos_types::WorktreeInventoryListRequest,
        talos_types::WorktreeInventoryState,
        talos_types::WorktreeInventorySession,
        talos_types::WorktreeInventoryItem,
        talos_types::WorktreeInventoryRepo,
        talos_types::WorktreeInventoryListResponse,
        talos_types::WorktreeInventoryRemoveRequest,
        talos_types::WorktreeInventoryRemoveResponse,
    )
}

pub(super) fn imports() -> String {
    typescript::imports("git", declarations())
}

pub fn generate_typescript() -> String {
    typescript::generate(declarations(), "UserActionResponse")
}
