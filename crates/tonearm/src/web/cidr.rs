//! A tiny IP/CIDR matcher for `[web] trusted_proxies` (no dependency for ~40 lines).

use std::net::IpAddr;
use std::str::FromStr;

/// An address or a network (`192.0.2.1`, `192.0.2.0/24`, `2001:db8::/32`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    addr: IpAddr,
    prefix: u8,
}

impl FromStr for Cidr {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let s = s.trim();
        let (addr, prefix) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let addr: IpAddr = addr
            .parse()
            .map_err(|_| format!("{s:?} is not an IP address or CIDR network"))?;
        // An IPv4-mapped IPv6 network (`::ffff:192.0.2.0/120`) is not accepted: write it as IPv4.
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            None => max,
            Some(p) => p
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| format!("{s:?}: the prefix length must be 0 to {max}"))?,
        };
        Ok(Self { addr, prefix })
    }
}

impl Cidr {
    /// Whether `ip` is inside this network. An IPv4-mapped IPv6 address (a v4 peer seen by a
    /// dual-stack socket) counts as its IPv4 address.
    pub fn contains(&self, ip: IpAddr) -> bool {
        let bits = |ip: IpAddr| match ip {
            IpAddr::V4(v) => u128::from(u32::from(v)),
            IpAddr::V6(v) => u128::from(v),
        };
        let ip = ip.to_canonical();
        if ip.is_ipv4() != self.addr.is_ipv4() {
            return false;
        }
        let width: u32 = if ip.is_ipv4() { 32 } else { 128 };
        let host_bits = width - u32::from(self.prefix);
        // `checked_shr` because a /0 shifts by the full width.
        let strip = |v: u128| v.checked_shr(host_bits).unwrap_or(0);
        strip(bits(ip)) == strip(bits(self.addr))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> Cidr {
        s.parse().unwrap()
    }
    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn networks_and_single_addresses_match() {
        assert!(c("192.0.2.1").contains(ip("192.0.2.1")));
        assert!(!c("192.0.2.1").contains(ip("192.0.2.2")));
        assert!(c("192.0.2.0/24").contains(ip("192.0.2.200")));
        assert!(!c("192.0.2.0/24").contains(ip("192.0.3.1")));
        assert!(c("0.0.0.0/0").contains(ip("203.0.113.9")));
        assert!(!c("0.0.0.0/0").contains(ip("::1")));
        assert!(c("::1").contains(ip("::1")));
        assert!(c("2001:db8::/32").contains(ip("2001:db8:1::5")));
        assert!(!c("2001:db8::/32").contains(ip("2001:db9::5")));
        // A v4 peer on a dual-stack socket.
        assert!(c("192.0.2.0/24").contains(ip("::ffff:192.0.2.7")));
        assert!(!c("192.0.2.0/24").contains(ip("::ffff:192.0.3.7")));
    }

    #[test]
    fn bad_entries_are_refused() {
        for bad in [
            "",
            "proxy.example",
            "192.0.2.0/33",
            "::1/129",
            "192.0.2.0/x",
            "/8",
        ] {
            assert!(bad.parse::<Cidr>().is_err(), "{bad:?}");
        }
    }
}
