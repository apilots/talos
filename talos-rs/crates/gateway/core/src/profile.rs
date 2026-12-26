use talos_error::TalosResult;
use talos_service::Actor;
use talos_types::{ProfileReadRequest, ProfileReadResponse};

use crate::Gateway;

impl Gateway {
    pub async fn read_profile(
        &self,
        actor: &Actor,
        request: ProfileReadRequest,
    ) -> TalosResult<ProfileReadResponse> {
        self.service.read_computer_profile(actor, request).await
    }
}
