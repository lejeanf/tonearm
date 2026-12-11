//! The naming convention and the dry run. Pure.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::Value;
use tonearm_proto::library::fold;
use tonearm_proto::tidy::{Blocked, Issue, LidarrNaming, LidarrSetting, Rename};

use super::analyze::{Group, is_placeholder};
use super::parse::unscrambled;
use crate::library::model::{VARIOUS, parent, song_dir};
use crate::lidarr::LidarrError;

/// Longest folder or file name, in characters and in bytes (SMB and ext4 stop at 255).
const MAX_CHARS: usize = 120;
const MAX_BYTES: usize = 220;

const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Replaces what Windows and SMB refuse, the way Lidarr does.
fn replace_illegal(s: &str) -> String {
    let s = s.replace(": ", " - ").replace(':', "-");
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' | '/' => out.push('+'),
            '?' => out.push('!'),
            '*' => out.push('-'),
            '<' | '>' | '|' | '"' => {}
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// One folder or file name (without its extension), safe everywhere.
pub fn safe_name(s: &str) -> String {
    let mut out = String::new();
    for c in replace_illegal(s).chars() {
        let c = if c.is_whitespace() { ' ' } else { c };
        if matches!(c, ' ' | '.' | '-' | '_') && out.ends_with(c) {
            continue;
        }
        out.push(c);
    }
    let mut cut = String::new();
    for (i, c) in out.trim_start_matches([' ', '.']).chars().enumerate() {
        if i >= MAX_CHARS || cut.len() + c.len_utf8() > MAX_BYTES {
            break;
        }
        cut.push(c);
    }
    let mut name = cut.trim_end_matches([' ', '.', '-', '_']).to_owned();
    if name.is_empty() {
        name.push('_');
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    if RESERVED.contains(&stem.to_ascii_lowercase().as_str()) {
        name.insert(stem.len(), '_');
    }
    name
}

fn is_various(name: &str) -> bool {
    matches!(
        fold(name.trim()).as_str(),
        "various artists" | "various" | "va"
    )
}

fn blocked(g: &Group) -> Option<&'static str> {
    if g.songs.iter().any(|s| song_dir(&s.uri) != parent(&s.uri)) {
        return Some("a CUE sheet: left alone");
    }
    for (issue, why) in [
        (Issue::Album, "no album tag"),
        (Issue::Title, "tracks without a title"),
        (Issue::Track, "tracks without a number"),
        (Issue::Disc, "tracks without a disc number"),
        (Issue::Placeholder, "placeholder names"),
        (Issue::MixedAlbumArtist, "mixed album artist"),
        (Issue::Spelling, "artist spelled several ways"),
    ] {
        if g.issues.contains(&issue) {
            return Some(why);
        }
    }
    let readable = |v: &str| matches!(unscrambled(v), Some(Some(_)));
    if g.songs.iter().any(|s| {
        [&s.artist, &s.album_artist, &s.album, &s.title]
            .into_iter()
            .any(|v| readable(v))
    }) {
        return Some("garbled tag text");
    }
    if g.issues.contains(&Issue::Contact) {
        return Some("contact info in tags");
    }
    if g.filing_artist().is_empty() {
        return Some("no album artist, and the artists differ");
    }
    if is_placeholder(g.filing_artist()) {
        return Some("placeholder names");
    }
    None
}

fn targets(g: &Group) -> Vec<(String, String)> {
    let various = is_various(g.filing_artist());
    let artist = if various {
        VARIOUS.to_owned()
    } else {
        safe_name(g.filing_artist())
    };
    let album = match g.year {
        Some(y) => safe_name(&format!("{y} - {}", g.album)),
        None => safe_name(&g.album),
    };
    let multi = g.multi_disc();
    g.songs
        .iter()
        .map(|s| {
            let number = if multi {
                format!("{}-{:02}", s.disc.max(1), s.track)
            } else {
                format!("{:02}", s.track)
            };
            let title = if various {
                format!("{number} - {} - {}", s.artist, s.title)
            } else {
                format!("{number} - {}", s.title)
            };
            let file = s.uri.rsplit('/').next().unwrap_or(&s.uri);
            let ext = file
                .rsplit_once('.')
                .map_or_else(String::new, |(_, e)| format!(".{}", e.to_lowercase()));
            (
                s.uri.clone(),
                format!("{artist}/{album}/{}{ext}", safe_name(&title)),
            )
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct Plan {
    pub renames: Vec<Rename>,
    pub ok: u32,
    pub blocked: Vec<Blocked>,
}

impl Plan {
    pub fn blocked_files(&self) -> u32 {
        self.blocked.iter().map(|b| b.files).sum()
    }

    /// The folders files leave from or arrive in.
    pub fn folders(&self) -> usize {
        self.renames
            .iter()
            .map(|r| parent(&r.to))
            .collect::<BTreeSet<_>>()
            .len()
    }

    /// Source folder -> the one folder all its renamed files go to (`None`: several).
    pub fn moves(&self) -> BTreeMap<&str, Option<&str>> {
        let mut out: BTreeMap<&str, Option<&str>> = BTreeMap::new();
        for r in &self.renames {
            let (from, to) = (parent(&r.from), parent(&r.to));
            out.entry(from)
                .and_modify(|d| {
                    if *d != Some(to) {
                        *d = None;
                    }
                })
                .or_insert(Some(to));
        }
        out
    }
}

/// A path as a case-insensitive share sees it.
fn same_on_smb(path: &str) -> String {
    path.to_lowercase()
}

pub fn plan(groups: &[Group]) -> Plan {
    let mut plan = Plan::default();
    let mut wanted: Vec<(&Group, Vec<(String, String)>)> = Vec::new();
    let mut leave = |g: &Group, why: &str| {
        plan.blocked.push(Blocked {
            id: g.id.clone(),
            folder: g.dir.clone(),
            files: u32::try_from(g.songs.len()).unwrap_or(u32::MAX),
            reason: why.to_owned(),
        });
    };
    for g in groups {
        match blocked(g) {
            Some(why) => leave(g, why),
            None => wanted.push((g, targets(g))),
        }
    }
    let mut claims: HashMap<String, u32> = HashMap::new();
    for (_, t) in &wanted {
        for (_, to) in t {
            *claims.entry(same_on_smb(to)).or_default() += 1;
        }
    }
    let staying: BTreeSet<String> = groups
        .iter()
        .filter(|g| blocked(g).is_some())
        .flat_map(|g| g.songs.iter().map(|s| same_on_smb(&s.uri)))
        .collect();
    for (g, t) in wanted {
        let clash = t.iter().any(|(from, to)| {
            let key = same_on_smb(to);
            claims.get(&key).copied().unwrap_or_default() > 1
                || (same_on_smb(from) != key && staying.contains(&key))
        });
        if clash {
            leave(
                g,
                "two files would get the same name (see Duplicates, or the disc numbers)",
            );
            continue;
        }
        for (from, to) in t {
            if from == to {
                plan.ok += 1;
            } else {
                plan.renames.push(Rename {
                    album: g.id.clone(),
                    from,
                    to,
                });
            }
        }
    }
    plan.renames.sort_by(|a, b| a.from.cmp(&b.from));
    plan.blocked.sort_by(|a, b| a.folder.cmp(&b.folder));
    plan
}

/// The same convention in Lidarr's terms: (setting, its name in Lidarr, value).
pub(crate) const LIDARR_NAMING: [(&str, &str, &str); 6] = [
    ("renameTracks", "Rename tracks", "true"),
    (
        "replaceIllegalCharacters",
        "Replace illegal characters",
        "true",
    ),
    ("colonReplacementFormat", "Colon replacement", "4"),
    (
        "artistFolderFormat",
        "Artist folder format",
        "{Artist Name}",
    ),
    (
        "standardTrackFormat",
        "Standard track format",
        "{Release Year} - {Album Title}/{track:00} - {Track Title}",
    ),
    (
        "multiDiscTrackFormat",
        "Multi disc track format",
        "{Release Year} - {Album Title}/{medium:0}-{track:00} - {Track Title}",
    ),
];

/// The values [`LIDARR_NAMING`] stands for, in Lidarr's types.
pub fn lidarr_values() -> Vec<(&'static str, Value)> {
    LIDARR_NAMING
        .iter()
        .map(|(key, _, v)| {
            let value = match v.parse::<u8>() {
                Ok(n) => Value::from(n),
                Err(_) if *v == "true" => Value::from(true),
                Err(_) => Value::from(*v),
            };
            (*key, value)
        })
        .collect()
}

fn shown(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => "not reported".into(),
        Some(v) => v.to_string(),
    }
}

/// Lidarr's settings next to the ones that match the convention.
pub fn lidarr_naming(read: Result<Option<(Value, Value)>, LidarrError>) -> LidarrNaming {
    let (naming, tags) = match read {
        Ok(Some(v)) => v,
        Ok(None) => return LidarrNaming::default(),
        Err(e) => {
            return LidarrNaming {
                set_up: true,
                error: Some(e.problem().words()),
                ..LidarrNaming::default()
            };
        }
    };
    let settings: Vec<LidarrSetting> = LIDARR_NAMING
        .iter()
        .map(|(key, name, wanted)| LidarrSetting {
            name: (*name).to_owned(),
            current: shown(naming.get(key)),
            wanted: (*wanted).to_owned(),
        })
        .collect();
    LidarrNaming {
        set_up: true,
        matches: settings.iter().all(|s| s.current == s.wanted),
        settings,
        write_tags: shown(tags.get("writeAudioTags")),
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tidy::analyze::{analyze, tests::song};

    fn plan_of(songs: Vec<crate::library::model::DbSong>) -> Plan {
        plan(&analyze(songs).0)
    }

    #[test]
    fn names_are_safe_on_smb() {
        for (from, to) in [
            ("AC/DC", "AC+DC"),
            ("Who: Are You?", "Who - Are You!"),
            ("3:00", "3-00"),
            ("a*b <c> |d| \"e\"", "a-b c d e"),
            ("  ...And Justice", "And Justice"),
            ("R.E.M.", "R.E.M"),
            ("Wait... what", "Wait. what"),
            ("CON", "CON_"),
            ("nul.live", "nul_.live"),
            ("???", "!!!"),
            ("***", "_"),
            ("tab\there", "tab here"),
        ] {
            assert_eq!(safe_name(from), to, "{from:?}");
        }
        let long = safe_name(&"é".repeat(300));
        assert!(long.chars().count() <= MAX_CHARS && long.len() <= MAX_BYTES);
        let wide = safe_name(&"東".repeat(300));
        assert!(wide.len() <= MAX_BYTES && !wide.is_empty());
    }

    #[test]
    fn the_convention() {
        let p = plan_of(vec![song(
            "x/a.FLAC",
            "The Cure",
            "Disintegration",
            2,
            "Pictures of You",
        )]);
        assert_eq!(
            p.renames[0].to,
            "The Cure/2001 - Disintegration/02 - Pictures of You.flac"
        );
        let mut no_year = song("x/a.mp3", "A", "B", 1, "C");
        no_year.year = None;
        assert_eq!(plan_of(vec![no_year]).renames[0].to, "A/B/01 - C.mp3");
        let done = plan_of(vec![song("A/2001 - B/01 - C.mp3", "A", "B", 1, "C")]);
        assert_eq!((done.ok, done.renames.len()), (1, 0));
    }

    #[test]
    fn discs_and_compilations() {
        let mut one = song("w/CD1/1.flac", "Pink Floyd", "The Wall", 1, "In the Flesh");
        one.disc = 1;
        let mut two = song("w/CD2/1.flac", "Pink Floyd", "The Wall", 1, "Hey You");
        two.disc = 2;
        let to: Vec<String> = plan_of(vec![one, two])
            .renames
            .into_iter()
            .map(|r| r.to)
            .collect();
        assert_eq!(
            to,
            [
                "Pink Floyd/2001 - The Wall/1-01 - In the Flesh.flac",
                "Pink Floyd/2001 - The Wall/2-01 - Hey You.flac",
            ]
        );
        let mut mix = song("v/1.mp3", "Dick Dale", "Pulp Fiction", 1, "Misirlou");
        mix.album_artist = "VA".into();
        assert_eq!(
            plan_of(vec![mix]).renames[0].to,
            "Various Artists/2001 - Pulp Fiction/01 - Dick Dale - Misirlou.mp3"
        );
    }

    #[test]
    fn what_is_not_known_is_left_alone() {
        let untitled = song("a/1.mp3", "A", "B", 1, "");
        let cue = song("b/Album.cue/track0001", "A", "C", 1, "x");
        let p = plan_of(vec![untitled, cue]);
        assert!(p.renames.is_empty());
        assert_eq!(p.blocked_files(), 2);
    }

    #[test]
    fn only_garbled_text_that_reads_back_blocks_a_rename() {
        use crate::mpd::fake::wrong_byte_order;
        let garbled = plan_of(vec![song(
            "x/1.mp3",
            &wrong_byte_order("Piet Stevens"),
            "B",
            1,
            "C",
        )]);
        assert!(garbled.renames.is_empty());
        assert_eq!(garbled.blocked_files(), 1);
        let chinese = plan_of(vec![song(
            "x/1.mp3",
            "\u{4e00}\u{4e00}\u{4e00}",
            "B",
            1,
            "C",
        )]);
        assert_eq!(chinese.renames.len(), 1, "never in the way of correct tags");
    }

    #[test]
    fn clashes_are_blocked_whatever_the_case() {
        let p = plan_of(vec![
            song("a/1.mp3", "Abc", "B", 1, "Song"),
            song("b/1.mp3", "Abc", "B", 1, "SONG"),
        ]);
        assert!(p.renames.is_empty(), "{:?}", p.renames);
        assert_eq!(p.blocked.len(), 2);
    }
}
