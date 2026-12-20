use super::*;

#[test]
fn groups_routes_once_and_rejects_cli_switches_and_malformed_ids() {
    let models = [
        "google-ai-ultra/gemini",
        "deepseek/team/model",
        "deepseek/another",
        "no-prefix",
        "/empty",
        "empty/",
        "--credentials/model",
        "user@example.com/model",
    ];
    assert_eq!(
        model_providers(models.into_iter()),
        BTreeSet::from(["deepseek", "google-ai-ultra"])
    );
}

#[test]
fn projects_only_confirmed_account_facts() {
    for (provider, auth_type, label, billing_mode) in [
        (
            "deepseek",
            "api_key",
            "DeepSeek",
            Some(AgentBillingMode::ApiKey),
        ),
        (
            "google-ai-ultra",
            "oauth",
            "Google AI Ultra",
            Some(AgentBillingMode::Subscription),
        ),
        ("radius", "api_key", "radius", None),
        ("other", "oauth", "other", None),
    ] {
        let output = serde_json::json!({
            "provider": provider, "status": "ready", "authType": auth_type, "email": "private@example.com"
        });
        assert_eq!(
            parse_account(provider, Some(0), &output.to_string()).unwrap(),
            Some(AgentProviderAccount {
                label: Some(label.into()),
                status: AgentAccountStatus {
                    authentication: Some(AgentAuthenticationState::Authenticated),
                    billing_mode,
                    quota: None,
                },
            })
        );
    }
}

#[test]
fn skips_unconfigured_accounts_but_rejects_invalid_or_mismatched_responses() {
    let missing =
        r#"{"provider":"radius","status":"not_ready","reason":"credentials_not_configured"}"#;
    assert_eq!(parse_account("radius", Some(1), missing).unwrap(), None);
    for (exit, output) in [
        (0, missing),
        (0, r#"{"provider":"other","status":"ready"}"#),
        (2, r#"{"provider":"radius","status":"invalid"}"#),
        (0, "private@example.com"),
    ] {
        let error = parse_account("radius", Some(exit), output).unwrap_err();
        assert!(!format!("{error:?}").contains("private@example.com"));
    }
}
