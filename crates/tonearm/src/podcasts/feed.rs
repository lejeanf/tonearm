pub const MAX_FEED_BYTES: usize = 6 * 1024 * 1024;
const MAX_DEPTH: usize = 32;
const MAX_ITEMS: usize = 300;
const MAX_TEXT: usize = 400;
const MAX_URL: usize = 2000;
const MAX_SECONDS: u32 = 100 * 3600;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Item {
    pub guid: String,
    pub title: String,
    pub published_ms: u64,
    pub duration_s: u32,
    pub url: String,
    pub bytes: u64,
}

pub fn parse(bytes: &[u8], upgrade_http: bool) -> Result<Vec<Item>, String> {
    if bytes.len() > MAX_FEED_BYTES {
        return Err("the feed is too large".into());
    }
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}');
    let mut walker = Walker {
        upgrade_http,
        ..Walker::default()
    };
    let mut pos = 0;
    while let Some(found) = text[pos..].find('<') {
        let start = pos + found;
        walker.text(&text[pos..start]);
        let rest = &text[start..];
        if rest.starts_with("<!--") {
            pos = skip_past(text, start, "-->")?;
        } else if rest.starts_with("<![CDATA[") {
            let end = skip_past(text, start, "]]>")?;
            walker.raw(&text[start + 9..end - 3]);
            pos = end;
        } else if rest.starts_with("<?") {
            pos = skip_past(text, start, "?>")?;
        } else if rest.starts_with("<!") {
            return Err("the feed declares entities or a doctype, which is refused".into());
        } else {
            let end = tag_end(text, start)?;
            walker.tag(&text[start + 1..end - 1])?;
            pos = end;
        }
        if walker.items.len() >= MAX_ITEMS {
            break;
        }
    }
    if !walker.seen_root {
        return Err("this is not a podcast feed".into());
    }
    Ok(walker.items)
}

fn skip_past(text: &str, from: usize, end: &str) -> Result<usize, String> {
    text[from..]
        .find(end)
        .map(|i| from + i + end.len())
        .ok_or_else(|| "the feed is cut short".to_owned())
}

fn tag_end(text: &str, from: usize) -> Result<usize, String> {
    let mut quote: Option<u8> = None;
    for (i, b) in text.as_bytes()[from + 1..].iter().enumerate() {
        match (quote, *b) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(*b),
            (None, b'>') => return Ok(from + 1 + i + 1),
            (None, _) => {}
        }
    }
    Err("the feed is cut short".into())
}

#[derive(Default)]
struct Walker {
    stack: Vec<String>,
    item: Option<Item>,
    item_depth: usize,
    buf: String,
    items: Vec<Item>,
    seen_root: bool,
    upgrade_http: bool,
}

impl Walker {
    fn text(&mut self, s: &str) {
        if self.item.is_some() && self.buf.len() < MAX_TEXT * 4 {
            self.buf.push_str(&unescape(s));
        }
    }

    fn raw(&mut self, s: &str) {
        if self.item.is_some() && self.buf.len() < MAX_TEXT * 4 {
            self.buf.push_str(s);
        }
    }

    fn tag(&mut self, inner: &str) -> Result<(), String> {
        if let Some(name) = inner.strip_prefix('/') {
            let name = name.trim().to_ascii_lowercase();
            if self.stack.pop().as_deref() != Some(name.as_str()) {
                return Err("the feed is not well formed".into());
            }
            self.close(&name);
            return Ok(());
        }
        let empty = inner.ends_with('/');
        let inner = inner.trim_end_matches('/');
        let (name, attrs) = inner
            .split_once(|c: char| c.is_ascii_whitespace())
            .unwrap_or((inner, ""));
        let name = name.to_ascii_lowercase();
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
        {
            return Err("the feed is not well formed".into());
        }
        if self.stack.is_empty() {
            self.seen_root = name == "rss" || name == "feed" || name == "rdf:rdf";
            if !self.seen_root {
                return Err("this is not a podcast feed".into());
            }
        }
        if self.stack.len() >= MAX_DEPTH {
            return Err("the feed is nested too deeply".into());
        }
        self.stack.push(name.clone());
        self.buf.clear();
        if name == "item" && self.item.is_none() {
            self.item = Some(Item::default());
            self.item_depth = self.stack.len();
        }
        if name == "enclosure"
            && self.stack.len() == self.item_depth + 1
            && let Some(item) = self.item.as_mut()
        {
            let attr = |key: &str| attribute(attrs, key);
            if item.url.is_empty()
                && let Some(url) = attr("url")
            {
                item.url = audio_url(&url, self.upgrade_http);
            }
            if let Some(n) = attr("length").and_then(|v| v.trim().parse().ok()) {
                item.bytes = n;
            }
        }
        if empty {
            self.stack.pop();
            self.close(&name);
        }
        Ok(())
    }

