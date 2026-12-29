use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename_all = "snake_case")]
pub enum BrowserLinkOpenDestination {
    #[default]
    InApp,
    SystemBrowser,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(default, deny_unknown_fields)]
pub struct BrowserPreferencesConfig {
    pub link_open_destination: BrowserLinkOpenDestination,
    pub local_url_open_destination: BrowserLinkOpenDestination,
    pub show_full_url: bool,
}
