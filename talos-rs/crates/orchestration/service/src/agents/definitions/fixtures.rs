//! Exercise the runtime without installing a product service.
use super::*;
impl AgentDefinitions {
    pub fn install_test_binding(&self, entry: AgentDefinitionConfig) {
        self.prepare_binding(entry).unwrap().1.publish();
    }

    #[cfg(test)]
    fn fixture_store(&self) -> talos_store::agent::SqliteAgentStore {
        let pool = talos_store::test_fixtures::pool(self.factory.execution_store());
        talos_store::agent::SqliteAgentStore::new(Arc::new(
            talos_storage::SqliteStorage::from_pool(pool.clone()),
        ))
    }

    pub fn create(
        &self,
        _context: EnvironmentContext,
        params: AgentDefinitionCreateParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionInfo>> {
        Box::pin(async move {
            let _guard = self.begin_change().await;
            let (info, plan) = self.prepare_create(params)?;
            #[cfg(test)]
            self.fixture_store()
                .seed_definitions(std::slice::from_ref(&info))
                .await?;
            plan.publish();
            Ok(info)
        })
    }

    #[cfg(test)]
    pub async fn update(
        &self,
        _context: EnvironmentContext,
        params: AgentDefinitionUpdateParams,
    ) -> TalosResult<AgentDefinitionInfo> {
        let _guard = self.begin_change().await;
        let (info, plan) = self.prepare_update(params)?;
        self.fixture_store()
            .seed_definitions(std::slice::from_ref(&info))
            .await?;
        plan.publish();
        Ok(info)
    }

    pub async fn delete(
        &self,
        _context: EnvironmentContext,
        params: AgentDefinitionDeleteParams,
    ) -> TalosResult<()> {
        let guard = self.begin_change().await;
        let id = params.agent_id.clone();
        let plan = self.prepare_delete(params).await?;
        #[cfg(test)]
        if let Ok(info) = self.read_definition(&id) {
            use talos_store::agent::AgentStore;
            self.fixture_store()
                .retire_definition(&info, &_context.user_id)
                .await?;
        }
        plan.publish();
        drop(guard);
        self.await_removal(&id).await
    }
}
