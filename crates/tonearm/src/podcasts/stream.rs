use tonearm_proto::podcasts::STREAM_PATH;

use super::{PodcastError, Podcasts};
use crate::net::http::{Body, Head};
use crate::util::lock;

pub const MAX_NEXT_STREAMS: usize = 5;
const IDLE: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Clone)]
pub struct Point {
    base: String,
    key: String,
}

pub fn key_from<E>(random: Result<[u8; 16], E>) -> Option<String> {
    let bytes = random.ok()?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn fresh_key() -> Option<String> {
    let mut bytes = [0u8; 16];
    key_from(getrandom::fill(&mut bytes).map(|()| bytes))
}

pub fn base_for(listening: std::net::SocketAddr) -> Option<String> {
    let ip = listening.ip();
    if ip.is_unspecified() || ip == std::net::Ipv4Addr::LOCALHOST {
        Some(format!("http://127.0.0.1:{}", listening.port()))
    } else if ip == std::net::Ipv6Addr::LOCALHOST {
        Some(format!("http://[::1]:{}", listening.port()))
    } else {
        None
    }
}

pub fn same_key(given: &str, key: &str) -> bool {
    given.len() == key.len()
        && given
            .bytes()
            .zip(key.bytes())
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0
}

pub fn single_range(header: Option<&str>) -> Option<String> {
    let spec = header?.trim().strip_prefix("bytes=")?;
    let (from, to) = spec.split_once('-')?;
    let digits = |s: &str| s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit());
    (!from.is_empty() && digits(from) && digits(to)).then(|| format!("bytes={from}-{to}"))
}

pub fn pipe(body: Body) -> axum::body::Body {
    use tokio::io::AsyncReadExt;
    let (mut tx, rx) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        let _ = body
            .copy_to(&mut tx, super::MAX_EPISODE_BYTES, IDLE, |_, _| {})
            .await;
    });
    axum::body::Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
        let mut buf = vec![0u8; 16 * 1024];
        match rx.read(&mut buf).await {
            Ok(n) if n > 0 => {
                buf.truncate(n);
                Some((Ok::<_, std::io::Error>(axum::body::Bytes::from(buf)), rx))
            }
            _ => None,
        }
    }))
}

pub fn local_caller(peer: std::net::IpAddr, headers: &axum::http::HeaderMap) -> bool {
    peer.is_loopback() && !from_forwarded(headers)
}

pub fn from_forwarded(headers: &axum::http::HeaderMap) -> bool {
    ["x-forwarded-for", "forwarded", "x-real-ip"]
        .iter()
        .any(|h| headers.contains_key(*h))
}

impl Podcasts {
    pub fn set_stream(&self, base: String, key: Option<String>) {
        let Some(key) = key.or_else(fresh_key) else {
            tracing::warn!("no system randomness: episodes are not streamed");
            return;
        };
        *lock(&self.stream) = Some(Point { base, key });
    }

    pub fn stream_allows(&self, given: &str) -> bool {
        lock(&self.stream)
            .as_ref()
            .is_some_and(|p| same_key(given, &p.key))
    }

    pub(super) fn stream_url(&self, feed_id: u64, id: &str) -> Option<String> {
        let point = lock(&self.stream).clone()?;
        Some(format!(
            "{}{STREAM_PATH}{feed_id}/{id}?k={}",
            point.base, point.key
        ))
    }

    pub async fn open_stream(
        &self,
        feed_id: u64,
        id: &str,
        range: Option<&str>,
    ) -> Result<(Head, Body), PodcastError> {
        let stored = self
            .episodes
            .get(feed_id, id)
            .ok_or(PodcastError::NotFound)?;
        self.subs.get(feed_id).ok_or(PodcastError::NotFound)?;
        self.fetcher.open(&stored.url, range).await.map_err(|why| {
            tracing::debug!(%why, "episode stream failed");
            PodcastError::Player("The episode could not be reached right now.".into())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_loopback_or_open_address_can_serve_the_player() {
        let at = |s: &str| base_for(s.parse().unwrap());
        assert_eq!(at("0.0.0.0:8080").as_deref(), Some("http://127.0.0.1:8080"));
        assert_eq!(at("[::]:80").as_deref(), Some("http://127.0.0.1:80"));
        assert_eq!(at("127.0.0.1:9").as_deref(), Some("http://127.0.0.1:9"));
        assert_eq!(at("[::1]:9").as_deref(), Some("http://[::1]:9"));
        assert_eq!(at("192.0.2.5:8080"), None);
    }

    #[test]
    fn keys_are_compared_whole_and_are_never_repeated() {
        assert!(same_key("abc", "abc"));
        assert!(!same_key("abd", "abc"));
        assert!(!same_key("ab", "abc"));
        assert!(!same_key("", "abc"));
        let (a, b) = (fresh_key().unwrap(), fresh_key().unwrap());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }

    #[test]
    fn a_failed_random_fill_gives_no_key_never_a_known_one() {
        assert_eq!(key_from::<()>(Err(())), None);
        assert_eq!(
            key_from::<()>(Ok([0xab; 16])).as_deref(),
            Some("abababababababababababababababab")
        );
    }

    #[test]
    fn only_one_plain_byte_range_is_passed_on() {
        assert_eq!(
            single_range(Some("bytes=100-")).as_deref(),
            Some("bytes=100-")
        );
        assert_eq!(
            single_range(Some(" bytes=0-99 ")).as_deref(),
            Some("bytes=0-99")
        );
        for bad in [
            "bytes=-500",
            "bytes=0-1,5-9",
            "items=1-2",
            "bytes=a-b",
            "bytes=1234567890123456-",
            "bytes=1-2\r\nX: y",
        ] {
            assert_eq!(single_range(Some(bad)), None, "{bad}");
        }
        assert_eq!(single_range(None), None);
    }

    #[test]
    fn only_a_direct_caller_on_this_machine_may_ask() {
        let mut h = axum::http::HeaderMap::new();
        let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
        assert!(local_caller(ip("127.0.0.1"), &h));
        assert!(local_caller(ip("::1"), &h));
        assert!(!local_caller(ip("192.0.2.7"), &h));
        assert!(!local_caller(ip("2001:db8::1"), &h));
        h.insert("forwarded", "for=203.0.113.9".parse().unwrap());
        assert!(!local_caller(ip("127.0.0.1"), &h));
    }

    #[test]
    fn forwarded_requests_are_recognised() {
        let mut h = axum::http::HeaderMap::new();
        assert!(!from_forwarded(&h));
        h.insert("x-forwarded-for", "203.0.113.9".parse().unwrap());
        assert!(from_forwarded(&h));
    }
}
