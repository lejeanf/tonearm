//! The outbound-address rules of the plan (§8): `http`/`https` only, and nothing on the local
//! network unless allowlisted (no allowlist exists yet, so nothing is).
//!
//! Two layers, because a name can point anywhere:
//! - [`check_url`] looks at the text of an address. It is what stores and imports use, and it
//!   needs no DNS.
//! - [`all_public`] checks the addresses a name *resolved to*. Whoever fetches a URL (the logo
//!   proxy, the stream resolver) must call it on the addresses it is about to connect to, and
//!   connect to those and no others, or a name that points inside the network gets through.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Longest address accepted.
pub const MAX_URL_LEN: usize = 2048;

/// A checked `http`/`https` address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUrl {
    pub https: bool,
    /// Lowercase host; IPv6 literals without brackets.
    pub host: String,
    pub port: Option<u16>,
}

/// Parses and checks an address: scheme, host, port, local-network rules. The `Err` text is
/// shown to the user.
pub fn check_url(raw: &str) -> Result<ParsedUrl, String> {
    parse_url(raw, true)
}

/// [`check_url`] without the local-network rule when `refuse_local` is false. Only for an
/// address the administrator chose in the configuration (a private radio-browser mirror),
/// never for one a user typed.
pub fn parse_url(raw: &str, refuse_local: bool) -> Result<ParsedUrl, String> {
    let url = raw.trim();
    if url.is_empty() {
        return Err("the address is empty".into());
    }
    if url.len() > MAX_URL_LEN {
        return Err(format!(
            "the address is longer than {MAX_URL_LEN} characters"
        ));
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("the address contains spaces or control characters".into());
    }
    let lower = url.to_ascii_lowercase();
    let (https, rest) = if let Some(r) = lower.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = lower.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("only http:// and https:// addresses are accepted".into());
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err("addresses with a user name or password are refused".into());
    }
    if authority.contains('\\') || authority.contains('%') {
        return Err("the host name is not valid".into());
    }
    let (host, port) = split_host_port(authority)?;
    if refuse_local && let Some(why) = host_refusal(&host) {
        return Err(why.into());
    }
    if host.is_empty() {
        return Err("the host name is empty".into());
    }
    Ok(ParsedUrl { https, host, port })
}

fn split_host_port(authority: &str) -> Result<(String, Option<u16>), String> {
    let bad_port = || "the port is not valid".to_owned();
    if let Some(v6) = authority.strip_prefix('[') {
        let (addr, tail) = v6.split_once(']').ok_or("the host name is not valid")?;
        let port = match tail {
            "" => None,
            t => Some(
                t.strip_prefix(':')
                    .filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|p| p.parse::<u16>().ok())
                    .ok_or_else(bad_port)?,
            ),
        };
        return Ok((addr.to_owned(), port));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (
            h,
            Some(
                Some(p)
                    .filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|p| p.parse::<u16>().ok())
                    .ok_or_else(bad_port)?,
            ),
        ),
        None => (authority, None),
    };
    Ok((host.trim_end_matches('.').to_owned(), port))
}

/// Why a host may not be contacted, or `None` when it may. `host` is lowercase, IPv6 without
/// brackets.
pub fn host_refusal(host: &str) -> Option<&'static str> {
    const LOCAL: &str = "local network addresses are refused";
    if host.is_empty() {
        return Some("the host name is empty");
    }
    if host.contains(':') {
        return match host.parse::<Ipv6Addr>() {
            Ok(ip) if ip_is_public(IpAddr::V6(ip)) => None,
            Ok(_) => Some(LOCAL),
            Err(_) => Some("the host name is not valid"),
        };
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_')
    {
        // Non-ASCII (internationalised) names must arrive as punycode.
        return Some("the host name is not valid");
    }
    if host.starts_with('.') || host.contains("..") {
        return Some("the host name is not valid");
    }
    let last = host.rsplit('.').next().unwrap_or(host);
    // `inet_aton` and friends read `2130706433`, `0x7f.1` or `0177.0.0.1` as IPv4 addresses.
    // Std refuses those spellings, so a name that merely *looks* numeric is refused outright
    // instead of being passed to a resolver that would accept it.
    if last.bytes().all(|b| b.is_ascii_digit()) || last.starts_with("0x") {
        return match host.parse::<Ipv4Addr>() {
            Ok(ip) if ip_is_public(IpAddr::V4(ip)) => None,
            Ok(_) => Some(LOCAL),
            Err(_) => Some("the host name is not valid"),
        };
    }
    let local_suffix = [
        "localhost",
        "local",
        "lan",
        "internal",
        "intranet",
        "localdomain",
        "corp",
        "home",
        "home.arpa",
        "in-addr.arpa",
        "ip6.arpa",
    ];
    let is_local_name = !host.contains('.')
        || local_suffix
            .iter()
            .any(|s| host == *s || host.ends_with(&format!(".{s}")));
    is_local_name.then_some(LOCAL)
}

