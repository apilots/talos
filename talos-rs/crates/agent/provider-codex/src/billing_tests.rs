use super::*;

#[test]
fn prefers_credential_updates_and_limits_fallback_to_known_labels() {
    use AgentBillingMode::{ApiKey, Subscription};
    for (label, kind, plan, expected) in [
        ("Custom", Some("api_key"), None, Some(ApiKey)),
        ("Custom", Some("account"), Some("pro"), Some(Subscription)),
        ("ChatGPT Pro", Some("account"), Some("free"), None),
        ("ChatGPT Plus", Some("gateway"), None, Some(ApiKey)),
        ("OpenAI API key", Some("external"), None, Some(ApiKey)),
        ("OpenAI API key", None, None, Some(ApiKey)),
        ("ChatGPT Plus", None, None, Some(Subscription)),
        ("ChatGPT Business", None, None, Some(Subscription)),
        ("ChatGPT Promax", None, None, Some(Subscription)),
        (
            "ChatGPT Edu Plus",
            Some("account"),
            Some("  "),
            Some(Subscription),
        ),
        ("ChatGPT Pro Max", None, None, Some(Subscription)),
        ("ChatGPT Free", None, None, None),
        ("ChatGPT", None, None, None),
        ("ChatGPT New Plan", None, None, None),
        ("Custom model gateway", None, None, Some(ApiKey)),
    ] {
        let account = AcpAuthAccount {
            label,
            kind,
            plan,
            different_label: false,
        };
        assert_eq!(CodexInspector.billing_mode(account), expected, "{label}");
    }
}

#[test]
fn only_the_selected_gateway_overrides_a_different_login() {
    for (label, kind, expected) in [
        ("ChatGPT Plus", "gateway", Some(AgentBillingMode::ApiKey)),
        ("", "gateway", Some(AgentBillingMode::ApiKey)),
        ("", "account", None),
        (
            "ChatGPT Pro",
            "api_key",
            Some(AgentBillingMode::Subscription),
        ),
        ("ChatGPT Free", "account", None),
    ] {
        assert_eq!(
            CodexInspector.billing_mode(AcpAuthAccount {
                label,
                kind: Some(kind),
                plan: Some("max"),
                different_label: true,
            }),
            expected
        );
    }
}