    fn close(&mut self, name: &str) {
        let direct = self.stack.len() == self.item_depth;
        if name == "item" && self.stack.len() + 1 == self.item_depth {
            if let Some(mut item) = self.item.take()
                && !item.url.is_empty()
                && !item.title.is_empty()
            {
                if item.guid.is_empty() {
                    item.guid.clone_from(&item.url);
                }
                self.items.push(item);
            }
            self.item_depth = 0;
        } else if direct && let Some(item) = self.item.as_mut() {
            let value = clip(self.buf.trim());
            match name {
                "title" => item.title = value,
                "itunes:title" if item.title.is_empty() => item.title = value,
                "guid" | "id" => item.guid = value,
                "pubdate" | "published" | "dc:date" => item.published_ms = parse_date(&value),
                "itunes:duration" => item.duration_s = parse_duration(&value),
                _ => {}
            }
        }
        self.buf.clear();
    }
}

fn clip(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn audio_url(url: &str, upgrade_http: bool) -> String {
    let url = url.trim();
    if url.len() > MAX_URL || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return String::new();
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") {
        url.to_owned()
    } else if lower.starts_with("http://") {
        if upgrade_http {
            format!("https://{}", &url[7..])
        } else {
            url.to_owned()
        }
    } else {
        String::new()
    }
}

fn attribute(attrs: &str, key: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name = attrs[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let q = *bytes.get(i)?;
        if q != b'"' && q != b'\'' {
            return None;
        }
        let value_start = i + 1;
        let close = attrs[value_start..].find(q as char)?;
        let value = &attrs[value_start..value_start + close];
        i = value_start + close + 1;
        if name == key {
            return Some(unescape(value));
        }
    }
    None
}

pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix('#')
                .and_then(|n| match n.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => n.parse().ok(),
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn parse_duration(s: &str) -> u32 {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() > 3 {
        return 0;
    }
    let mut total: u64 = 0;
    for p in &parts {
        let Ok(n) = p
            .trim()
            .split('.')
            .next()
            .unwrap_or_default()
            .parse::<u64>()
        else {
            return 0;
        };
        total = total * 60 + n;
    }
    u32::try_from(total).unwrap_or(0).min(MAX_SECONDS)
}

pub fn parse_date(s: &str) -> u64 {
    let s = s.trim();
    let s = s.split_once(',').map_or(s, |(_, rest)| rest).trim();
    let mut it = s.split_whitespace();
    let (Some(day), Some(mon), Some(year)) = (it.next(), it.next(), it.next()) else {
        return parse_iso(s);
    };
    let Ok(day) = day.parse::<i64>() else {
        return 0;
    };
    let months = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let Some(month) = months
        .iter()
        .position(|m| mon.to_ascii_lowercase().starts_with(m))
    else {
        return 0;
    };
    let Ok(mut year) = year.parse::<i64>() else {
        return 0;
    };
    if year < 100 {
        year += if year < 70 { 2000 } else { 1900 };
    }
    let clock = it.next().unwrap_or("00:00:00");
    let mut hms = clock.split(':').map(|p| p.parse::<i64>().unwrap_or(0));
    let (h, m, sec) = (
        hms.next().unwrap_or(0),
        hms.next().unwrap_or(0),
        hms.next().unwrap_or(0),
    );
    let offset = it.next().map_or(0, zone_seconds);
    to_ms(year, month as i64 + 1, day, h, m, sec, offset)
}

fn zone_seconds(z: &str) -> i64 {
    let sign = match z.as_bytes().first() {
        Some(b'+') => 1,
        Some(b'-') => -1,
        _ => return 0,
    };
    let digits: String = z.chars().filter(char::is_ascii_digit).collect();
    if digits.len() != 4 {
        return 0;
    }
    let h: i64 = digits[..2].parse().unwrap_or(0);
    let m: i64 = digits[2..].parse().unwrap_or(0);
    sign * (h * 3600 + m * 60)
}

fn parse_iso(s: &str) -> u64 {
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return 0;
    }
    let num = |a: usize, z: usize| s.get(a..z).and_then(|v| v.parse::<i64>().ok());
    let (Some(y), Some(mo), Some(d)) = (num(0, 4), num(5, 7), num(8, 10)) else {
        return 0;
    };
    let (h, mi, se) = if b.len() >= 19 {
        (
            num(11, 13).unwrap_or(0),
            num(14, 16).unwrap_or(0),
            num(17, 19).unwrap_or(0),
        )
    } else {
        (0, 0, 0)
    };
    let tail = s.get(19..).unwrap_or("");
    let offset = match tail.find(['+', '-']) {
        Some(i) => zone_seconds(&tail[i..].replace(':', "")),
        None => 0,
    };
    to_ms(y, mo, d, h, mi, se, offset)
}