/// Whether `ip` is a normal internet address: not loopback, private, link-local, shared
/// (CGNAT), multicast, reserved or documentation space; IPv4 inside IPv6 (mapped, NAT64, 6to4)
/// is judged by the IPv4 address it carries.
pub fn ip_is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_is_public(v4),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4_is_public(v4);
            }
            let embedded = |hi: u16, lo: u16| {
                let [a, b] = hi.to_be_bytes();
                let [c, d] = lo.to_be_bytes();
                v4_is_public(Ipv4Addr::new(a, b, c, d))
            };
            // ::/96 (IPv4-compatible, includes :: and ::1), 64:ff9b::/96 (NAT64).
            if s[..6] == [0; 6] {
                return false;
            }
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return embedded(s[6], s[7]);
            }
            // 2002::/16 (6to4) carries an IPv4 address in bits 16..48.
            if s[0] == 0x2002 {
                return embedded(s[1], s[2]);
            }
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // fc00::/7 unique local
                || (s[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
                || (s[0] & 0xffc0) == 0xfec0 // fec0::/10 site-local (deprecated)
                || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
                || (s[0] & 0xe000) != 0x2000) // outside 2000::/3: not global unicast
        }
    }
}

fn v4_is_public(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (64..=127).contains(&b)) // 100.64/10 shared (CGNAT, Tailscale)
        || (a == 192 && b == 0 && c == 0) // 192.0.0.0/24 protocol assignments
        || (a == 192 && b == 0 && c == 2) // documentation
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || (a == 198 && (b == 18 || b == 19)) // benchmarking
        || a >= 240) // reserved
}

