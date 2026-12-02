use std::collections::BTreeMap;

/// Removes credentials and startup injection controls from inherited tool variables.
///
/// Explicit per-tool configuration remains owned by the caller and must be applied only
/// after this filter has processed the parent process environment.
pub fn filter_inherited_tool_environment<I, K, V>(variables: I) -> BTreeMap<String, String>
where
    I: IntoIterator<Item = (K, V)>,
    K: Into<String>,
    V: Into<String>,
{
    variables
        .into_iter()
        .map(|(name, value)| (name.into(), value.into()))
        .filter(|(name, _)| allowed_inherited_environment(&name.to_ascii_uppercase()))
        .collect()
}

/// Keeps account initialization and host configuration out of sandboxed children.
pub(crate) fn allowed_sandbox_environment(name: &str) -> bool {
    let normalized = name.to_ascii_uppercase();
    allowed_inherited_environment(&normalized)
        && !normalized.starts_with("TALOS_")
        && !matches!(normalized.as_str(), "ZDOTDIR" | "TMP" | "TEMP")
}

fn allowed_inherited_environment(normalized: &str) -> bool {
    !is_sensitive_environment_name(normalized)
        && !normalized.starts_with("LD_")
        && !normalized.starts_with("DYLD_")
        && !normalized.starts_with("_RLD_")
        && !normalized.starts_with("BASH_FUNC_")
        && !matches!(
            normalized,
            "BASH_ENV"
                | "ENV"
                | "SHELLOPTS"
                | "BASHOPTS"
                | "GLIBC_TUNABLES"
                | "GCONV_PATH"
                | "NODE_OPTIONS"
                | "ELECTRON_RUN_AS_NODE"
        )
}

fn is_sensitive_environment_name(normalized: &str) -> bool {
    let segments = normalized.split('_').collect::<Vec<_>>();
    segments.iter().any(|segment| {
        matches!(
            *segment,
            "TOKEN"
                | "SECRET"
                | "PASSWORD"
                | "PASSWD"
                | "CREDENTIAL"
                | "CREDENTIALS"
                | "PASS"
                | "AUTH"
                | "PAT"
                | "COOKIE"
        )
    }) || (normalized != "PWD" && segments.contains(&"PWD"))
        || segments.windows(2).any(|pair| {
            [
                "API",
                "ACCESS",
                "PRIVATE",
                "SIGNING",
                "ENCRYPTION",
                "MASTER",
                "SECRET",
                "AUTH",
            ]
            .contains(&pair[0])
                && pair[1] == "KEY"
        })
        || [
            "TOKEN",
            "SECRET",
            "PASSWORD",
            "PASSWD",
            "CREDENTIAL",
            "CREDENTIALS",
            "APIKEY",
            "SECRETKEY",
            "PRIVATEKEY",
            "SIGNINGKEY",
            "ENCRYPTIONKEY",
            "MASTERKEY",
            "ACCESSKEY",
            "AUTHKEY",
        ]
        .iter()
        .any(|suffix| normalized.ends_with(suffix))
}

#[cfg(test)]
#[path = "environment_tests.rs"]
mod tests;
