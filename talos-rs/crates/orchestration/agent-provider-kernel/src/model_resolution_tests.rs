use super::*;

#[tokio::test]
async fn cached_kernel_session_uses_current_host_model_metadata() {
    let root = tempfile::tempdir().unwrap();
    let model = Arc::new(TextProvider {
        requests: Some(Mutex::new(Vec::new())),
        ..Default::default()
    });
    let mut params = provider_params(root.path(), Arc::new(FileKernelSessionArtifactStore));
    params.llm_provider_router = Arc::new(StaticRouter(model.clone()));
    let mut metadata = context(AgentTurnRef::new("session-1", "turn-1"), root.path()).model;
    metadata.model.reasoning = true;
    metadata.model.reasoning_efforts = Some(vec![talos_types::ReasoningEffort::High]);
    let catalog = Arc::new(std::sync::RwLock::new(metadata));
    let provider = KernelAgentProvider::new(params)
        .unwrap()
        .with_model_resolver(Arc::new({
            let catalog = catalog.clone();
            move |_| Ok(catalog.read().unwrap().clone())
        }));
    let journal = Arc::new(
        talos_store::execution::WorkerExecutionStore::open(&root.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let harness = create_agent_harness("agent-1".into(), provider, journal);
    let mut outcomes = Vec::new();
    for turn_id in ["turn-1", "turn-2"] {
        let mut context = context(AgentTurnRef::new("session-1", turn_id), root.path());
        context.model_selection.reasoning_effort = Some(talos_types::ReasoningEffort::High);
        let mut input = user_message();
        input.turn_id = turn_id.into();
        let execution = harness
            .start(AgentRunParams {
                context,
                input,
                intent: talos_agent::AgentRunIntent::Start,
                subagent_limit: None,
                command: None,
                automation_origin: None,
            })
            .await
            .unwrap();
        execution.admission.permit.consume().await.unwrap();
        let mut events = execution.events;
        let (settlement, ()) = tokio::join!(execution.settlement.recv(), async {
            while events.recv().await.is_some() {}
        });
        let AgentRunSettlement::Finished { result, .. } = settlement.unwrap() else {
            panic!("Model resolution must settle the admitted Turn");
        };
        outcomes.push(result.err().map(|error| error.error_code()));
        catalog.write().unwrap().model.reasoning_efforts =
            Some(vec![talos_types::ReasoningEffort::Medium]);
    }
    let efforts: Vec<_> = model
        .requests
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.reasoning_effort)
        .collect();
    assert_eq!(
        (outcomes, efforts),
        (
            vec![None, Some(talos_error::ErrorCode::InvalidRequest)],
            vec![Some(talos_types::ReasoningEffort::High)]
        )
    );
}
