use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LibraryStatus {
    pub hash: String,
    pub artists: u32,
    pub albums: u32,
    pub tracks: u32,
    pub scanning: bool,
    pub built_ms: u64,
    #[serde(default)]
    pub build_ms: u32,
    pub covers: CoverCounts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ListStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_ms: Option<u64>,
    pub albums: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shrunk_from: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FixCounts {
    pub covers: u32,
    pub tags: u32,
    pub names: u32,
    pub duplicates: u32,
    pub rev: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CoverCounts {
    pub missing: u32,
    pub low_res: u32,
    pub unchecked: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverFlag {
    #[default]
    Unchecked,
    Ok,
    LowRes,
    Missing,
}

pub const LOW_RES_PX: u32 = 500;

pub const THUMB_SMALL: u32 = 96;
pub const THUMB_LARGE: u32 = 360;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LibraryIndex {
    pub hash: String,
    pub artists: Vec<IndexArtist>,
    pub albums: Vec<IndexAlbum>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexArtist {
    pub id: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sort: String,
    pub albums: Vec<u32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub photo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<u32>,
}

impl IndexArtist {
    pub fn sort_key(&self) -> &str {
        if self.sort.is_empty() {
            &self.name
        } else {
            &self.sort
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexAlbum {
    pub id: u32,
    pub title: String,
    pub artist: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    pub tracks: u16,
    #[serde(default, skip_serializing_if = "is_false")]
    pub multi_disc: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub compilation: bool,
    pub secs: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub format: String,
    pub cover: CoverFlag,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover_v: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub added: u64,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibTrack {
    pub uri: String,
    pub title: String,
    pub disc: u16,
    pub no: u16,
    pub ms: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artist: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AlbumTracks {
    pub album: u32,
    pub tracks: Vec<LibTrack>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TrackHits {
    pub hits: Vec<TrackHit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackHit {
    pub album: u32,
    pub track: LibTrack,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LibItem {
    Artist { id: u32 },
    Album { id: u32 },
    Track { uri: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtistImage {
    Album,
    Photo,
    Pick { v: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureState {
    Choose,
    NotFound,
    Album,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoChoice {
    pub v: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistPicture {
    pub id: u32,
    pub name: String,
    pub state: PictureState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<PhotoChoice>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistPictures {
    pub on: bool,
    pub with_photo: u32,
    pub pending: u32,
    pub artists: Vec<ArtistPicture>,
}

pub const MAX_QUERY_CHARS: usize = 100;
pub const MAX_TRACK_HITS: usize = 30;

pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(c.to_ascii_lowercase());
            continue;
        }
        for l in c.to_lowercase() {
            match l {
                'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => out.push('a'),
                'æ' => out.push_str("ae"),
                'ç' | 'ć' | 'č' => out.push('c'),
                'ď' | 'đ' | 'ð' => out.push('d'),
                'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => out.push('e'),
                'ğ' => out.push('g'),
                'ì' | 'í' | 'î' | 'ï' | 'ī' | 'ı' => out.push('i'),
                'ł' | 'ľ' => out.push('l'),
                'ñ' | 'ń' | 'ň' => out.push('n'),
                'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => out.push('o'),
                'œ' => out.push_str("oe"),
                'ř' => out.push('r'),
                'ś' | 'š' | 'ş' => out.push('s'),
                'ß' => out.push_str("ss"),
                'ť' | 'ţ' => out.push('t'),
                'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => out.push('u'),
                'ý' | 'ÿ' => out.push('y'),
                'ź' | 'ż' | 'ž' => out.push('z'),
                '\u{2018}' | '\u{2019}' => out.push('\''),
                '\u{201c}' | '\u{201d}' => out.push('"'),
                '\u{2010}'..='\u{2015}' => out.push('-'),
                other => out.push(other),
            }
        }
    }
    out
}

pub fn search_key(s: &str) -> String {
    let folded = fold(s);
    let mut out = String::with_capacity(folded.len());
    let mut gap = false;
    let push = |out: &mut String, gap: &mut bool, part: &str| {
        if *gap && !out.is_empty() {
            out.push(' ');
        }
        *gap = false;
        out.push_str(part);
    };
    for c in folded.chars() {
        match c {
            '\'' | '`' | '\u{b4}' | '\u{2bc}' | '\u{300}'..='\u{36f}' => {}
            '&' => {
                gap = true;
                push(&mut out, &mut gap, "and");
                gap = true;
            }
            '\u{fe}' => push(&mut out, &mut gap, "th"),
            c if c.is_whitespace() || c.is_ascii_punctuation() => gap = true,
            '\u{a1}' | '\u{ab}' | '\u{b7}' | '\u{bb}' | '\u{bf}' | '\u{2022}' | '\u{2026}' => {
                gap = true;
            }
            c => push(&mut out, &mut gap, c.encode_utf8(&mut [0; 4])),
        }
    }
    if out.is_empty() {
        folded.trim().to_owned()
    } else {
        out
    }
}

#[derive(Clone, Copy, Default)]
pub struct Letters {
    single: u64,
    pairs: u64,
}

impl Letters {
    pub fn add(&mut self, key: &str) {
        let mut before = None;
        for &b in key.as_bytes() {
            self.single |= 1 << (b % 64);
            if let Some(a) = before {
                self.pairs |= 1 << ((u32::from(a) * 31 + u32::from(b)) % 64);
            }
            before = Some(b);
        }
    }
}

pub struct Query {
    key: String,
    words: Vec<String>,
    letters: Letters,
}

impl Query {
    pub fn new(text: &str) -> Option<Self> {
        let key = search_key(text.trim());
        let words: Vec<String> = key.split(' ').map(str::to_owned).collect();
        let mut letters = Letters::default();
        for word in &words {
            letters.add(word);
        }
        (!key.is_empty()).then_some(Self {
            key,
            words,
            letters,
        })
    }

    pub fn may_match(&self, has: Letters) -> bool {
        has.single & self.letters.single == self.letters.single
            && has.pairs & self.letters.pairs == self.letters.pairs
    }

    pub fn rank(&self, name: &str, guest: &str, about: &str) -> Option<u8> {
        let mut own = false;
        let mut all_in_name = true;
        for word in &self.words {
            let in_name = name.contains(word.as_str());
            all_in_name &= in_name;
            let mine = in_name || guest.contains(word.as_str());
            own |= mine;
            if !mine && !about.contains(word.as_str()) {
                return None;
            }
        }
        own.then(|| {
            if name == self.key {
                0
            } else if name.starts_with(&self.key) {
                1
            } else if all_in_name {
                2
            } else {
                3
            }
        })
    }
}

pub fn sort_key(name: &str, explicit: &str) -> String {
    let base = if explicit.trim().is_empty() {
        name.trim()
    } else {
        explicit.trim()
    };
    let folded = fold(base);
    match folded.strip_prefix("the ") {
        Some(rest) if explicit.trim().is_empty() && !rest.trim().is_empty() => {
            rest.trim_start().to_owned()
        }
        _ => folded,
    }
}

pub fn bucket(sort_key: &str) -> char {
    match fold(sort_key).chars().next() {
        Some(c) if c.is_ascii_lowercase() => c.to_ascii_uppercase(),
        _ => '#',
    }
}

pub const LETTERS: [char; 27] = [
    'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'S',
    'T', 'U', 'V', 'W', 'X', 'Y', 'Z', '#',
];

pub fn letter_rank(c: char) -> usize {
    LETTERS.iter().position(|&l| l == c).unwrap_or(26)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_key_keeps_only_the_words() {
        assert_eq!(search_key("Rock 'n' Roll #1 [Live]"), "rock n roll 1 live");
        assert_eq!(search_key("M\u{fc}ller & S\u{f8}n"), "muller and son");
        assert_eq!(search_key("A&B"), "a and b");
        assert_eq!(search_key("\u{de}\u{f3}rsd\u{f3}ttir"), "thorsdottir");
        assert_eq!(
            search_key("Sen\u{303}ales  \u{2026} Don\u{2019}t"),
            "senales dont"
        );
        assert_eq!(search_key("!!!"), "!!!");
        assert_eq!(search_key("\u{6771}\u{4eac}"), "\u{6771}\u{4eac}");
        assert!(Query::new("  ").is_none());
    }

    #[test]
    fn the_letter_filter_never_drops_a_match() {
        let names = [
            "amber harbour 1",
            "rock n roll 1 live",
            "thorsdottir",
            "\u{6771}\u{4eac}",
            "a",
        ];
        for name in names {
            let mut has = Letters::default();
            has.add(name);
            let chars: Vec<char> = name.chars().collect();
            for from in 0..chars.len() {
                for to in from + 1..=chars.len() {
                    let part: String = chars[from..to].iter().collect();
                    if let Some(q) = Query::new(&part) {
                        assert!(q.may_match(has), "{part:?} in {name:?}");
                    }
                }
            }
        }
        let mut has = Letters::default();
        has.add("glass orchard");
        assert!(!Query::new("harbour").is_some_and(|q| q.may_match(has)));
    }

    #[test]
    fn folding_drops_case_and_accents() {
        assert_eq!(fold("Björk"), "bjork");
        assert_eq!(fold("ÉMILIE Simon"), "emilie simon");
        assert_eq!(fold("Sigur Rós"), "sigur ros");
        assert_eq!(fold("Straße"), "strasse");
        assert_eq!(fold("Don\u{2019}t"), "don't");
        assert_eq!(fold("東京"), "東京");
    }

    #[test]
    fn sort_keys_move_the_article_away_and_respect_tags() {
        assert_eq!(sort_key("The Beatles", ""), "beatles");
        assert_eq!(sort_key("Theatre of Hate", ""), "theatre of hate");
        assert_eq!(sort_key("The", ""), "the");
        assert_eq!(sort_key("David Bowie", "Bowie, David"), "bowie, david");
        assert_eq!(sort_key("The The", "The The"), "the the");
    }

    #[test]
    fn buckets_are_letters_or_hash() {
        assert_eq!(bucket("beatles"), 'B');
        assert_eq!(bucket("Émilie"), 'E');
        assert_eq!(bucket("3 fathoms"), '#');
        assert_eq!(bucket(""), '#');
        assert_eq!(bucket("東京"), '#');
        assert_eq!(letter_rank('A'), 0);
        assert_eq!(letter_rank('#'), 26);
    }

    #[test]
    fn index_and_items_round_trip_compactly() {
        let idx = LibraryIndex {
            hash: "ab12".into(),
            artists: vec![IndexArtist {
                id: 7,
                name: "The Example Band".into(),
                sort: "example band".into(),
                albums: vec![9],
                photo: String::new(),
                fallback: None,
            }],
            albums: vec![IndexAlbum {
                id: 9,
                title: "First Light".into(),
                artist: 7,
                year: Some(2001),
                tracks: 5,
                multi_disc: false,
                compilation: false,
                secs: 1170,
                format: String::new(),
                cover: CoverFlag::Missing,
                cover_v: String::new(),
                added: 0,
            }],
        };
        let json = serde_json::to_string(&idx).unwrap();
        assert!(!json.contains("multi_disc"), "{json}");
        assert!(!json.contains("cover_v"), "{json}");
        assert!(!json.contains("added"), "{json}");
        assert!(
            !json.contains("photo") && !json.contains("fallback"),
            "{json}"
        );
        assert!(json.contains(r#""cover":"missing""#), "{json}");
        assert_eq!(serde_json::from_str::<LibraryIndex>(&json).unwrap(), idx);
        let item: LibItem = serde_json::from_str(r#"{"kind":"track","uri":"a/b.flac"}"#).unwrap();
        assert_eq!(
            item,
            LibItem::Track {
                uri: "a/b.flac".into()
            }
        );
        assert!(serde_json::from_str::<LibItem>(r#"{"kind":"album"}"#).is_err());
    }
}
