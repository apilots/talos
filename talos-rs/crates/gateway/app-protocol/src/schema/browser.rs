use super::typescript;

fn declarations() -> Vec<(String, String)> {
    typescript::declarations!(
        talos_types::BrowserAction,
        talos_types::BrowserTabAction,
        talos_types::BrowserHostRequest,
        talos_types::BrowserHostOperation,
        talos_types::BrowserHostResponse,
        talos_types::BrowserHostElement,
        talos_types::BrowserHostPage,
        talos_types::BrowserHostTab,
        talos_types::BrowserHostCancel,
        talos_types::BrowserHostUpload,
        talos_types::BrowserHostFile,
        talos_types::BrowserDownloadReceipt,
        talos_types::BrowserLinkOpenDestination,
        talos_types::BrowserPreferencesConfig,
    )
}

pub(super) fn imports() -> String {
    typescript::imports("browser", declarations())
}

pub fn generate_typescript() -> String {
    typescript::generate(declarations(), "AgentTurnRef, BrowserTargetKind")
}
