use crate::net::http::{Target, Version, request};
use crate::util::hex;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use sha2::{Digest as _, Sha256};

const EXCHANGE_TIMEOUT: Duration = Duration::from_millis(2500);
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_ANSWER: usize = 16 * 1024;
const USER: &str = "admin";
pub const UNREACHABLE: &str = "Can't reach the device";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addr {
    host: String,
    port: u16,
}

impl Addr {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let bad = || "Enter the device's address, as the Shelly app shows it".to_owned();
        let s = raw.trim();
        if s.is_empty()
            || s.len() > 260
            || s.chars()
                .any(|c| c.is_whitespace() || c.is_control() || "/@?#\\%".contains(c))
        {
            return Err(bad());
        }
        let (host, port) = if let Some(rest) = s.strip_prefix('[') {
            let (h, tail) = rest.split_once(']').ok_or_else(bad)?;
            h.parse::<std::net::Ipv6Addr>().map_err(|_| bad())?;
            let port = match tail {
                "" => None,
                t => Some(t.strip_prefix(':').ok_or_else(bad)?),
            };
            (h.to_ascii_lowercase(), port)
        } else {
            match s.rsplit_once(':') {
                Some((h, p)) if !h.contains(':') => (h.to_ascii_lowercase(), Some(p)),
                Some(_) => return Err(bad()),
                None => (s.to_ascii_lowercase(), None),
            }
        };
        let port = match port {
            None => 80,
            Some(p) => p.parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(bad)?,
        };
        if host.parse::<IpAddr>().is_err() && !valid_host_name(&host) {
            return Err(bad());
        }
        Ok(Self { host, port })
    }
}

