use crate::route::Route;

const KEEP: usize = 32;

/// The pages of this tab's history entries, found again by the index each entry carries in its
/// `history.state`.
#[derive(Default)]
pub struct Trail {
    entries: Vec<(u32, Route)>,
    at: u32,
}

impl Trail {
    /// The page this load starts on. Returns the index to store in the entry when it has none.
    pub fn start(&mut self, state: Option<u32>, route: Route) -> Option<u32> {
        let at = state.unwrap_or(0);
        self.entries = vec![(at, route)];
        self.at = at;
        state.is_none().then_some(at)
    }

    /// A hash change to `to`. `state` is the entry's stored index: present on a traversal (Back,
    /// Forward, a swipe, the arrow), absent on a new entry, whose index is returned for storing.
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
                self.at += 1;
                self.entries.push((self.at, to));
                let extra = self.entries.len().saturating_sub(KEEP);
                self.entries.drain(..extra);
                Some(self.at)
            }
        }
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
