use super::*;
use agent_client_protocol::v2::schema::{
    self, Diff, DiffChange, DiffChangeOperation, DiffPathChange, SessionUpdate, ToolCallContent,
    ToolCallStatus, ToolCallUpdate,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use talos_agent::AgentEventPipeline;
use talos_agent_api::{AgentEventPayload, AgentTurnRef, AgentTurnStarted};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let path = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct DummyMemory;

impl talos_memory::UserWorkspaceMemoryReader for DummyMemory {
    fn read<'a>(
        &'a self,
        _scope: &'a talos_memory::MemoryScope,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = talos_error::TalosResult<talos_memory::UserWorkspaceMemorySnapshot>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async { unreachable!("unused in files tests") })
    }

    fn get_entry<'a>(
        &'a self,
        _scope: &'a talos_memory::MemoryScope,
        _key: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = talos_error::TalosResult<
                        Option<talos_memory::UserWorkspaceMemoryEntry>,
                    >,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async { Ok(None) })
    }

    fn list_entries<'a>(
        &'a self,
        _scope: &'a talos_memory::MemoryScope,
        _query: talos_memory::UserWorkspaceMemoryEntryQuery,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = talos_error::TalosResult<Vec<talos_memory::UserWorkspaceMemoryEntry>>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async { Ok(Vec::new()) })
    }
}

type SavedLibrary = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

fn test_harness(
    workspace_root: PathBuf,
) -> (crate::AcpProvider, AgentSessionContext, SavedLibrary) {
    let library: SavedLibrary = Arc::new(Mutex::new(Vec::new()));
    let saved = library.clone();
    let save_file: SaveFile = Arc::new(move |_context, file, _mime| {
        let saved = saved.clone();
        Box::pin(async move {
            let bytes = file.bytes.to_vec();
            let size_bytes = bytes.len() as u64;
            let mime_type = if file.filename.ends_with(".png") {
                "image/png"
            } else if file.filename.ends_with(".md") {
                "text/markdown"
            } else {
                "text/plain"
            };
            let mut guard = saved.lock().unwrap();
            let index = guard.len();
            guard.push((file.filename.clone(), bytes));
            Ok(FileInfo {
                file_id: format!("lib-{index}-{}", file.filename),
                scope: talos_types::FileScope::Personal,
                original_filename: file.filename,
                mime_type: mime_type.into(),
                size_bytes,
                tags: Vec::new(),
                metadata: std::collections::BTreeMap::new(),
                created_at: 0,
                updated_at: 0,
            })
        })
    });
    let provider = crate::AcpProvider::new(
        crate::AcpProviderParams {
            host: None,
            session_artifacts: false,
            provider_id: "fixture".into(),
            command: PathBuf::from("/bin/echo"),
            args: vec![],
            env: BTreeMap::new(),
            state_root: workspace_root.join(".state"),
            binding_store: Arc::new(crate::InMemoryAcpBindingStore::new()),
            attachment_reader: Arc::new(|_| {
                Err(TalosError::new(ErrorCode::InvalidRequest, "unused"))
            }),
            save_file,
            file_limits: Default::default(),
            memory_reader: Arc::new(DummyMemory),
        },
        crate::PermissionMapping::FixedFullAccess,
    )
    .unwrap();
    let context = AgentSessionContext {
        session_kind: talos_types::SessionKind::Standard,
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: "ws-1".into(),
            user_id: "user-1".into(),
            root: workspace_root,
        },
        provider_kind: talos_types::AgentProviderKind::Codex,
        bound_agent_id: Some("agent-1".into()),
        session_id: "session-1".into(),
        definition: None,
    };
    (provider, context, library)
}

#[tokio::test]
async fn authorized_additions_match_disk_bytes_in_library_without_directory_scans() {
    let dir = TempDir::new("talos-acp-files-auth");
    let ws = dir.0.join("ws");
    std::fs::create_dir_all(ws.join("reports")).unwrap();

    let md_disk = ws.join("reports/summary.md");
    let md_bytes = b"# Report\nDisk and library bytes match \xF0\x9F\x9A\x80\n".to_vec();
    std::fs::write(&md_disk, &md_bytes).unwrap();

    let png_disk = ws.join("chart.png");
    let png_bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x01];
    std::fs::write(&png_disk, &png_bytes).unwrap();

    // Unrelated file on disk must never be scanned or published.
    std::fs::write(ws.join("untracked.txt"), b"should not be scanned").unwrap();

    let (provider, context, library) = test_harness(ws.clone());
    let (pipeline, events, _rx) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session-1", "turn-1"));
    let _admission = pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let mut output = crate::output::TurnOutput::new(events);

    let add_change = |path: &Path| {
        DiffChange::new(DiffChangeOperation::Add(DiffPathChange::new(
            path.to_path_buf(),
        )))
    };
    let tool = ToolCallUpdate::new("write-1")
        .status(ToolCallStatus::Completed)
        .content(vec![ToolCallContent::Diff(Box::new(Diff::new(vec![
            add_change(&md_disk),
            add_change(&png_disk),
            // Duplicate path across diff entries must only publish once.
            add_change(Path::new("reports/summary.md")),
        ])))]);
    output
        .update(
            Some((&provider.inner, &context)),
            SessionUpdate::ToolCallUpdate(tool),
        )
        .await
        .unwrap();
    output
        .import_workspace_files(&provider.inner, &context)
        .await
        .unwrap();

    let saved = library.lock().unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0].0, "summary.md");
    assert_eq!(saved[0].1, std::fs::read(&md_disk).unwrap());
    assert_eq!(saved[1].0, "chart.png");
    assert_eq!(saved[1].1, std::fs::read(&png_disk).unwrap());
}

