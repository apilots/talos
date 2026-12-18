//! Forward Session checkout requests to the owning Worker.
use super::SessionService;
use talos_error::TalosResult;
use talos_store::session::SessionRecord;
use talos_types::{WorktreeCommand, WorktreeRequest};

impl SessionService {
    pub(crate) async fn worktree_updates(
        &self,
        record: &SessionRecord,
        command: WorktreeCommand,
        operation_id: String,
    ) -> TalosResult<agent_protocol::WorktreeUpdateStream> {
        self.worktree_updates_for_session(record.id.clone(), record, command, operation_id)
            .await
    }

    pub(crate) async fn run_worktree_command(
        &self,
        record: &SessionRecord,
        command: WorktreeCommand,
        operation_id: String,
    ) -> TalosResult<talos_types::WorktreeResult> {
        self.run_worktree_command_for_session(record.id.clone(), record, command, operation_id)
            .await
    }

    pub(crate) async fn worker_worktree_binding(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<Option<talos_types::SessionWorktreeBinding>> {
        self.read_worktree_binding(record, WorktreeCommand::Verify)
            .await
    }

    pub(crate) async fn worker_worktree_snapshot(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<Option<talos_types::SessionWorktreeBinding>> {
        self.read_worktree_binding(record, WorktreeCommand::Read)
            .await
    }

    async fn read_worktree_binding(
        &self,
        record: &SessionRecord,
        command: WorktreeCommand,
    ) -> TalosResult<Option<talos_types::SessionWorktreeBinding>> {
        if let Some(binding) = self
            .read_session_worktree_binding(record.id.clone(), record, command.clone())
            .await?
        {
            return Ok(Some(binding));
        }
        if let talos_store::session::SessionTreeIdentity::Subagent {
            tree_root_session_id,
            ..
        } = &record.tree_identity
        {
            if let Some(root_record) = self.load_record(tree_root_session_id).await? {
                return self
                    .read_session_worktree_binding(root_record.id.clone(), &root_record, command)
                    .await;
            }
            return self
                .read_session_worktree_binding(tree_root_session_id.clone(), record, command)
                .await;
        }
        Ok(None)
    }

    async fn read_session_worktree_binding(
        &self,
        session_id: String,
        record: &SessionRecord,
        command: WorktreeCommand,
    ) -> TalosResult<Option<talos_types::SessionWorktreeBinding>> {
        Ok(self
            .run_worktree_command_for_session(session_id, record, command, String::new())
            .await?
            .binding)
    }

    async fn worktree_updates_for_session(
        &self,
        session_id: String,
        record: &SessionRecord,
        command: WorktreeCommand,
        operation_id: String,
    ) -> TalosResult<agent_protocol::WorktreeUpdateStream> {
        let directory = self.resolve_unbound_directory(record).await?;
        self.worker_environment(&record.execution_node_id, &record.user_id)
            .await?
            .worktree(
                Self::environment_context(&record.user_id, Some(record.workspace_id.clone())),
                WorktreeRequest {
                    session_id,
                    operation_id,
                    directory,
                    caller: None,
                    command,
                },
            )
            .await
    }

    async fn run_worktree_command_for_session(
        &self,
        session_id: String,
        record: &SessionRecord,
        command: WorktreeCommand,
        operation_id: String,
    ) -> TalosResult<talos_types::WorktreeResult> {
        use futures_util::StreamExt;
        let mut updates = self
            .worktree_updates_for_session(session_id, record, command, operation_id)
            .await?;
        while let Some(update) = updates.next().await {
            if let talos_types::WorktreeUpdate::Completed(result) = update? {
                return Ok(result);
            }
        }
        Err(talos_error::TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Worker worktree operation ended without a result.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{with_worker_environment, NoopAgentCoordinator};
    use std::path::PathBuf;
    use std::sync::{Arc, RwLock};
    use talos_config::TalosPaths;
    use talos_store::{
        project::StorageProjectStore,
        session::{DatabaseSessionStore, SessionStore, SessionTreeIdentity},
    };
    use talos_types::{AgentPath, AgentTurnRef, SessionKind, SessionWorktreeBinding, TalosConfig};

    fn git(dir: &std::path::Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {:?} failed", args);
    }

    #[tokio::test]
    async fn subagent_resolve_working_directory_prefers_child_binding_over_root_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let repo = base.join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(
            &repo,
            &["init", "--quiet", "--template=", "--initial-branch=main"],
        );
        std::fs::write(repo.join("README.md"), "base").unwrap();
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "--quiet", "-m", "init"]);

        let root_wt = base.join("root-wt");
        let child_wt = base.join("child-wt");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                "root-br",
                root_wt.to_str().unwrap(),
            ],
        );
        git(
            &repo,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                "child-br",
                child_wt.to_str().unwrap(),
            ],
        );

        let home = base.join(".talos");
        let worker_store = Arc::new(
            talos_agent_store::WorkerExecutionStore::open(&base.join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let worker_config = Arc::new(RwLock::new(
            TalosConfig::default().with_runtime_paths(TalosPaths::from_home(home.clone())),
        ));
        let coordinator = with_worker_environment(
            Arc::new(NoopAgentCoordinator),
            Arc::new(
                talos_worker::manager::Manager::new(worker_config, Some(home)).with_worktrees(
                    Arc::new(talos_worker::workspace::WorkerWorktreeService::new(
                        worker_store.clone(),
                        base.join(".talos"),
                    )),
                ),
            ),
        );

        let storage = talos_store::in_memory_storage().await.unwrap();
        let session_store = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
        let project_store = Arc::new(StorageProjectStore::new(storage).await.unwrap());
        let service = SessionService::new(
            session_store.clone(),
            project_store,
            TalosConfig::default(),
            coordinator,
        );

        let source = talos_types::talos::SessionSource::http();
        let root_record = SessionRecord {
            id: "root-session".into(),
            session_kind: SessionKind::Standard,
            agent_id: "default".into(),
            execution_node_id: "embedded".into(),
            tree_identity: SessionTreeIdentity::Primary,
            workspace_id: "default".into(),
            title: "Root".into(),
            user_id: "alice".into(),
            source_type: source.source_type,
            source_provider: source.source_provider,
            channel_id: None,
            thread_id: None,
            environment: None,
            created_at: 1,
            last_activity: 1,
            message_count: 0,
            latest_turn_seq: 0,
            memory_processed_until_event_seq: 0,
            usage: Default::default(),
            conf: Default::default(),
            project_id: None,
            current_directory: Some(repo.clone()),
            pinned: false,
        };
        session_store
            .insert_session_record(&root_record)
            .await
            .unwrap();

        let mut isolated_child = root_record.clone();
        isolated_child.id = "child-isolated".into();
        isolated_child.tree_identity = SessionTreeIdentity::Subagent {
            parent: AgentTurnRef::new("root-session", "t0"),
            tree_root_session_id: "root-session".into(),
            path: AgentPath::root().join("swarm_1_worker").unwrap(),
        };
        session_store
            .insert_session_record(&isolated_child)
            .await
            .unwrap();

        let mut inherit_child = root_record.clone();
        inherit_child.id = "child-inherit".into();
        inherit_child.tree_identity = SessionTreeIdentity::Subagent {
            parent: AgentTurnRef::new("root-session", "t0"),
            tree_root_session_id: "root-session".into(),
            path: AgentPath::root().join("swarm_1_verifier").unwrap(),
        };
        session_store
            .insert_session_record(&inherit_child)
            .await
            .unwrap();

        let git_dir = |wt: &std::path::Path| -> SessionWorktreeBinding {
            let dot_git = std::fs::read_to_string(wt.join(".git")).unwrap();
            let git_dir = PathBuf::from(dot_git.trim().strip_prefix("gitdir: ").unwrap())
                .canonicalize()
                .unwrap();
            SessionWorktreeBinding {
                checkout_root: wt.to_path_buf(),
                git_directory: git_dir,
                git_common_directory: repo.join(".git"),
            }
        };

        worker_store
            .claim_worktree("alice", "root-session", &git_dir(&root_wt))
            .await
            .unwrap();
        worker_store
            .claim_worktree("alice", "child-isolated", &git_dir(&child_wt))
            .await
            .unwrap();

        assert_eq!(
            service
                .resolve_working_directory(&isolated_child)
                .await
                .unwrap(),
            Some(child_wt)
        );
        assert_eq!(
            service
                .resolve_working_directory(&inherit_child)
                .await
                .unwrap(),
            Some(root_wt)
        );
    }
}
