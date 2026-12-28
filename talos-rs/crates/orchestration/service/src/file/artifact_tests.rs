use crate::{file::Publisher, test_support::service_fixture::*};
use talos_types::*;

fn request(session: &str, key: &str) -> ArtifactPublishRequest {
    ArtifactPublishRequest {
        target: ArtifactTarget::Talos {
            session_id: session.into(),
        },
        filename: "chart.png".into(),
        client_request_id: key.into(),
        title: Some("Chart".into()),
        delivery_group: None,
    }
}

fn image() -> crate::FileByteStream {
    Box::pin(stream::iter([Ok(Bytes::from_static(
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
    ))]))
}

#[tokio::test]
async fn publish_before_first_turn_is_immediately_listed_and_previewable() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("author");
    service
        .create_http_session(&actor, "scratch")
        .await
        .unwrap();
    let publish = request("scratch", "send");
    let result = service
        .publish_artifact(Publisher::User(&actor), publish.clone(), image())
        .await
        .unwrap();
    let retry = service
        .publish_artifact(Publisher::User(&actor), publish, image())
        .await
        .unwrap();
    assert_eq!(result, retry);
    let viewer = Actor::regular("author");
    let page = service
        .list_artifacts(
            &viewer,
            ArtifactListRequest {
                session_id: Some("scratch".into()),
                without_project: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.data.len(), 1);
    let entry = &page.data[0];
    assert_eq!(entry.artifact_id, result.artifact_id);
    let details = ArtifactListRequest {
        file_id: Some(result.file_id.clone()),
        ..Default::default()
    };
    let lookup = service
        .list_artifacts(&viewer, details.clone())
        .await
        .unwrap();
    assert_eq!(lookup.data.len(), 1);
    assert_eq!(lookup.data[0].artifact_id, entry.artifact_id);
    assert_eq!(lookup.data[0].origin, entry.origin);
    let unrelated = ArtifactListRequest {
        file_id: Some("unrelated".into()),
        ..Default::default()
    };
    let unmatched = service.list_artifacts(&viewer, unrelated).await.unwrap();
    assert!(unmatched.data.is_empty());
    let other = Actor::regular("other");
    let hidden = service
        .list_artifacts(&other, details.clone())
        .await
        .unwrap();
    assert!(hidden.data.is_empty());
    assert_eq!(
        entry.origin,
        ArtifactOrigin {
            session_id: Some("scratch".into()),
            generation: Some(0),
            project_id: None,
            agent_id: None,
            turn_id: None,
            tool_call_id: None,
            work_id: None
        }
    );
    let legacy = service
        .files
        .list(
            &viewer,
            FileListRequest {
                session_id: Some("scratch".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(legacy.data, vec![entry.file.clone().unwrap()]);
    let preview = service
        .prepare_file_preview(
            &viewer,
            FilePreviewPrepareRequest {
                source: FilePreviewSource::File {
                    node_id: None,
                    file_id: result.file_id.clone(),
                },
            },
        )
        .await
        .unwrap();
    let content = service
        .read_file_preview(
            &viewer,
            FilePreviewReadRequest {
                preview_id: preview.preview_id,
                resource_path: preview.entry_path,
                offset: 1,
                limit: 3,
            },
        )
        .await
        .unwrap();
    assert_eq!(&content.data[..], b"PNG");
    service
        .files
        .delete(
            &actor,
            FileDeleteRequest {
                file_id: result.file_id,
            },
        )
        .await
        .unwrap();
    let page = service
        .list_artifacts(
            &viewer,
            ArtifactListRequest {
                session_id: Some("scratch".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.data[0].status, ArtifactStatus::Deleted);
    let lookup = service.list_artifacts(&viewer, details).await.unwrap();
    assert!(lookup.data.is_empty());
}

#[tokio::test]
async fn shared_server_publishes_to_two_owners_and_keeps_project_origin() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let folder = tempfile::tempdir().unwrap();
    for account in ["alice", "bob"] {
        let actor = Actor::regular(account);
        let project = service
            .create_project(
                &actor,
                ProjectCreateRequest {
                    node_id: None,
                    name: "Photos".into(),
                    directory: folder.path().canonicalize().unwrap(),
                },
            )
            .await
            .unwrap();
        let mut params = create_session_params(account, request_source(), None);
        params.project_id = Some(project.project_id.clone());
        service.create_session(&actor, params).await.unwrap();
        let result = service
            .publish_artifact(
                Publisher::LocalServer("host"),
                request(account, account),
                image(),
            )
            .await
            .unwrap();
        let listing = service
            .list_artifacts(
                &actor,
                ArtifactListRequest {
                    project_id: Some(project.project_id.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(listing.data.len(), 1);
        assert_eq!(
            listing.data[0].origin.project_id.as_ref(),
            Some(&project.project_id)
        );
        assert_eq!(
            listing.data[0].file.as_ref().unwrap().file_id,
            result.file_id
        );
    }
}
