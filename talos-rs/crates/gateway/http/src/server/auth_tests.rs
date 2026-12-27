use super::*;

#[test]
fn generated_system_token_is_prefixed_high_entropy_and_redacted_in_debug() {
    let first = SystemToken::generate().expect("system token should generate");
    let second = SystemToken::generate().expect("second system token should generate");
    assert!(first.expose_secret().starts_with(SystemToken::PREFIX));
    assert_eq!(
        first.expose_secret().len(),
        SystemToken::PREFIX.len() + SYSTEM_TOKEN_RANDOM_BYTES * 2
    );
    assert_ne!(first.expose_secret(), second.expose_secret());
    assert!(first.matches(first.expose_secret()));
    let debug = format!("{first:?}");
    assert_eq!(debug, "SystemToken([REDACTED])");
    assert!(!debug.contains(first.expose_secret()));
}
