use super::typescript;

fn declarations() -> Vec<(String, String)> {
    typescript::declarations!(
        talos_types::FilePreviewDocument,
        talos_types::FilePreviewDocumentUnavailable,
        talos_types::FilePreviewSource,
        talos_types::FilePreviewMetadata,
        talos_types::FilePreviewPrepareRequest,
        talos_types::FilePreviewDescriptor,
        talos_types::FilePreviewReadRequest,
        talos_types::FilePreviewContent,
        talos_types::FilePreviewCloseRequest,
        talos_types::FilePreviewCloseResponse,
    )
}

pub(super) fn imports() -> String {
    typescript::imports("file-preview", declarations())
}

pub fn generate_typescript() -> String {
    typescript::generate(declarations(), "")
}
