//! Invented sample data for the pages that are still previews.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverState {
    Ok,
    Missing,
    LowRes,
    Wanted,
    NoCover,
}

impl CoverState {
    pub fn has_image(self) -> bool {
        matches!(self, CoverState::Ok | CoverState::LowRes)
    }
}

pub const PLAYLIST_SEEDS: [&str; 4] = ["Morning", "Dinner", "Long drive", "Focus"];

pub fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter(|w| w.chars().next().is_some_and(char::is_alphanumeric))
        .take(2)
        .filter_map(|w| w.chars().next())
        .flat_map(char::to_uppercase)
        .collect()
}

pub fn hue(name: &str) -> u32 {
    name.bytes()
        .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)))
        % 360
}

/// (day, time, source, message), newest first
pub const ACTIVITY: [(&str, &str, &str, &str); 12] = [
    (
        "Today",
        "07:42",
        "Automations",
        "Coffee rule: monitors on, playing Morning",
    ),
    (
        "Today",
        "07:41",
        "Room audio",
        "Monitors on (cuemix-web answered in 38 ms)",
    ),
    (
        "Today",
        "07:12",
        "Library",
        "Rescan finished: 40 artists, 120 albums",
    ),
    (
        "Today",
        "07:10",
        "Library",
        "Rescan started (every 6 hours)",
    ),
    (
        "Yesterday",
        "22:05",
        "Room audio",
        "Headphones off: faded to silence",
    ),
    (
        "Yesterday",
        "21:30",
        "Requests",
        "Imported: Salt Meadow · Aster Quill",
    ),
    (
        "Yesterday",
        "21:14",
        "Requests",
        "Downloading: Salt Meadow (63 %)",
    ),
    (
        "Yesterday",
        "20:58",
        "Player",
        "Playing Long drive on Analog output",
    ),
    (
        "Yesterday",
        "20:57",
        "Requests",
        "Requested: Salt Meadow · Aster Quill",
    ),
    (
        "Yesterday",
        "09:00",
        "Library",
        "Weekly cover re-check: 2 wanted albums, 0 found",
    ),
    (
        "Monday",
        "07:30",
        "Automations",
        "Coffee rule skipped: already ran today",
    ),
    ("Monday", "06:00", "Player", "Server started"),
];
pub const SOURCES: [&str; 5] = ["Player", "Library", "Requests", "Automations", "Room audio"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_and_hues() {
        assert_eq!(initials("Blue Cairn"), "BC");
        assert_eq!(initials("Cedar & Salt"), "CS");
        assert_eq!(initials("Osier"), "O");
        assert_eq!(hue("Blue Cairn"), hue("Blue Cairn"));
    }
}