fn valid_host_name(h: &str) -> bool {
    (1..=253).contains(&h.len())
        && h.split('.').all(|l| {
            (1..=63).contains(&l.len())
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

pub fn lan_ip(ip: IpAddr, loopback: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || (loopback && v4.is_loopback()),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return lan_ip(IpAddr::V4(v4), loopback);
            }
            (v6.segments()[0] & 0xfe00) == 0xfc00 || (loopback && v6.is_loopback())
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Policy {
    pub allow_loopback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Status {
    pub watts: f64,
    pub output: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadError {
    pub user: String,
    pub detail: String,
}

impl ReadError {
    fn hidden(detail: impl Into<String>) -> Self {
        Self {
            user: UNREACHABLE.into(),
            detail: detail.into(),
        }
    }
}

pub async fn status(
    addr: &Addr,
    channel: u8,
    password: Option<&str>,
    policy: Policy,
) -> Result<Status, ReadError> {
    let target = resolve(addr, policy).await?;
    let path = format!("/rpc/Switch.GetStatus?id={channel}");
    let (code, body) = get(&target, addr, &path, password).await?;
    let v = json(code, &body)?;
    if v.get("code").is_some() || code == 404 {
        let path = format!("/rpc/PM1.GetStatus?id={channel}");
        let (code, body) = get(&target, addr, &path, password).await?;
        let v = json(code, &body)?;
        return parse_status(&v, false);
    }
    parse_status(&v, true)
}

pub async fn model(
    addr: &Addr,
    password: Option<&str>,
    policy: Policy,
) -> Result<String, ReadError> {
    let target = resolve(addr, policy).await?;
    let (code, body) = get(&target, addr, "/rpc/Shelly.GetDeviceInfo", password).await?;
    let v = json(code, &body)?;
    let app = v
        .get("app")
        .or_else(|| v.get("model"))
        .and_then(|a| a.as_str())
        .ok_or_else(|| not_shelly("no app/model in GetDeviceInfo"))?;
    let app: String = app
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == ' ')
        .take(40)
        .collect();
    Ok(format!("Shelly {app}"))
}

fn not_shelly(detail: &str) -> ReadError {
    ReadError {
        user: "This doesn't look like a Shelly Gen2 or newer device".into(),
        detail: detail.into(),
    }
}

fn json(code: u16, body: &[u8]) -> Result<serde_json::Value, ReadError> {
    match code {
        200 | 404 | 500 => {}
        401 => {
            return Err(ReadError {
                user: "The device refused the password".into(),
                detail: "401 after the digest answer".into(),
            });
        }
        c => return Err(not_shelly(&format!("HTTP {c}"))),
    }
    serde_json::from_slice(body).map_err(|e| not_shelly(&format!("not JSON: {e}")))
}

fn parse_status(v: &serde_json::Value, with_output: bool) -> Result<Status, ReadError> {
    let watts = v
        .get("apower")
        .and_then(serde_json::Value::as_f64)
        .filter(|w| w.is_finite())
        .ok_or_else(|| ReadError {
            user: "This device doesn't measure power on that channel".into(),
            detail: "no apower".into(),
        })?;
    let output = if with_output {
        v.get("output").and_then(serde_json::Value::as_bool)
    } else {
        None
    };
    Ok(Status {
        watts: watts.max(0.0),
        output,
    })
}

async fn resolve(addr: &Addr, policy: Policy) -> Result<SocketAddr, ReadError> {
    let refused = || ReadError {
        user: "Only devices on your local network can be added".into(),
        detail: format!("{} is not a local-network address", addr.host),
    };
    if let Ok(ip) = addr.host.parse::<IpAddr>() {
        return if lan_ip(ip, policy.allow_loopback) {
            Ok(SocketAddr::new(ip, addr.port))
        } else {
            Err(refused())
        };
    }
    let found: Vec<SocketAddr> = tokio::time::timeout(
        RESOLVE_TIMEOUT,
        tokio::net::lookup_host((addr.host.as_str(), addr.port)),
    )
    .await
    .map_err(|_| ReadError::hidden("name lookup timed out"))?
    .map_err(|e| ReadError::hidden(format!("name lookup failed: {e}")))?
    .collect();
    if found.is_empty() || !found.iter().all(|a| lan_ip(a.ip(), policy.allow_loopback)) {
        return Err(refused());
    }
    Ok(found[0])
}

async fn get(
    target: &SocketAddr,
    addr: &Addr,
    path: &str,
    password: Option<&str>,
) -> Result<(u16, Vec<u8>), ReadError> {
    let first = exchange(target, addr, path, None).await?;
    if first.code != 401 {
        return Ok((first.code, first.body));
    }
    let Some(password) = password.filter(|p| !p.is_empty()) else {
        return Err(ReadError {
            user: "The device asks for a password".into(),
            detail: "401 without a saved password".into(),
        });
    };
    let challenge = first
        .challenge
        .as_deref()
        .and_then(parse_digest)
        .ok_or_else(|| not_shelly("401 without a SHA-256 digest challenge"))?;
    let cnonce = cnonce().map_err(ReadError::hidden)?;
    let auth = authorization(&challenge, password, path, &cnonce);
    let second = exchange(target, addr, path, Some(&auth)).await?;
    Ok((second.code, second.body))
}

struct Answer {
    code: u16,
    challenge: Option<String>,
    body: Vec<u8>,
}

async fn exchange(
    target: &SocketAddr,
    addr: &Addr,
    path: &str,
    auth: Option<&str>,
) -> Result<Answer, ReadError> {
    let url = Target {
        https: false,
        host: addr.host.clone(),
        explicit_port: (addr.port != 80).then_some(addr.port),
        path: path.to_owned(),
    };
    let mut headers = vec![("Accept", "application/json")];
    if let Some(a) = auth {
        headers.push(("Authorization", a));
    }
    let run = async {
        let (head, response) =
            request(*target, &url, "GET", Version::Http11, &headers, None).await?;
        if head.status == 0 {
            return Err("not an HTTP answer".to_owned());
        }
        let challenge = head
            .all("www-authenticate")
            .filter(|v| v.to_ascii_lowercase().starts_with("digest"))
            .last()
            .map(str::to_owned);
        Ok(Answer {
            code: head.status,
            challenge,
            body: response.read(MAX_ANSWER, |_| {}).await?,
        })
    };
    tokio::time::timeout(EXCHANGE_TIMEOUT, run)
        .await
        .map_err(|_| ReadError::hidden("timed out"))?
        .map_err(ReadError::hidden)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    realm: String,
    nonce: String,
    opaque: Option<String>,
}

pub fn parse_digest(header: &str) -> Option<Challenge> {
    let rest = header.trim();
    let rest = rest
        .get(..6)
        .filter(|s| s.eq_ignore_ascii_case("digest"))
        .map(|_| &rest[6..])?;
    let mut params: Vec<(String, String)> = Vec::new();
    let b = rest.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && matches!(b[i], b' ' | b'\t' | b',') {
            i += 1;
        }
        let start = i;
        while i < b.len() && b[i] != b'=' && b[i] != b',' {
            i += 1;
        }
        let name = rest.get(start..i)?.trim().to_ascii_lowercase();
        if i >= b.len() || b[i] != b'=' {
            if name.is_empty() {
                break;
            }
            continue;
        }
        i += 1;
        let mut value = Vec::new();
        if b.get(i) == Some(&b'"') {
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 1;
                }
                value.push(b[i]);
                i += 1;
            }
            i += 1;
        } else {
            while i < b.len() && b[i] != b',' {
                value.push(b[i]);
                i += 1;
            }
        }
        params.push((name, String::from_utf8_lossy(&value).trim().to_owned()));
    }
    let get = |n: &str| params.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone());
    if !get("algorithm")?.eq_ignore_ascii_case("SHA-256") {
        return None;
    }
    if !get("qop")?
        .split(',')
        .any(|q| q.trim().eq_ignore_ascii_case("auth"))
    {
        return None;
    }
    let clean = |s: String| (!s.chars().any(char::is_control) && s.len() <= 256).then_some(s);
    Some(Challenge {
        realm: clean(get("realm")?)?,
        nonce: clean(get("nonce")?)?,
        opaque: get("opaque").and_then(clean),
    })
}