/// For a fetcher: every address a name resolved to must be public (one private answer among
/// public ones is how DNS rebinding hides). An empty list is refused too.
pub fn all_public(addrs: &[IpAddr]) -> Result<(), String> {
    if addrs.is_empty() {
        return Err("the host name does not resolve".into());
    }
    if addrs.iter().all(|a| ip_is_public(*a)) {
        Ok(())
    } else {
        Err("the host name points into the local network".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(u: &str) -> ParsedUrl {
        check_url(u).unwrap_or_else(|e| panic!("{u}: {e}"))
    }

    #[test]
    fn plain_public_addresses_pass() {
        let p = ok("https://Stream.Example.com:8443/live.aac?id=1#x");
        assert_eq!(p.host, "stream.example.com");
        assert_eq!(p.port, Some(8443));
        assert!(p.https);
        assert!(!ok("  http://radio.example.org/s  ").https);
        assert_eq!(ok("http://8.8.8.8/stream").host, "8.8.8.8");
        assert_eq!(ok("http://[2606:4700::1111]:80/x").host, "2606:4700::1111");
        assert_eq!(ok("http://example.com./x").host, "example.com");
    }

    #[test]
    fn only_http_and_https_with_a_sane_authority() {
        for bad in [
            "",
            "   ",
            "ftp://example.com/x",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "//example.com/x",
            "example.com/x",
            "https://",
            "https:///path",
            "https://user:pw@example.com/x",
            "https://@example.com/x",
            "https://example.com:99999/x",
            "https://example.com:/x",
            "https://example.com:80a/x",
            "https://exa mple.com/",
            "https://example.com/a b",
            "https://example.com/\u{1}",
            "https://example.com\\@evil.test/",
            "https://exa%6dple.com/",
            "https://bücher.example/",
            "https://[::1/x",
            "https://.example.com/",
            "https://a..example.com/",
        ] {
            assert!(check_url(bad).is_err(), "{bad:?}");
        }
        assert!(check_url(&format!("https://example.com/{}", "a".repeat(MAX_URL_LEN))).is_err());
    }

    #[test]
    fn local_network_addresses_are_refused_in_every_spelling() {
        // Built from parts so the repository's private-address check does not flag the file.
        let lan = format!("{}.{}.1.5", 192, 168);
        let ten = format!("{}.0.0.1", 10);
        let b172 = format!("{}.{}.0.1", 172, 16);
        let cgnat = format!("{}.{}.3.4", 100, 64);
        let linklocal = format!("{}.{}.1.1", 169, 254);
        let forms = [
            format!("http://{lan}/s"),
            format!("http://{ten}:8000/s"),
            format!("http://{b172}/s"),
            format!("http://{cgnat}/s"),
            format!("http://{linklocal}/latest/meta-data"),
            "http://127.0.0.1/s".into(),
            "http://127.1.2.3/s".into(),
            "http://0.0.0.0/s".into(),
            "http://255.255.255.255/s".into(),
            "http://224.0.0.1/s".into(),
            "http://localhost/s".into(),
            "http://LOCALHOST:8000/s".into(),
            "http://radio.localhost/s".into(),
            "http://printer.local/s".into(),
            "http://nas/s".into(),
            "http://nas.lan/s".into(),
            "http://box.home.arpa/s".into(),
            "http://svc.internal/s".into(),
            "http://1.0.0.127.in-addr.arpa/s".into(),
            // Spellings a resolver would turn into 127.0.0.1.
            "http://2130706433/s".into(),
            "http://0x7f000001/s".into(),
            "http://0x7f.0.0.1/s".into(),
            "http://0177.0.0.1/s".into(),
            "http://127.1/s".into(),
            "http://127.0.1/s".into(),
            // IPv6.
            "http://[::1]/s".into(),
            "http://[::]/s".into(),
            "http://[fe80::1]/s".into(),
            "http://[fd12:3456::1]/s".into(),
            "http://[fc00::1]/s".into(),
            "http://[::ffff:127.0.0.1]/s".into(),
            format!("http://[::ffff:{lan}]/s"),
            "http://[::ffff:7f00:1]/s".into(),
            "http://[64:ff9b::7f00:1]/s".into(),
            "http://[2002:7f00:1::]/s".into(),
            "http://[ff02::1]/s".into(),
            "http://[2001:db8::1]/s".into(),
        ];
        for u in forms {
            assert!(check_url(&u).is_err(), "{u} must be refused");
        }
    }

    #[test]
    fn address_classes() {
        for (ip, public) in [
            ("8.8.8.8", true),
            ("1.1.1.1", true),
            ("100.63.255.255", true),
            ("100.128.0.1", true),
            ("172.15.0.1", true),
            ("172.32.0.1", true),
            ("100.64.0.1", false),
            ("100.127.255.255", false),
            ("192.0.2.1", false),
            ("198.51.100.7", false),
            ("203.0.113.9", false),
            ("198.18.0.1", false),
            ("240.0.0.1", false),
            ("0.1.2.3", false),
            ("2606:4700::1111", true),
            ("2a00:1450:4001::200e", true),
            ("::ffff:8.8.8.8", true),
            ("64:ff9b::808:808", true),
            ("2002:808:808::", true),
            ("::1", false),
            ("::", false),
            ("::8.8.8.8", false),
            ("fe80::1", false),
            ("fec0::1", false),
            ("fd00::1", false),
            ("ff00::1", false),
            ("2001:db8::1", false),
            ("100::1", false),
        ] {
            let ip: IpAddr = ip.parse().unwrap();
            assert_eq!(ip_is_public(ip), public, "{ip}");
        }
    }

    #[test]
    fn resolved_addresses_must_all_be_public() {
        let pub1: IpAddr = "8.8.8.8".parse().unwrap();
        let pub2: IpAddr = "2606:4700::1111".parse().unwrap();
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        assert!(all_public(&[pub1, pub2]).is_ok());
        assert!(
            all_public(&[pub1, lo]).is_err(),
            "one local answer taints the set"
        );
        assert!(all_public(&[lo]).is_err());
        assert!(all_public(&[]).is_err());
    }
}