#[tokio::test]
async fn missing_diff_metadata_and_non_completed_additions_do_not_publish() {
    let dir = TempDir::new("talos-acp-files-nodiff");
    let ws = dir.0.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let note = ws.join("note.txt");
    std::fs::write(&note, b"disk bytes").unwrap();

    let (provider, context, library) = test_harness(ws.clone());
    let (pipeline, events, _rx) =
        AgentEventPipeline::fresh(AgentTurnRef::new("session-1", "turn-1"));
    let _admission = pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let mut output = crate::output::TurnOutput::new(events);

    // 1. Completed tool without Diff metadata.
    output
        .update(
            Some((&provider.inner, &context)),
            SessionUpdate::ToolCallUpdate(
                ToolCallUpdate::new("tool-no-diff")
                    .status(ToolCallStatus::Completed)
                    .content(vec![ToolCallContent::Content(Box::new(
                        schema::Content::new(schema::ContentBlock::from("wrote note.txt")),
                    ))]),
            ),
        )
        .await
        .unwrap();

    // 2. Completed tool with Modify (not Add).
    output
        .update(
            Some((&provider.inner, &context)),
            SessionUpdate::ToolCallUpdate(
                ToolCallUpdate::new("tool-modify")
                    .status(ToolCallStatus::Completed)
                    .content(vec![ToolCallContent::Diff(Box::new(Diff::new(vec![
                        DiffChange::new(DiffChangeOperation::Modify(DiffPathChange::new(
                            note.clone(),
                        ))),
                    ])))]),
            ),
        )
        .await
        .unwrap();

    // 3. In-progress or failed Add tool.
    output
        .update(
            Some((&provider.inner, &context)),
            SessionUpdate::ToolCallUpdate(
                ToolCallUpdate::new("tool-failed")
                    .status(ToolCallStatus::Failed)
                    .content(vec![ToolCallContent::Diff(Box::new(Diff::new(vec![
                        DiffChange::new(DiffChangeOperation::Add(DiffPathChange::new(note))),
                    ])))]),
            ),
        )
        .await
        .unwrap();

    output
        .import_workspace_files(&provider.inner, &context)
        .await
        .unwrap();

    assert!(library.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rejected_paths_never_publish_to_library() {
    let dir = TempDir::new("talos-acp-files-reject");
    let ws = dir.0.join("ws");
    let outside = dir.0.join("outside.txt");
    std::fs::create_dir_all(ws.join(".hidden")).unwrap();
    std::fs::create_dir_all(ws.join("agents")).unwrap();
    std::fs::create_dir_all(ws.join("sessions")).unwrap();
    std::fs::write(&outside, b"secret outside").unwrap();
    std::fs::write(ws.join(".secret.txt"), b"hidden").unwrap();
    std::fs::write(ws.join(".hidden/note.md"), b"hidden dir").unwrap();
    std::fs::write(ws.join("IDENTITY.md"), b"identity").unwrap();
    std::fs::write(ws.join("MEMORY.md"), b"memory").unwrap();
    std::fs::write(ws.join("agents/guide.md"), b"internal").unwrap();
    std::fs::write(ws.join("sessions/data.json"), b"{}").unwrap();
    std::fs::write(ws.join("profile.json"), b"{}").unwrap();
    std::fs::write(ws.join("script.rs"), b"fn main() {}").unwrap();

    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, ws.join("link.txt")).unwrap();

    let (provider, context, library) = test_harness(ws.clone());
    let mut files = TurnFiles::default();

    let mut rejected = vec![
        PathBuf::from("../outside.txt"),
        outside,
        ws.join(".secret.txt"),
        ws.join(".hidden/note.md"),
        ws.join("IDENTITY.md"),
        ws.join("MEMORY.md"),
        ws.join("agents/guide.md"),
        ws.join("sessions/data.json"),
        ws.join("profile.json"),
        ws.join("script.rs"),
        ws.join("missing.txt"),
    ];
    #[cfg(unix)]
    rejected.push(ws.join("link.txt"));

    for path in rejected {
        assert_eq!(
            files
                .workspace_file(&provider.inner, &context, &path)
                .await
                .unwrap(),
            None,
            "path must be rejected: {}",
            path.display()
        );
    }

    assert!(library.lock().unwrap().is_empty());
}
