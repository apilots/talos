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

#[tokio::test]
async fn merged_primary_keeps_published_files_and_readable_origin_only_while_inherited() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteExecutionStore::open(&dir.path().join("execution.sqlite"))
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO agents(agent_id,user_id,conversation_session_id)
           VALUES('source','u','old'),('target','u','new');
         INSERT INTO sessions(session_key,user_id,provider_kind,kind,settings)
           VALUES('old','u','pi','primary','{}'),('new','u','pi','primary','{}');
         INSERT INTO artifacts(artifact_id,owner_user_id,session_id,generation,agent_id)
           VALUES('doc','u','old',0,'source');
         INSERT INTO artifact_revisions(artifact_id,revision,owner_user_id,file_id,created_at)
           VALUES('doc',1,'u','file',1);
         INSERT INTO artifact_outputs VALUES('u','old',0,1);
         UPDATE sessions SET read_only=1 WHERE session_key='old';
         UPDATE agents SET retired=1, merged_into_agent_id='target' WHERE agent_id='source';",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    for inherited in [true, false] {
        let files = store.session_artifact_files("new").await.unwrap();
        assert_eq!(files.contains("file"), inherited);
        let (page, _) = store.artifact_page("u", &Default::default()).await.unwrap();
        let origin = &page.data[0].origin;
        assert_eq!(origin.session_id.as_deref(), inherited.then_some("old"));
        assert_eq!(origin.agent_id.as_deref(), inherited.then_some("source"));
        if inherited {
            sqlx::query("UPDATE agents SET retired=1 WHERE agent_id='target'")
                .execute(&store.pool)
                .await
                .unwrap();
        }
    }
}
