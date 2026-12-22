use crate::route::Route;

const KEEP: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub struct Anchor {
    pub href: String,
    pub top: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub y: i32,
    pub anchor: Option<Anchor>,
}

#[derive(Default)]
pub struct Trail {
    entries: Vec<(u32, Route)>,
    places: Vec<(u32, Place)>,
    at: u32,
}

impl Trail {
    pub fn start(&mut self, state: Option<u32>, route: Route) -> Option<u32> {
        let at = state.unwrap_or(0);
        self.entries = vec![(at, route)];
        self.places.clear();
        self.at = at;
        state.is_none().then_some(at)
    }

    pub fn arrive(&mut self, state: Option<u32>, to: Route) -> Option<u32> {
        match state {
            Some(i) if self.entries.iter().any(|&(n, r)| n == i && r == to) => {
                self.at = i;
                None
            }
            Some(_) => self.start(state, to),
            None if self.entries.is_empty() => self.start(None, to),
            None => {
                self.entries.retain(|&(n, _)| n <= self.at);
                self.places.retain(|&(n, _)| n <= self.at);
                self.at += 1;
                self.entries.push((self.at, to));
                let extra = self.entries.len().saturating_sub(KEEP);
                self.entries.drain(..extra);
                let oldest = self.entries.first().map_or(self.at, |&(n, _)| n);
                self.places.retain(|&(n, _)| n >= oldest);
                Some(self.at)
            }
        }
    }

    pub fn leave(&mut self, place: Place) {
        let at = self.at;
        self.places.retain(|&(n, _)| n != at);
        self.places.push((at, place));
    }

    pub fn place(&self) -> Option<Place> {
        self.places
            .iter()
            .find(|&&(n, _)| n == self.at)
            .map(|(_, p)| p.clone())
    }

    pub fn previous(&self) -> Option<Route> {
        let before = self.at.checked_sub(1)?;
        self.entries
            .iter()
            .find(|&&(n, _)| n == before)
            .map(|&(_, r)| r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_to_the_page_before_is_a_new_entry() {
        let mut t = Trail::default();
        t.start(Some(0), Route::Artists);
        assert_eq!(t.arrive(None, Route::Artist(1)), Some(1));
        assert_eq!(t.arrive(None, Route::Album(2)), Some(2));
        assert_eq!(t.arrive(None, Route::Player), Some(3));
        assert_eq!(t.arrive(None, Route::Album(2)), Some(4));
        assert_eq!(t.previous(), Some(Route::Player));
        assert_eq!(t.arrive(None, Route::Artist(1)), Some(5));
        assert_eq!(t.previous(), Some(Route::Album(2)));
    }

    #[test]
    fn a_traversal_moves_along_and_a_new_entry_cuts_what_was_ahead() {
        let mut t = Trail::default();
        t.start(None, Route::Artists);
        t.arrive(None, Route::Artist(1));
        t.arrive(None, Route::Album(2));
        assert_eq!(t.arrive(Some(1), Route::Artist(1)), None);
        assert_eq!(t.previous(), Some(Route::Artists));
        assert_eq!(t.arrive(Some(2), Route::Album(2)), None);
        assert_eq!(t.previous(), Some(Route::Artist(1)));
        t.arrive(Some(0), Route::Artists);
        assert_eq!(t.arrive(None, Route::Radios), Some(1));
        assert_eq!(t.previous(), Some(Route::Artists));
    }

    #[test]
    fn an_unknown_index_starts_the_trail_there() {
        let mut t = Trail::default();
        t.start(Some(5), Route::Album(2));
        assert_eq!(t.previous(), None);
        assert_eq!(t.arrive(Some(4), Route::Artist(1)), None);
        assert_eq!(t.previous(), None);
    }

    fn at(y: i32) -> Place {
        Place { y, anchor: None }
    }

    #[test]
    fn a_place_comes_back_with_its_entry_and_a_new_entry_has_none() {
        let mut t = Trail::default();
        t.start(None, Route::Artists);
        t.leave(at(900));
        t.arrive(None, Route::Artist(1));
        assert_eq!(t.place(), None, "a link opens at the top");
        t.leave(at(120));
        t.arrive(None, Route::Album(2));
        t.arrive(Some(1), Route::Artist(1));
        assert_eq!(t.place(), Some(at(120)));
        t.arrive(Some(0), Route::Artists);
        assert_eq!(t.place(), Some(at(900)));
        t.leave(at(950));
        t.arrive(None, Route::Radios);
        assert_eq!(t.place(), None);
        t.arrive(Some(0), Route::Artists);
        assert_eq!(t.place(), Some(at(950)), "the latest place left");
    }

    #[test]
    fn a_cut_entry_takes_its_place_with_it() {
        let mut t = Trail::default();
        t.start(None, Route::Artists);
        t.arrive(None, Route::Artist(1));
        t.leave(at(500));
        t.arrive(Some(0), Route::Artists);
        t.arrive(None, Route::Artist(1));
        assert_eq!(t.place(), None);
    }

    #[test]
    fn the_trail_stays_short() {
        let mut t = Trail::default();
        t.start(None, Route::Artists);
        for i in 0..100 {
            t.arrive(None, Route::Album(i));
        }
        assert!(t.entries.len() <= KEEP);
        assert_eq!(t.previous(), Some(Route::Album(98)));
    }
}
