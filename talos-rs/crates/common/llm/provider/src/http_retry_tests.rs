use super::*;

#[test]
fn retry_after_respects_server_delay_and_never_shortens_long_delays() {
    for (value, expected) in [
        (None, Some(Duration::from_secs(5))),
        (Some("0"), Some(Duration::from_millis(100))),
        (Some("12"), Some(Duration::from_secs(12))),
        (Some("61"), None),
        (Some("invalid"), None),
        (
            Some("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(Duration::from_millis(100)),
        ),
        (Some("Wed, 21 Oct 2099 07:28:00 GMT"), None),
    ] {
        let mut builder = ::http::Response::builder();
        if let Some(value) = value {
            builder = builder.header("retry-after", value);
        }
        let response = Response::from(builder.body("").unwrap());
        assert_eq!(
            retry_after(&response, &ProviderHttpRetry::default()),
            expected
        );
    }
}
