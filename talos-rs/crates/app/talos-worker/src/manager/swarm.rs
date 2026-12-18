//! Authenticated environment ingress; the physical Worker owns the engine.

macro_rules! swarm_entrypoints {
    ($($method:ident: $request:ty => $response:ty = $operation:ident,)*) => {
        $(
            fn $method(
                &self,
                context: WorkerEnvironmentContext,
                request: $request,
            ) -> AgentFuture<'_, TalosResult<$response>> {
                Box::pin(async move {
                    let actor = actor(&context)?;
                    let workspace = context.workspace_id.as_deref()
                        .ok_or_else(TalosError::authorization_denied)?;
                    let runtime = self.swarm.upgrade()
                        .and_then(|slot| slot.get().cloned())
                        .ok_or_else(|| TalosError::new(
                            ErrorCode::ServiceUnavailable,
                            "Swarm is unavailable on the selected Worker.",
                        ))?;
                    runtime.ensure_routed_session(&actor, &request.coordinator_session_id, workspace)
                        .await?;
                    runtime.$operation(&actor, request).await
                })
            }
        )*
    };
}
