use crate::{UserRole, UserType};

/// Trusted product entrypoint provenance; never accepted from tokens or request headers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProductRequestOrigin {
    #[default]
    LocalProduct,
    RemoteProduct,
    /// Authenticated by the trusted Connections relay on behalf of the lease owner
    /// without forwarding bearer credentials over the relay transport.
    RelayDelegated,
}

impl ProductRequestOrigin {
    pub fn is_remote(self) -> bool {
        matches!(self, Self::RemoteProduct | Self::RelayDelegated)
    }

    pub fn is_relay_delegated(self) -> bool {
        matches!(self, Self::RelayDelegated)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    /// Resolved product routing scope. This never grants access to a Computer.
    pub selected_computer: Option<String>,
    pub request_origin: ProductRequestOrigin,
    pub user_id: String,
    pub username: Option<String>,
    pub role: UserRole,
    pub user_type: UserType,
    pub access_token: Option<String>,
    pub auth_disabled: bool,
}

impl Actor {
    pub fn new(user_id: impl Into<String>) -> Self {
        Self {
            selected_computer: None,
            request_origin: ProductRequestOrigin::LocalProduct,
            user_id: user_id.into(),
            username: None,
            role: UserRole::User,
            user_type: UserType::Free,
            access_token: None,
            auth_disabled: false,
        }
    }

    pub fn with_request_origin(mut self, origin: ProductRequestOrigin) -> Self {
        self.request_origin = origin;
        self
    }

    pub fn regular(user_id: impl Into<String>) -> Self {
        Self::new(user_id)
    }

    pub fn with_access_token(mut self, token: impl Into<String>) -> Self {
        self.access_token = Some(token.into());
        self
    }

    pub fn with_username(mut self, username: Option<String>) -> Self {
        self.username = username;
        self
    }

    pub fn with_role(mut self, role: UserRole) -> Self {
        self.role = role;
        self
    }

    pub fn with_user_type(mut self, user_type: UserType) -> Self {
        self.user_type = user_type;
        self
    }

    pub fn matches_selected_computer(&self, node: &str) -> bool {
        self.selected_computer
            .as_deref()
            .is_none_or(|selected| selected == node)
    }

    pub fn with_auth_disabled(mut self, auth_disabled: bool) -> Self {
        self.auth_disabled = auth_disabled;
        self
    }

    pub fn auth_disabled() -> Self {
        Self::regular("anonymous").with_auth_disabled(true)
    }
}
