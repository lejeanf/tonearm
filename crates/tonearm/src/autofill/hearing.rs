use crate::library::play::xorshift;
use crate::map::sound::{FEATURES, Features};

pub const SOUND: f64 = 2.0;
const LEAST: usize = 50;
const PAIRS: usize = 4_000;
const ALIKE: f64 = 0.01;
const APART: f64 = 0.1;
const CHROMA_FROM: usize = 10;
const CHROMA: f32 = 0.45;
const LOUD: [(usize, f64); 4] = [(0, 0.5), (1, 0.5), (2, 0.5), (8, 1.0)];

#[derive(Default)]
pub struct Hearing {
    songs: Vec<Option<Heard>>,
    alike: f64,
    apart: f64,
}

struct Heard {
    sound: Features,
    energy: f32,
}

fn distance(a: &Features, b: &Features) -> f64 {
    let sum: f32 = a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum();
    f64::from(sum).sqrt()
}

fn weighed(raw: &Features) -> Features {
    let mut out = *raw;
    for n in &mut out[CHROMA_FROM..FEATURES] {
        *n *= CHROMA;
    }
    out
}

fn loudness(all: &[&Features]) -> Vec<f64> {
    let n = all.len() as f64;
    let mut out = vec![0.0; all.len()];
    for (at, weight) in LOUD {
        let of = |f: &Features| f64::from(f[at]);
        let mean = all.iter().map(|f| of(f)).sum::<f64>() / n;
        let spread = all.iter().map(|f| (of(f) - mean).powi(2)).sum::<f64>() / n;
        if spread > 0.0 {
            for (sum, f) in out.iter_mut().zip(all) {
                *sum += weight * (of(f) - mean) / spread.sqrt();
            }
        }
    }
    out
}

impl Hearing {
    pub fn new<'a>(all: impl Iterator<Item = Option<&'a Features>>) -> Self {
        let all: Vec<Option<&Features>> = all.collect();
        let known: Vec<&Features> = all.iter().copied().flatten().collect();
        if known.len() < LEAST {
            return Self::default();
        }
        let sounds: Vec<Features> = known.iter().map(|f| weighed(f)).collect();
        let mut x = 1u64;
        let mut draw = || {
            x = xorshift(x);
            &sounds[(x % sounds.len() as u64) as usize]
        };
        let mut pairs: Vec<f64> = (0..PAIRS).map(|_| distance(draw(), draw())).collect();
        pairs.sort_by(f64::total_cmp);
        let part = |p: f64| pairs[(PAIRS as f64 * p) as usize];
        let (alike, apart) = (part(ALIKE), part(APART));
        let loud = loudness(&known);
        let mut order: Vec<usize> = (0..loud.len()).collect();
        order.sort_by(|a, b| loud[*a].total_cmp(&loud[*b]));
        let mut energy = vec![0.0f32; loud.len()];
        for (rank, song) in order.into_iter().enumerate() {
            energy[song] = rank as f32 / (loud.len() - 1) as f32;
        }
        let mut heard = sounds.into_iter().zip(energy);
        let songs = all.iter().map(|f| {
            let (sound, energy) = f.and_then(|_| heard.next())?;
            Some(Heard { sound, energy })
        });
        Self {
            songs: songs.collect(),
            alike,
            apart,
        }
    }

    fn get(&self, at: usize) -> Option<&Heard> {
        self.songs.get(at)?.as_ref()
    }

    pub fn energy(&self, at: usize) -> Option<f64> {
        self.get(at).map(|h| f64::from(h.energy))
    }

    pub fn like(&self, a: usize, b: usize) -> f64 {
        let Some((a, b)) = self.get(a).zip(self.get(b)) else {
            return 0.0;
        };
        let apart = distance(&a.sound, &b.sound);
        if apart <= self.alike {
            return 1.0;
        }
        ((self.apart - apart) / (self.apart - self.alike)).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(n: usize, loud: f32) -> Features {
        let mut f = [0.0; FEATURES];
        for (i, slot) in f.iter_mut().enumerate() {
            *slot = ((n * 31 + i * 17) % 100) as f32 / 1000.0;
        }
        for at in [0, 1, 2, 8] {
            f[at] = loud;
        }
        f
    }

    fn library() -> Vec<Features> {
        (0..200)
            .map(|n| song(n, (n % 20) as f32 / 10.0 - 1.0))
            .collect()
    }

    #[test]
    fn songs_alike_score_and_opposites_do_not() {
        let mut all = library();
        all.push(all[3]);
        let h = Hearing::new(all.iter().map(Some));
        assert_eq!(h.like(3, 200), 1.0, "the same sound");
        assert_eq!(h.like(0, 19), 0.0, "quiet against loud");
        assert_eq!(h.like(3, 7), h.like(7, 3));
    }

    #[test]
    fn the_loudest_and_fastest_songs_have_the_most_energy() {
        let all = library();
        let h = Hearing::new(all.iter().map(Some));
        assert!(h.energy(0).unwrap() < 0.1, "{:?}", h.energy(0));
        assert!(h.energy(19).unwrap() > 0.9, "{:?}", h.energy(19));
        let middle = h.energy(10).unwrap();
        assert!((0.4..0.65).contains(&middle), "{middle}");
    }

    #[test]
    fn a_song_not_heard_yet_is_neither_like_nor_unlike() {
        let all = library();
        let heard = all.iter().enumerate();
        let h = Hearing::new(heard.map(|(n, f)| (n != 5).then_some(f)));
        assert_eq!((h.energy(5), h.like(5, 6)), (None, 0.0));
        assert!(h.energy(6).is_some());
        assert_eq!(h.like(6, 6), 1.0, "the songs after it keep their place");
        let few = Hearing::new(all[..LEAST - 1].iter().map(Some));
        assert_eq!((few.energy(1), few.like(1, 1)), (None, 0.0), "too few");
    }
}
