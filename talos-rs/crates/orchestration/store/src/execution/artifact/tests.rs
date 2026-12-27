use super::{ErrorCode, SqliteExecutionStore};

#[tokio::test]
async fn artifact_publication_requires_a_public_session_and_its_matching_agent() {
    use talos_types::{ArtifactPublishRequest, ArtifactTarget};

    let directory = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&directory.path().join("execution.sqlite"))
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO agents(agent_id,user_id,conversation_session_id) VALUES('a','u','home');
         INSERT INTO sessions(session_key,user_id,provider_kind,kind,settings)
         VALUES('home','u','pi','primary','{}'),('ordinary','u','pi','standard','{}'),
               ('missing','u','pi','primary','{}'),('private','u','pi','work','{}');
         INSERT INTO agent_work(work_id,owner_id,request_id,current_root,objective,updated_at)
         VALUES('task','a','request','private','test',1);
         INSERT INTO agent_work_roots VALUES('private','task','a');",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    let request = |id: &str| ArtifactPublishRequest {
        target: ArtifactTarget::Talos {
            session_id: id.into(),
        },
        client_request_id: "publish".into(),
        filename: "output.txt".into(),
        title: None,
        delivery_group: None,
    };
    for (id, agent) in [("ordinary", None), ("home", Some("a"))] {
        let destination = store
            .artifact_destination("user:u", &request(id))
            .await
            .unwrap();
        assert_eq!(destination.agent_id.as_deref(), agent);
    }
    for id in ["private", "missing"] {
        assert!(store
            .artifact_destination("user:u", &request(id))
            .await
            .unwrap_err()
            .is_code(ErrorCode::ResourceNotFound));
    }
}