fn to_ms(year: i64, month: i64, day: i64, h: i64, m: i64, s: i64, offset: i64) -> u64 {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(1970..=2200).contains(&year) {
        return 0;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + m * 60 + s - offset;
    u64::try_from(secs).map_or(0, |v| v * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd">
<channel>
<title>Show</title>
<item>
<title>Two &amp; a half</title>
<guid isPermaLink="false">g-2</guid>
<pubDate>Tue, 10 Jun 2025 04:00:00 +0200</pubDate>
<itunes:duration>01:02:03</itunes:duration>
<enclosure url="https://cdn.example.com/two.mp3?x=1&amp;y=2" length="12345" type="audio/mpeg"/>
</item>
<item>
<title><![CDATA[One <b>]]></title>
<enclosure url='http://cdn.example.com/one.mp3' length="9"/>
<pubDate>Mon, 09 Jun 2025 04:00:00 GMT</pubDate>
<itunes:duration>754</itunes:duration>
</item>
<item><title>No audio</title></item>
<item><title>Bad</title><enclosure url="ftp://x/y.mp3"/></item>
</channel>
</rss>"#;

    #[test]
    fn items_are_read_with_their_audio() {
        let items = parse(FEED.as_bytes(), true).unwrap();
        assert_eq!(items.len(), 2, "items without https audio are dropped");
        let a = &items[0];
        assert_eq!(a.title, "Two & a half");
        assert_eq!(a.guid, "g-2");
        assert_eq!(a.url, "https://cdn.example.com/two.mp3?x=1&y=2");
        assert_eq!((a.bytes, a.duration_s), (12345, 3723));
        assert_eq!(a.published_ms, 1_749_520_800_000);
        let b = &items[1];
        assert_eq!(b.title, "One <b>");
        assert_eq!(b.url, "https://cdn.example.com/one.mp3");
        assert_eq!(b.guid, b.url);
        assert_eq!((b.duration_s, b.published_ms), (754, 1_749_441_600_000));
    }

    #[test]
    fn entity_tricks_and_bad_feeds_are_refused() {
        let bomb = r#"<?xml version="1.0"?><!DOCTYPE x [<!ENTITY a "aaaa">]><rss><channel/></rss>"#;
        assert!(parse(bomb.as_bytes(), true).is_err());
        assert!(parse(b"<html><body/></html>", true).is_err());
        assert!(parse(b"<rss><channel><item></channel></rss>", true).is_err());
        assert!(parse(b"<rss><channel><item>", true).is_ok_and(|v| v.is_empty()));
        assert!(parse(b"not xml", true).is_err());
        let deep = format!("<rss>{}{}", "<a>".repeat(40), "</a>".repeat(40));
        assert!(parse(deep.as_bytes(), true).is_err());
    }

    #[test]
    fn a_feed_is_cut_at_the_item_limit() {
        let one = "<item><title>t</title><enclosure url=\"https://c.example.com/a.mp3\"/></item>";
        let feed = format!(
            "<rss><channel>{}</channel></rss>",
            one.repeat(MAX_ITEMS + 50)
        );
        assert_eq!(parse(feed.as_bytes(), true).unwrap().len(), MAX_ITEMS);
    }

    #[test]
    fn dates_and_durations_have_forgiving_forms() {
        assert_eq!(parse_date("2025-06-10T04:00:00Z"), 1_749_528_000_000);
        assert_eq!(parse_date("10 Jun 25 04:00 +0000"), 1_749_528_000_000);
        assert_eq!(parse_date("garbage"), 0);
        assert_eq!(parse_duration("12:30"), 750);
        assert_eq!(parse_duration("1:00:00.5"), 3600);
        assert_eq!(parse_duration("x"), 0);
        assert_eq!(parse_duration("1:2:3:4"), 0);
    }

    #[test]
    fn entities_decode_only_known_forms() {
        assert_eq!(
            unescape("a &amp; b &#65; &#x42; &bogus; &"),
            "a & b A B &bogus; &"
        );
    }
}
