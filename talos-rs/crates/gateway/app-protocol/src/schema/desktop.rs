use super::typescript;

fn declarations() -> Vec<(String, String)> {
    typescript::declarations!(
        talos_types::DesktopMediaFrame,
        talos_types::DesktopStreamOpen,
        talos_types::DesktopStreamSend,
        talos_types::DesktopStreamClose,
        talos_types::DesktopComputerIdentityResponse,
        talos_types::DesktopComputerEnrollParams,
        talos_types::DesktopViewGrant,
        talos_types::DesktopOpenRequest,
    )
}

pub(super) fn imports() -> String {
    typescript::imports("desktop", declarations())
}

pub fn generate_typescript() -> String {
    typescript::generate(declarations(), "BrowserInputMode, NodeSystemInfo")
}
