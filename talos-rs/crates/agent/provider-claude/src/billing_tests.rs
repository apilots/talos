use super::*;

#[test]
fn cli_identifies_the_active_credential_without_guessing_from_login() {
    use AgentBillingMode::{ApiKey, Subscription};
    for (text, expected) in [
        ("Auth token: ANTHROPIC_AUTH_TOKEN\nAnthropic base URL: https://api.deepseek.com/anthropic", Some(ApiKey)),
        ("API key: ANTHROPIC_API_KEY", Some(ApiKey)),
        ("API key: apiKeyHelper", Some(ApiKey)),
        ("Login method: Claude Max\nAuth token: ANTHROPIC_AUTH_TOKEN", Some(ApiKey)),
        ("API provider: Amazon Bedrock", Some(ApiKey)),
        ("API provider: firstParty\nLogin method: Claude Pro", Some(Subscription)),
        ("Login method: Claude Pro", Some(Subscription)),
        ("Login method: Claude Max\nUnused key: ANTHROPIC_API_KEY", Some(Subscription)),
        ("Auth token: CLAUDE_CODE_OAUTH_TOKEN", None),
        ("Login method: Claude Free", None),
        ("Not logged in.", None),
        ("", None),
    ] {
        assert_eq!(parse_billing(text), expected, "{text}");
    }
}
