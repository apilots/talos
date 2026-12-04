use super::*;

impl StorageAgentMetadataStore {
    /// Reserve a Server-wide management name before writing the Worker definition.
    pub async fn reserve_name(
        &self,
        target: &AgentRef,
        name: &str,
    ) -> TalosResult<(bool, Option<String>)> {
        let normalized_name = name.trim();
        let collision = self
            .storage
            .query(
                "SELECT 1 FROM agent_definition_observations a JOIN agent_nodes n ON n.node_id=a.node_id WHERE a.retired=0 AND a.system=0 AND lower(a.name)=lower(?) AND NOT (a.node_id=? AND a.agent_id=?) LIMIT 1",
                &[normalized_name, &target.node_id, &target.agent_id],
            )
            .await?;
        if !collision.is_empty() {
            return Err(name_conflict());
        }
        let already_managed = !self.storage.query(
            "SELECT 1 FROM agent_definition_observations a JOIN agent_nodes n ON n.node_id=a.node_id WHERE a.node_id=? AND a.agent_id=? AND a.retired=0 AND a.system=0 AND lower(a.name)=lower(?) LIMIT 1",
            &[&target.node_id, &target.agent_id, normalized_name],
        ).await?.is_empty();
        let previous_name = self.storage.query(
            "SELECT a.name FROM agent_definition_observations a JOIN agent_nodes n ON n.node_id=a.node_id WHERE a.node_id=? AND a.agent_id=? AND a.retired=0 AND a.system=0 LIMIT 1",
            &[&target.node_id, &target.agent_id],
        ).await?.first().and_then(|row| row.get_string("name"));

        let mut transaction = self.storage.begin_transaction().await?;
        let inserted = transaction
            .execute(
                "INSERT INTO agent_name_reservations(name_key,node_id,agent_id) VALUES(lower(?),?,?) ON CONFLICT(name_key) DO NOTHING",
                &[normalized_name, &target.node_id, &target.agent_id],
            )
            .await? > 0;
        let owner = transaction
            .query(
                "SELECT node_id,agent_id FROM agent_name_reservations WHERE name_key=lower(?)",
                &[normalized_name],
            )
            .await?;
        let owned = owner.first().is_some_and(|row| {
            row.get_string("node_id").as_deref() == Some(&target.node_id)
                && row.get_string("agent_id").as_deref() == Some(&target.agent_id)
        });
        if !owned {
            transaction.rollback().await?;
            return Err(name_conflict());
        }
        transaction.commit().await?;
        Ok((inserted && !already_managed, previous_name))
    }

    pub async fn release_name(&self, target: &AgentRef, name: &str) -> TalosResult<()> {
        let normalized_name = name.trim();
        let mut transaction = self.storage.begin_transaction().await?;
        transaction
            .execute(
                "DELETE FROM agent_name_reservations WHERE name_key=lower(?) AND node_id=? AND agent_id=?",
                &[normalized_name, &target.node_id, &target.agent_id],
            )
            .await?;
        transaction.commit().await
    }

    pub async fn release_all_names(&self, target: &AgentRef) -> TalosResult<()> {
        let mut transaction = self.storage.begin_transaction().await?;
        transaction
            .execute(
                "DELETE FROM agent_name_reservations WHERE node_id=? AND agent_id=?",
                &[&target.node_id, &target.agent_id],
            )
            .await?;
        transaction.commit().await
    }
}

fn name_conflict() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "An Agent with this name already exists on the Server.",
    )
}
