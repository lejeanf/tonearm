use tonearm_proto::library::fold;

pub const LIKE: f64 = 1.5;
const OTHER_FAMILY: f64 = 0.45;
const SAME: f64 = 0.15;
const FAR: f64 = 0.6;
const ARC: [f64; 12] = [
    0.0, 0.05, 0.12, 0.2, 0.28, 0.35, 0.2, 0.0, -0.15, -0.2, -0.1, -0.05,
];
const STEP: f64 = 0.18;
const TURN: f64 = 0.5;
const UNKNOWN: f64 = 0.4;
const LEAST: f64 = 0.03;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Electronic,
    Rock,
    Soul,
    HipHop,
    Song,
    Classical,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Feel {
    pub energy: f64,
    pub light: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mood {
    pub energy: f64,
    light: f64,
    family: Family,
}

use Family::{Classical, Electronic, HipHop, Rock, Song, Soul};

const GENRES: [(&str, f64, f64, Family); 118] = [
    ("ambient", 0.1, 0.5, Electronic),
    ("dark ambient", 0.1, 0.1, Electronic),
    ("drone", 0.1, 0.25, Electronic),
    ("new age", 0.1, 0.7, Electronic),
    ("chillout", 0.25, 0.65, Electronic),
    ("chillwave", 0.35, 0.65, Electronic),
    ("lounge", 0.3, 0.7, Electronic),
    ("downtempo", 0.3, 0.5, Electronic),
    ("trip hop", 0.35, 0.3, Electronic),
    ("idm", 0.5, 0.4, Electronic),
    ("electronic", 0.55, 0.5, Electronic),
    ("electronica", 0.5, 0.5, Electronic),
    ("electro", 0.7, 0.5, Electronic),
    ("experimental", 0.35, 0.3, Electronic),
    ("glitch", 0.45, 0.4, Electronic),
    ("dance", 0.75, 0.8, Electronic),
    ("edm", 0.85, 0.75, Electronic),
    ("house", 0.7, 0.7, Electronic),
    ("deep house", 0.5, 0.6, Electronic),
    ("tech house", 0.75, 0.55, Electronic),
    ("techno", 0.8, 0.35, Electronic),
    ("minimal", 0.55, 0.4, Electronic),
    ("dub techno", 0.45, 0.35, Electronic),
    ("trance", 0.8, 0.65, Electronic),
    ("psytrance", 0.9, 0.5, Electronic),
    ("garage", 0.65, 0.55, Electronic),
    ("dubstep", 0.7, 0.25, Electronic),
    ("breakbeat", 0.75, 0.55, Electronic),
    ("big beat", 0.8, 0.6, Electronic),
    ("jungle", 0.85, 0.45, Electronic),
    ("drum bass", 0.85, 0.45, Electronic),
    ("hardcore", 0.95, 0.3, Rock),
    ("gabber", 1.0, 0.25, Electronic),
    ("industrial", 0.8, 0.15, Electronic),
    ("ebm", 0.75, 0.25, Electronic),
    ("synthwave", 0.6, 0.55, Electronic),
    ("synthpop", 0.6, 0.65, Electronic),
    ("synth pop", 0.6, 0.65, Electronic),
    ("electropop", 0.65, 0.75, Electronic),
    ("rock", 0.65, 0.55, Rock),
    ("classic rock", 0.65, 0.65, Rock),
    ("soft rock", 0.4, 0.65, Rock),
    ("hard rock", 0.8, 0.5, Rock),
    ("post rock", 0.4, 0.35, Rock),
    ("krautrock", 0.55, 0.45, Rock),
    ("progressive rock", 0.55, 0.45, Rock),
    ("prog rock", 0.55, 0.45, Rock),
    ("psychedelic", 0.5, 0.5, Rock),
    ("space rock", 0.5, 0.4, Rock),
    ("art rock", 0.5, 0.45, Rock),
    ("math rock", 0.7, 0.5, Rock),
    ("stoner rock", 0.7, 0.35, Rock),
    ("indie", 0.55, 0.55, Rock),
    ("alternative", 0.6, 0.45, Rock),
    ("grunge", 0.75, 0.25, Rock),
    ("britpop", 0.65, 0.7, Rock),
    ("shoegaze", 0.5, 0.4, Rock),
    ("dream pop", 0.35, 0.55, Rock),
    ("slowcore", 0.2, 0.25, Rock),
    ("emo", 0.65, 0.3, Rock),
    ("noise", 0.8, 0.15, Rock),
    ("no wave", 0.75, 0.25, Rock),
    ("new wave", 0.6, 0.6, Rock),
    ("cold wave", 0.5, 0.2, Rock),
    ("coldwave", 0.5, 0.2, Rock),
    ("darkwave", 0.5, 0.2, Rock),
    ("gothic", 0.5, 0.15, Rock),
    ("post punk", 0.65, 0.3, Rock),
    ("punk", 0.9, 0.55, Rock),
    ("metal", 0.9, 0.25, Rock),
    ("doom", 0.6, 0.1, Rock),
    ("rock roll", 0.75, 0.85, Rock),
    ("rockabilly", 0.75, 0.85, Rock),
    ("surf", 0.7, 0.85, Rock),
    ("jazz", 0.4, 0.55, Soul),
    ("cool jazz", 0.3, 0.55, Soul),
    ("smooth jazz", 0.3, 0.7, Soul),
    ("vocal jazz", 0.3, 0.6, Soul),
    ("free jazz", 0.65, 0.35, Soul),
    ("bebop", 0.6, 0.6, Soul),
    ("hard bop", 0.6, 0.55, Soul),
    ("swing", 0.6, 0.85, Soul),
    ("big band", 0.6, 0.8, Soul),
    ("fusion", 0.6, 0.6, Soul),
    ("acid jazz", 0.55, 0.7, Soul),
    ("nu jazz", 0.45, 0.6, Soul),
    ("soul", 0.5, 0.65, Soul),
    ("neo soul", 0.4, 0.6, Soul),
    ("funk", 0.7, 0.85, Soul),
    ("disco", 0.75, 0.9, Soul),
    ("boogie", 0.7, 0.85, Soul),
    ("motown", 0.6, 0.85, Soul),
    ("r b", 0.5, 0.6, Soul),
    ("rnb", 0.5, 0.6, Soul),
    ("gospel", 0.55, 0.8, Soul),
    ("blues", 0.45, 0.35, Soul),
    ("hip hop", 0.6, 0.45, HipHop),
    ("rap", 0.65, 0.4, HipHop),
    ("trap", 0.7, 0.3, HipHop),
    ("instrumental hip hop", 0.35, 0.5, HipHop),
    ("pop", 0.6, 0.75, Song),
    ("folk", 0.3, 0.5, Song),
    ("singer songwriter", 0.25, 0.45, Song),
    ("country", 0.45, 0.6, Song),
    ("americana", 0.4, 0.5, Song),
    ("bluegrass", 0.6, 0.7, Song),
    ("chanson", 0.35, 0.5, Song),
    ("world", 0.5, 0.65, Song),
    ("latin", 0.65, 0.8, Song),
    ("bossa nova", 0.25, 0.75, Song),
    ("afrobeat", 0.7, 0.8, Song),
    ("reggae", 0.45, 0.75, Song),
    ("dub", 0.35, 0.45, Song),
    ("ska", 0.75, 0.9, Song),
    ("classical", 0.3, 0.5, Classical),
    ("opera", 0.45, 0.45, Classical),
    ("soundtrack", 0.35, 0.4, Classical),
    ("minimalism", 0.25, 0.45, Classical),
];

const CALMER: [&str; 11] = [
    "acoustic",
    "acoustique",
    "ambient",
    "ballad",
    "interlude",
    "intro",
    "lullaby",
    "outro",
    "piano",
    "slow",
    "unplugged",
];
const LIVELIER: [&str; 5] = ["club", "dance", "live", "remix", "extended"];

fn words(text: &str) -> String {
    let text = fold(text);
    let words = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !["and", "n"].contains(w));
    format!(" {} ", words.collect::<Vec<_>>().join(" "))
}

