//! Checks shared by the server (which enforces them) and the interface (which shows the
//! reason before anything is sent).

/// The address a user may save from the interface: [`cuemix_url_syntax`], and the host must
/// not be this machine itself or a link-local or multicast address (a saved address makes the
/// server connect there, so it must not probe its own services). Private LAN ranges are fine:
/// that is where the room controller lives.
pub fn cuemix_url(raw: &str) -> Result<String, &'static str> {
    let url = cuemix_url_syntax(raw)?;
    let rest = url.strip_prefix("http://").unwrap_or_default();
    let host = split_host_port(rest).map(|(h, _)| h).unwrap_or_default();
    if host_is_forbidden(host) {
        return Err("That address isn't allowed: use your server's address on the network");
    }
    Ok(url)
}

/// Loopback, unspecified, link-local, multicast and broadcast addresses (an IPv4 address
/// inside an IPv6 one counts as that IPv4 address).
pub fn is_forbidden_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_unspecified()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_forbidden_ip(IpAddr::V4(v4)),
            None => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
            }
        },
    }
}

/// [`is_forbidden_ip`] for a host as written in an address (`192.0.2.9`, `[::1]`, a name);
/// `localhost` and `*.localhost` count too. Other names are checked after they resolve.
pub fn host_is_forbidden(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    if h.eq_ignore_ascii_case("localhost") || h.to_ascii_lowercase().ends_with(".localhost") {
        return true;
    }
    h.parse::<std::net::IpAddr>().is_ok_and(is_forbidden_ip)
}

/// A room-controller address that is well formed: `http://host[:port]`, and nothing
/// else (no path, query, fragment or credentials). Returned normalised (lower case, no
/// trailing slash). The empty string means "none" and is valid.
pub fn cuemix_url_syntax(raw: &str) -> Result<String, &'static str> {
    let v = raw.trim();
    if v.is_empty() {
        return Ok(String::new());
    }
    if v.len() > 255 || v.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("The address can't contain spaces");
    }
    let lower = v.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("http://") else {
        return Err(if lower.starts_with("https://") {
            "Only http:// addresses are supported"
        } else {
            "Enter an address starting with http://"
        });
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains(['/', '?', '#']) {
        return Err("Use just the host and port, without a path");
    }
    if rest.contains('@') {
        return Err("The address can't contain a user name or password");
    }
    let (host, port) = split_host_port(rest)?;
    if host.is_empty() {
        return Err("Enter a host name or an IP address");
    }
    if !host_is_well_formed(host) {
        return Err("That isn't a valid host name or IP address");
    }
    Ok(match port {
        Some(p) => format!("http://{host}:{p}"),
        None => format!("http://{host}"),
    })
}

fn host_is_well_formed(host: &str) -> bool {
    let ok_name = host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    });
    let ok_v6 = host.starts_with('[')
        && host.ends_with(']')
        && host[1..host.len() - 1]
            .parse::<std::net::Ipv6Addr>()
            .is_ok();
    ok_name || ok_v6
}

/// Link-local, multicast, unspecified and broadcast addresses. Unlike [`is_forbidden_ip`] the
/// loopback address is allowed: Lidarr often runs on the same machine.
pub fn is_forbidden_lidarr_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some() => v6
            .to_ipv4_mapped()
            .is_some_and(|v4| is_forbidden_lidarr_ip(IpAddr::V4(v4))),
        ip => is_forbidden_ip(ip) && !ip.is_loopback(),
    }
}

/// The address of a Lidarr server: `http://` or `https://`, a host and an optional port, and
/// an optional URL base such as `/lidarr` (no query, fragment or credentials). Returned
/// without a trailing slash. The empty string means "not set" and is valid. The host may be on
/// the local network (or this machine) but not a link-local or multicast address.
pub fn lidarr_url(raw: &str) -> Result<String, &'static str> {
    let v = raw.trim();
    if v.is_empty() {
        return Ok(String::new());
    }
    if v.len() > 255 || v.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("The address can't contain spaces");
    }
    let lower = v.to_ascii_lowercase();
    let (scheme, rest) = if let Some(r) = lower.strip_prefix("http://") {
        ("http", &v[v.len() - r.len()..])
    } else if let Some(r) = lower.strip_prefix("https://") {
        ("https", &v[v.len() - r.len()..])
    } else {
        return Err("Enter an address starting with http:// or https://");
    };
    if rest.contains(['?', '#', '\\']) {
        return Err("Use just the host, the port and an optional URL base");
    }
    let (authority, base) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    if authority.contains('@') {
        return Err("The address can't contain a user name or password");
    }
    if base.contains("//") || base.contains('%') || base.split('/').any(|s| s == "..") {
        return Err("The URL base is not valid");
    }
    let base = base.trim_end_matches('/');
    let authority = authority.to_ascii_lowercase();
    let (host, port) = split_host_port(&authority)?;
    if host.is_empty() {
        return Err("Enter a host name or an IP address");
    }
    if !host_is_well_formed(host) {
        return Err("That isn't a valid host name or IP address");
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if bare
        .parse::<std::net::IpAddr>()
        .is_ok_and(is_forbidden_lidarr_ip)
    {
        return Err("That address isn't allowed: use your Lidarr server's address on the network");
    }
    Ok(match port {
        Some(p) => format!("{scheme}://{host}:{p}{base}"),
        None => format!("{scheme}://{host}{base}"),
    })
}

