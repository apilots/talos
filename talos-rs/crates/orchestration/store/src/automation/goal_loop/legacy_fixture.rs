//! Build pre-cutover rows for projection and migration fixtures.
use super::*;
impl DatabaseAutomationStore {
    pub async fn create_goal(&self, goal: &SessionGoal) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        records::write_goal(tx.as_mut(), goal).await?;
        tx.commit().await
    }
    pub async fn create_loop(&self, task: &SessionLoop) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        records::write_loop(tx.as_mut(), task).await?;
        tx.commit().await
    }
}
