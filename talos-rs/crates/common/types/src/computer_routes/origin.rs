use std::net::IpAddr;

use url::{Host, Url};

use super::{RouteContractError, RouteKind};

/// Validate an approved `https://` origin for Direct or Tunnel routes using the
/// WHATWG `url` parser. Rejects any non-`https` scheme, backslashes, userinfo,
/// percent-encoded host tricks, paths/queries/fragments, port 0, alternate
/// numeric IP spellings, loopback, metadata, link-local, wildcard and public
/// IPs on Direct, and IP literals on Tunnel.
pub fn validate_https_origin(origin: &str, kind: RouteKind) -> Result<(), RouteContractError> {
    if !origin.is_ascii()
        || !origin.starts_with("https://")
        || origin.ends_with('/')
        || origin.ends_with(':')
        || origin.contains('\\')
        || origin.contains('%')
        || origin.contains('@')
        || origin.contains('?')
        || origin.contains('#')
        || origin.bytes().any(|b| b.is_ascii_control() || b == b' ')
    {
        return Err(RouteContractError::UntrustedOrAmbiguousConfig(
            "Alternate route origin must be a canonical bare https:// authority.",
        ));
    }

    let parsed = Url::parse(origin).map_err(|_| {
        RouteContractError::UntrustedOrAmbiguousConfig("Malformed alternate route origin URL.")
    })?;

    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(RouteContractError::UntrustedOrAmbiguousConfig(
            "Alternate route origin must use https:// with no userinfo, path, query or fragment.",
        ));
    }

    if parsed.port() == Some(0) {
        return Err(RouteContractError::UntrustedOrAmbiguousConfig(
            "Port 0 is not allowed in an alternate route origin.",
        ));
    }

    if parsed.origin().ascii_serialization() != origin {
        return Err(RouteContractError::UntrustedOrAmbiguousConfig(
            "Alternate route origin must be in canonical lowercase https:// form without default port :443.",
        ));
    }

    match parsed.host() {
        Some(Host::Ipv4(v4)) => {
            if kind != RouteKind::Direct {
                return Err(RouteContractError::UntrustedOrAmbiguousConfig(
                    "Tunnel origin must be a managed hostname, not an IP literal.",
                ));
            }
            if !is_approved_private_unicast(IpAddr::V4(v4)) {
                return Err(RouteContractError::UntrustedOrAmbiguousConfig(
                    "Direct route IPv4 address must be private unicast.",
                ));
            }
            Ok(())
        }
        Some(Host::Ipv6(v6)) => {
            if kind != RouteKind::Direct {
                return Err(RouteContractError::UntrustedOrAmbiguousConfig(
                    "Tunnel origin must be a managed hostname, not an IP literal.",
                ));
            }
            if !is_approved_private_unicast(IpAddr::V6(v6)) {
                return Err(RouteContractError::UntrustedOrAmbiguousConfig(
                    "Direct route IPv6 address must be unique-local private unicast.",
                ));
            }
            Ok(())
        }
        Some(Host::Domain(domain)) => validate_dns_hostname(domain),
        None => Err(RouteContractError::UntrustedOrAmbiguousConfig(
            "Alternate route origin must contain a host.",
        )),
    }
}

/// Return whether `ip` is an approved RFC 1918 IPv4 or ULA IPv6 private
/// unicast address (excluding loopback, link-local, unspecified, broadcast,
/// multicast, and IPv4-mapped IPv6 addresses).
pub fn is_approved_private_unicast(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_private()
                && !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_unspecified()
                && !v4.is_broadcast()
                && !v4.is_multicast()
        }
        IpAddr::V6(v6) => {
            let is_unique_local = (v6.segments()[0] & 0xfe00) == 0xfc00;
            let is_link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
            is_unique_local
                && !is_link_local
                && v6.to_ipv4_mapped().is_none()
                && !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
        }
    }
}

fn validate_dns_hostname(host: &str) -> Result<(), RouteContractError> {
    if host.len() > 253
        || !host.contains('.')
        || host == "localhost"
        || host.ends_with(".localhost")
        || host == "metadata.google.internal"
    {
        return Err(RouteContractError::UntrustedOrAmbiguousConfig(
            "Route origin hostname must be an approved multi-label DNS name.",
        ));
    }
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(RouteContractError::UntrustedOrAmbiguousConfig(
                "Route origin contains an invalid DNS label.",
            ));
        }
    }
    Ok(())
}