/// `host[:port]` into its parts (IPv6 literals are bracketed).
fn split_host_port(s: &str) -> Result<(&str, Option<u16>), &'static str> {
    let (host, port) = if let Some(end) = s.find(']') {
        match s[end + 1..].strip_prefix(':') {
            Some(p) => (&s[..=end], Some(p)),
            None if s.len() == end + 1 => (s, None),
            None => return Err("That isn't a valid host name or IP address"),
        }
    } else {
        match s.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (s, None),
        }
    };
    let port = match port {
        None => None,
        Some(p) => match p.parse::<u16>() {
            Ok(n) if n > 0 && p.bytes().all(|b| b.is_ascii_digit()) => Some(n),
            _ => return Err("The port must be a number from 1 to 65535"),
        },
    };
    Ok((host, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_validated_and_normalised() {
        for (given, want) in [
            ("", ""),
            ("  ", ""),
            ("http://192.0.2.9:8080", "http://192.0.2.9:8080"),
            ("HTTP://Cuemix.Example.LAN/", "http://cuemix.example.lan"),
            ("http://localhost:1", "http://localhost:1"),
            ("http://[::1]:8080", "http://[::1]:8080"),
            (" http://192.0.2.9 ", "http://192.0.2.9"),
        ] {
            assert_eq!(cuemix_url_syntax(given).as_deref(), Ok(want), "{given:?}");
        }
        for bad in [
            "192.0.2.9",
            "https://192.0.2.9",
            "ftp://192.0.2.9",
            "http://",
            "http://:80",
            "http://host/path",
            "http://host/?x=1",
            "http://host#f",
            "http://user:pw@host",
            "http://user@host",
            "http://ho st",
            "http://host:0",
            "http://host:70000",
            "http://host:80a",
            "http://-bad.example",
            "http://bad..example",
            "http://[::1",
            "http://[zz]:80",
            "http://host\u{0}",
            "http://ho\u{202e}st",
        ] {
            assert!(cuemix_url_syntax(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn what_users_save_may_not_point_at_this_machine_or_link_local_space() {
        for ok in [
            "http://192.0.2.9:8080",
            "http://10.1.2.3",
            "http://172.16.0.5:80",
            "http://192.168.1.9",
            "http://cuemix.example.lan",
            "http://[fd00::1]:8080",
            "",
        ] {
            assert!(cuemix_url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://127.0.0.1",
            "http://127.9.9.9:80",
            "http://localhost:8080",
            "http://app.localhost",
            "http://0.0.0.0",
            "http://169.254.169.254",
            "http://224.0.0.1",
            "http://255.255.255.255",
            "http://[::1]:80",
            "http://[::]",
            "http://[fe80::1]",
            "http://[febf::1]",
            "http://[ff02::1]",
            "http://[::ffff:127.0.0.1]",
            "http://[::ffff:169.254.1.1]",
        ] {
            assert!(cuemix_url(bad).is_err(), "{bad}");
            // The syntax alone is fine: the operator's own config may name this machine.
            assert!(cuemix_url_syntax(bad).is_ok(), "{bad}");
        }
    }

    #[test]
    fn lidarr_addresses() {
        for (given, want) in [
            ("http://192.0.2.10:8686", "http://192.0.2.10:8686"),
            ("https://Lidarr.example.lan/", "https://lidarr.example.lan"),
            (
                "http://127.0.0.1:8686/lidarr/",
                "http://127.0.0.1:8686/lidarr",
            ),
            (" http://[2001:db8::2]:8686 ", "http://[2001:db8::2]:8686"),
            ("", ""),
        ] {
            assert_eq!(lidarr_url(given).as_deref(), Ok(want), "{given:?}");
        }
        for bad in [
            "192.0.2.10",
            "ftp://192.0.2.10",
            "http://",
            "http://user:pw@192.0.2.10",
            "http://192.0.2.10/?x=1",
            "http://192.0.2.10/#f",
            "http://192.0.2.10/a//b",
            "http://192.0.2.10/../x",
            "http://192.0.2.10:0",
            "http://ho st",
            "http://[fe80::1]",
            "http://224.0.0.1",
            "http://0.0.0.0:8686",
        ] {
            assert!(lidarr_url(bad).is_err(), "{bad:?}");
        }
        let metadata = std::net::Ipv4Addr::new(169, 254, 169, 254);
        let mapped = std::net::Ipv4Addr::new(169, 254, 1, 1).to_ipv6_mapped();
        for bad in [format!("http://{metadata}"), format!("http://[{mapped}]")] {
            assert!(lidarr_url(&bad).is_err(), "{bad:?}");
        }
    }
}
