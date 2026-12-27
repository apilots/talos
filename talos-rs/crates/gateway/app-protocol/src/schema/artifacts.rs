use super::typescript;

fn declarations() -> Vec<(String, String)> {
    typescript::declarations!(
        crate::requests::ArtifactPublishParams,
        talos_types::ArtifactTarget,
        talos_types::ArtifactPublishRequest,
        talos_types::ArtifactPublishResponse,
        talos_types::ArtifactPublishStatus,
        talos_types::ArtifactListRequest,
        talos_types::ArtifactListResponse,
        talos_types::ArtifactProjectState,
        talos_types::ArtifactStatus,
        talos_types::ArtifactEntry,
        talos_types::ArtifactOccurrence,
        talos_types::ArtifactOrigin,
        talos_types::ArtifactMedia,
        talos_types::ArtifactProducer,
    )
}

pub(super) fn imports() -> String {
    typescript::imports("artifacts", declarations())
}

pub fn generate_typescript() -> String {
    typescript::generate(declarations(), "FileInfo")
}