fn sha(s: &str) -> String {
    hex(&Sha256::digest(s.as_bytes()))
}

fn cnonce() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| format!("no system randomness: {e}"))?;
    Ok(hex(&bytes))
}

fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars().filter(|c| !c.is_control()) {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

pub fn authorization(c: &Challenge, password: &str, uri: &str, cnonce: &str) -> String {
    let nc = "00000001";
    let ha1 = sha(&format!("{USER}:{}:{password}", c.realm));
    let ha2 = sha(&format!("GET:{uri}"));
    let response = sha(&format!("{ha1}:{}:{nc}:{cnonce}:auth:{ha2}", c.nonce));
    let mut h = format!(
        "Digest username={}, realm={}, nonce={}, uri={}, algorithm=SHA-256, response={}, qop=auth, nc={nc}, cnonce={}",
        quoted(USER),
        quoted(&c.realm),
        quoted(&c.nonce),
        quoted(uri),
        quoted(&response),
        quoted(cnonce),
    );
    if let Some(o) = &c.opaque {
        h.push_str(", opaque=");
        h.push_str(&quoted(o));
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_host_and_port_only() {
        assert_eq!(
            Addr::parse("192.0.2.40").unwrap(),
            Addr {
                host: "192.0.2.40".into(),
                port: 80
            }
        );
        assert_eq!(Addr::parse("coffee.example.lan:8080").unwrap().port, 8080);
        assert_eq!(Addr::parse("[2001:db8::5]:81").unwrap().host, "2001:db8::5");
        for bad in [
            "",
            "http://192.0.2.40",
            "192.0.2.40/rpc",
            "user@192.0.2.40",
            "192.0.2.40:0",
            "192.0.2.40:99999",
            "2001:db8::5",
            "a b",
            "host?x=1",
            "-bad-.lan",
        ] {
            assert!(Addr::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_the_local_network_is_reachable() {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        let v4 = |a, b, c, d| IpAddr::V4(Ipv4Addr::new(a, b, c, d));
        let v6 = |a, z| IpAddr::V6(Ipv6Addr::new(a, 0, 0, 0, 0, 0, 0, z));
        let mapped = |a, b, c, d| IpAddr::V6(Ipv4Addr::new(a, b, c, d).to_ipv6_mapped());
        for good in [
            v4(192, 168, 1, 50),
            v4(10, 0, 0, 2),
            v4(172, 16, 4, 4),
            v6(0xfd12, 1),
            mapped(192, 168, 1, 5),
        ] {
            assert!(lan_ip(good, false), "{good}");
        }
        for bad in [
            v4(169, 254, 169, 254),
            v4(127, 0, 0, 1),
            v4(8, 8, 8, 8),
            v4(100, 64, 0, 1),
            v4(0, 0, 0, 0),
            v6(0xfe80, 1),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            v6(0x2001, 1),
            mapped(8, 8, 8, 8),
        ] {
            assert!(!lan_ip(bad, false), "{bad}");
        }
        assert!(lan_ip(v4(127, 0, 0, 1), true));
    }

    #[tokio::test]
    async fn public_addresses_are_refused_before_connecting() {
        let addr = Addr::parse("8.8.8.8").unwrap();
        let e = status(&addr, 0, None, Policy::default()).await.unwrap_err();
        assert_eq!(e.user, "Only devices on your local network can be added");
    }

    #[test]
    fn only_sha256_auth_challenges_are_answered() {
        let c = parse_digest(
            r#"Digest qop="auth", realm="shellyplugsg3-aabb", nonce="60dc59c6", algorithm=SHA-256"#,
        )
        .unwrap();
        assert_eq!(c.realm, "shellyplugsg3-aabb");
        assert_eq!(c.nonce, "60dc59c6");
        assert!(
            parse_digest(r#"Digest realm="r", nonce="n", qop="auth", algorithm=MD5"#).is_none()
        );
        assert!(parse_digest(r#"Digest realm="r", nonce="n", algorithm=SHA-256"#).is_none());
        assert!(parse_digest(r#"Basic realm="r""#).is_none());
    }

    #[test]
    fn the_digest_response_matches_rfc_7616() {
        let c = Challenge {
            realm: "http-auth@example.org".into(),
            nonce: "7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v".into(),
            opaque: Some("FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS".into()),
        };
        let cn = "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ";
        let h = authorization(&c, "Circle of Life", "/dir/index.html", cn);
        let ha1 = sha("admin:http-auth@example.org:Circle of Life");
        let ha2 = sha("GET:/dir/index.html");
        let want = sha(&format!(
            "{ha1}:7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v:00000001:{cn}:auth:{ha2}"
        ));
        assert!(h.contains(&format!("response=\"{want}\"")), "{h}");
        assert!(h.contains("opaque=\"FQhe"));
        let mufasa = sha(&format!(
            "{}:7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v:00000001:{cn}:auth:{}",
            sha("Mufasa:http-auth@example.org:Circle of Life"),
            ha2
        ));
        assert_eq!(
            mufasa,
            "753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1"
        );
    }

    async fn answer(reply: &'static [u8]) -> Result<Answer, ReadError> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let _ = s.read(&mut [0u8; 1024]).await;
            let _ = s.write_all(reply).await;
        });
        let addr = Addr::parse("192.0.2.40").unwrap();
        exchange(&target, &addr, "/rpc/Shelly.GetDeviceInfo", None).await
    }

    #[tokio::test]
    async fn an_answer_without_a_status_is_an_error() {
        let e = answer(b"HTTP/1.1 abc\r\n\r\n").await.err().unwrap();
        assert_eq!(e, ReadError::hidden("not an HTTP answer"));
        let e = answer(b"garbage").await.err().unwrap();
        assert_eq!(e.user, UNREACHABLE);
    }

    #[test]
    fn status_needs_a_power_reading() {
        let v: serde_json::Value =
            serde_json::from_str(r#"{"id":0,"output":true,"apower":1342.7}"#).unwrap();
        assert_eq!(
            parse_status(&v, true).unwrap(),
            Status {
                watts: 1342.7,
                output: Some(true)
            }
        );
        let v: serde_json::Value = serde_json::from_str(r#"{"id":0,"output":true}"#).unwrap();
        assert!(parse_status(&v, true).is_err());
    }

    #[tokio::test]
    async fn the_host_header_names_the_port_only_when_it_is_not_80() {
        let fake = crate::testing::FakeHttp::serve(|_, _| (200, "{}".to_owned())).await;
        for (port, header) in [
            (80, "Host: plug.example.lan\r\n"),
            (8080, "Host: plug.example.lan:8080\r\n"),
        ] {
            let addr = Addr {
                host: "plug.example.lan".into(),
                port,
            };
            exchange(&fake.addr, &addr, "/rpc", None)
                .await
                .map(|a| a.code)
                .map_err(|e| e.detail)
                .expect("answered");
            let request = fake.requests().pop().expect("asked");
            assert!(request.contains(header), "{request}");
        }
    }
}