fn has(text: &str, phrase: &str) -> bool {
    text.contains(&format!(" {phrase} "))
}

impl Mood {
    pub fn feel(self) -> Feel {
        Feel {
            energy: self.energy,
            light: Some(self.light),
        }
    }

    pub fn of_genre(name: &str) -> Option<Self> {
        let text = words(name);
        let found: Vec<_> = GENRES.iter().filter(|g| has(&text, g.0)).collect();
        let own: Vec<_> = found
            .iter()
            .filter(|g| !found.iter().any(|f| f.0 != g.0 && has(&words(f.0), g.0)))
            .collect();
        let family = own.first()?.3;
        let n = own.len() as f64;
        Some(Self {
            energy: own.iter().map(|g| g.1).sum::<f64>() / n,
            light: own.iter().map(|g| g.2).sum::<f64>() / n,
            family,
        })
    }

    pub fn of_song(self, title: &str) -> Self {
        let text = words(title);
        let any = |list: &[&str]| list.iter().any(|w| has(&text, w));
        let by = match (any(&CALMER), any(&LIVELIER)) {
            (true, false) => -0.15,
            (false, true) => 0.1,
            _ => 0.0,
        };
        Self {
            energy: (self.energy + by).clamp(0.0, 1.0),
            ..self
        }
    }

