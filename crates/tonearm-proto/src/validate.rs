//! Checks shared by the server (which enforces them) and the interface (which shows the
//! reason before anything is sent).

/// A room-controller address that is safe to connect to: `http://host[:port]`, and nothing
/// else (no path, query, fragment or credentials). Returned normalised (lower case, no
/// trailing slash). The empty string means "none" and is valid.
pub fn cuemix_url(raw: &str) -> Result<String, &'static str> {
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
    if !ok_name && !ok_v6 {
        return Err("That isn't a valid host name or IP address");
    }
    Ok(match port {
        Some(p) => format!("http://{host}:{p}"),
        None => format!("http://{host}"),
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
            assert_eq!(cuemix_url(given).as_deref(), Ok(want), "{given:?}");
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
            assert!(cuemix_url(bad).is_err(), "{bad:?}");
        }
    }
}