    pub fn like(self, other: Self) -> f64 {
        let apart = (self.energy - other.energy).hypot(self.light - other.light);
        let near = ((FAR - apart) / (FAR - SAME)).clamp(0.0, 1.0);
        let family = if self.family == other.family {
            1.0
        } else {
            OTHER_FAMILY
        };
        LIKE * near * family
    }
}

fn bell(apart: f64, width: f64) -> f64 {
    LEAST + (1.0 - LEAST) * (-(apart / width).powi(2)).exp()
}

pub fn wanted(usual: f64, played: usize) -> f64 {
    (usual + ARC[played % ARC.len()]).clamp(0.1, 0.95)
}

pub fn fit(song: Option<Feel>, before: Option<Feel>, wanted: f64) -> f64 {
    let Some(song) = song else { return UNKNOWN };
    let lights = song.light.zip(before.and_then(|b| b.light));
    let turn = lights.map_or(1.0, |(a, b)| bell(a - b, TURN));
    bell(song.energy - wanted, STEP) * turn
}

#[cfg(test)]
mod tests {
    use super::*;

    fn energy(genre: &str) -> f64 {
        Mood::of_genre(genre).expect(genre).energy
    }

    #[test]
    fn a_genre_is_read_however_it_is_written() {
        for (a, b) in [
            ("Drum & Bass", "drum and bass"),
            ("Drum'n'Bass", "drum bass"),
            ("Hip-Hop", "hip hop"),
            ("R&B", "r b"),
            ("Post-Rock", "post rock"),
        ] {
            assert_eq!(Mood::of_genre(a), Mood::of_genre(b), "{a}");
            assert!(Mood::of_genre(a).is_some(), "{a}");
        }
        assert_eq!(energy("Deep House"), 0.5, "not the mean with House");
        assert!((energy("Ambient; Techno") - 0.45).abs() < 1e-9);
        assert_eq!(Mood::of_genre("Audiobook"), None);
        assert_eq!(Mood::of_genre("Popcorn"), None, "whole words only");
    }

    #[test]
    fn a_mood_is_close_to_its_neighbours_and_far_from_its_opposite() {
        let like = |a, b| Mood::of_genre(a).unwrap().like(Mood::of_genre(b).unwrap());
        assert_eq!(like("Funk", "Disco"), LIKE);
        assert!(like("Ambient", "Downtempo") > like("Ambient", "House"));
        assert_eq!(like("Ambient", "Metal"), 0.0);
        assert!(like("Folk", "Post-Rock") < LIKE / 2.0, "another family");
    }

    #[test]
    fn a_title_can_calm_or_lift_a_song() {
        let rock = Mood::of_genre("Rock").unwrap();
        assert!(rock.of_song("Song (Acoustic)").energy < rock.energy);
        assert!(rock.of_song("Song (Club Remix)").energy > rock.energy);
        assert_eq!(rock.of_song("Alive"), rock);
    }

    #[test]
    fn the_arc_climbs_peaks_and_rests() {
        let at = |n| wanted(0.5, n);
        assert_eq!(at(0), 0.5, "it starts where you are");
        assert!((1..=5).all(|n| at(n) > at(n - 1)), "it climbs");
        assert!((6..=9).all(|n| at(n) < at(n - 1)), "then it rests");
        assert_eq!(at(12), at(0), "and starts again");
    }
}
