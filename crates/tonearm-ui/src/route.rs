//! Hash routing, not `leptos_router`: hash URLs need no server fallback to `index.html`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Radios,
    Music,
    Settings,
}

impl Tab {
    pub const ALL: [Tab; 3] = [Tab::Radios, Tab::Music, Tab::Settings];

    pub fn href(self) -> &'static str {
        match self {
            Tab::Radios => "#/radios",
            Tab::Music => "#/music",
            Tab::Settings => "#/settings",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tab::Radios => "Radios",
            Tab::Music => "Music",
            Tab::Settings => "Settings",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Tab::Radios => "#i-radio",
            Tab::Music => "#i-disc",
            Tab::Settings => "#i-settings",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Playback,
    Library,
    RoomAudio,
    Requests,
    CoverSources,
    Radios,
    Devices,
    Automations,
    Activity,
    Updates,
    Security,
    About,
}

impl Section {
    pub const ALL: [Section; 12] = [
        Section::Playback,
        Section::Library,
        Section::RoomAudio,
        Section::Requests,
        Section::CoverSources,
        Section::Radios,
        Section::Devices,
        Section::Automations,
        Section::Activity,
        Section::Updates,
        Section::Security,
        Section::About,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            Section::Playback => "playback",
            Section::Library => "library",
            Section::RoomAudio => "room-audio",
            Section::Requests => "requests",
            Section::CoverSources => "cover-sources",
            Section::Radios => "radios",
            Section::Devices => "devices",
            Section::Automations => "automations",
            Section::Activity => "activity",
            Section::Updates => "updates",
            Section::Security => "security",
            Section::About => "about",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Section::Playback => "Playback",
            Section::Library => "Library",
            Section::RoomAudio => "cuemix-web",
            Section::Requests => "Requests (Lidarr)",
            Section::CoverSources => "Cover sources",
            Section::Radios => "Radios",
            Section::Devices => "Devices",
            Section::Automations => "Automations",
            Section::Activity => "Activity log",
            Section::Updates => "Updates",
            Section::Security => "Security",
            Section::About => "About",
        }
    }

    /// Sprite symbol without the `#i-` prefix.
    pub fn icon(self) -> &'static str {
        match self {
            Section::Playback => "play",
            Section::Library => "disc",
            Section::RoomAudio => "volume",
            Section::Requests => "download",
            Section::CoverSources => "image",
            Section::Radios => "radio",
            Section::Devices => "plug",
            Section::Automations => "zap",
            Section::Activity => "list",
            Section::Updates => "refresh",
            Section::Security => "shield",
            Section::About => "info",
        }
    }

    fn from_slug(s: &str) -> Option<Section> {
        Section::ALL.into_iter().find(|x| x.slug() == s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Radios,
    RadiosDiscover,
    Player,
    Queue,
    Artists,
    Artist(u32),
    Album(u32),
    Playlists,
    Playlist(u32),
    Requests,
    /// MusicBrainz artist id.
    RequestArtist(&'static str),
    /// The artists of the record label with this MusicBrainz id, to request from.
    RequestLabel(&'static str),
    /// "Find the rest of an album" for this library album.
    RequestComplete(u32),
    Covers,
    Tidy,
    /// Tags & names at one album of its Albums tab, by its Tags & names id.
    TidyAlbum(&'static str),
    /// Tags & names at one album of its File names tab.
    TidyNames(&'static str),
    Duplicates,
    /// Duplicates, To review, with only the songs of this library album.
    DuplicatesOf(u32),
    /// Liked and disliked.
    Rated,
    /// Removed albums and songs set aside, in one list.
    Trash,
    Settings,
    Section(Section),
    Device(u32),
    Automation(u32),
}

impl Route {
    pub fn from_hash(hash: &str) -> Route {
        let path = hash.trim_start_matches('#').trim_start_matches('/');
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let id = |s: &str| s.parse::<u32>().ok();
        match parts.as_slice() {
            ["music"] | ["music", "artists"] => Route::Artists,
            ["music", "artist", n] => id(n).map_or(Route::Artists, Route::Artist),
            ["music", "album", n] => id(n).map_or(Route::Artists, Route::Album),
            ["music", "playlists"] => Route::Playlists,
            ["music", "playlist", n] => id(n).map_or(Route::Playlists, Route::Playlist),
            ["music", "requests"] => Route::Requests,
            ["music", "requests", "artist", n] => {
                if tonearm_proto::lidarr::valid_mbid(n) {
                    Route::RequestArtist(intern(n))
                } else {
                    Route::Requests
                }
            }
            ["music", "requests", "label", n] => {
                if tonearm_proto::lidarr::valid_mbid(n) {
                    Route::RequestLabel(intern(n))
                } else {
                    Route::Requests
                }
            }
            ["music", "requests", "complete", n] => {
                id(n).map_or(Route::Requests, Route::RequestComplete)
            }
            ["music", "covers"] => Route::Covers,
            ["music", "tags"] => Route::Tidy,
            ["music", "tags", "album", n] if tidy_id(n) => Route::TidyAlbum(intern(n)),
            ["music", "tags", "names", n] if tidy_id(n) => Route::TidyNames(intern(n)),
            ["music", "tags", ..] => Route::Tidy,
            ["music", "duplicates"] => Route::Duplicates,
            ["music", "duplicates", "album", n] => {
                id(n).map_or(Route::Duplicates, Route::DuplicatesOf)
            }
            ["music", "rated"] => Route::Rated,
            ["music", "trash"] => Route::Trash,
            ["settings"] => Route::Settings,
            ["settings", "devices", n] => id(n).map_or(Route::Settings, Route::Device),
            ["settings", "automations", n] => id(n).map_or(Route::Settings, Route::Automation),
            ["settings", s] => Section::from_slug(s).map_or(Route::Settings, Route::Section),
            ["radios", "discover"] => Route::RadiosDiscover,
            ["player"] => Route::Player,
            ["queue"] => Route::Queue,
            _ => Route::Radios,
        }
    }

    pub fn href(self) -> String {
        match self {
            Route::Radios => "#/radios".into(),
            Route::RadiosDiscover => "#/radios/discover".into(),
            Route::Player => "#/player".into(),
            Route::Queue => "#/queue".into(),
            Route::Artists => "#/music/artists".into(),
            Route::Artist(n) => format!("#/music/artist/{n}"),
            Route::Album(n) => format!("#/music/album/{n}"),
            Route::Playlists => "#/music/playlists".into(),
            Route::Playlist(n) => format!("#/music/playlist/{n}"),
            Route::Requests => "#/music/requests".into(),
            Route::RequestArtist(n) => format!("#/music/requests/artist/{n}"),
            Route::RequestLabel(n) => format!("#/music/requests/label/{n}"),
            Route::RequestComplete(n) => format!("#/music/requests/complete/{n}"),
            Route::Covers => "#/music/covers".into(),
            Route::Tidy => "#/music/tags".into(),
            Route::TidyAlbum(n) => format!("#/music/tags/album/{n}"),
            Route::TidyNames(n) => format!("#/music/tags/names/{n}"),
            Route::Duplicates => "#/music/duplicates".into(),
            Route::DuplicatesOf(n) => format!("#/music/duplicates/album/{n}"),
            Route::Rated => "#/music/rated".into(),
            Route::Trash => "#/music/trash".into(),
            Route::Settings => "#/settings".into(),
            Route::Section(s) => format!("#/settings/{}", s.slug()),
            Route::Device(n) => format!("#/settings/devices/{n}"),
            Route::Automation(n) => format!("#/settings/automations/{n}"),
        }
    }

    pub fn tab(self) -> Tab {
        match self {
            Route::Radios | Route::RadiosDiscover => Tab::Radios,
            Route::Settings | Route::Section(_) | Route::Device(_) | Route::Automation(_) => {
                Tab::Settings
            }
            _ => Tab::Music,
        }
    }

    pub fn parent(self) -> Option<Route> {
        match self {
            Route::Artist(_)
            | Route::Album(_)
            | Route::Covers
            | Route::Tidy
            | Route::TidyAlbum(_)
            | Route::TidyNames(_)
            | Route::Duplicates
            | Route::Rated
            | Route::Trash
            | Route::Queue => Some(Route::Artists),
            Route::Playlist(_) => Some(Route::Playlists),
            Route::RequestComplete(n) | Route::DuplicatesOf(n) => Some(Route::Album(n)),
            Route::RequestArtist(_) | Route::RequestLabel(_) => Some(Route::Requests),
            Route::Section(_) => Some(Route::Settings),
            Route::Device(_) => Some(Route::Section(Section::Devices)),
            Route::Automation(_) => Some(Route::Section(Section::Automations)),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Route::Radios | Route::RadiosDiscover => "Radios",
            Route::Artists | Route::Playlists | Route::Requests => "Music",
            Route::Artist(_) => "Artist",
            Route::Album(_) => "Album",
            Route::Playlist(_) => "Playlist",
            Route::Player => "Now playing",
            Route::Queue => "Queue",
            Route::Covers => "Covers",
            Route::Tidy | Route::TidyAlbum(_) | Route::TidyNames(_) => "Tags & names",
            Route::Duplicates | Route::DuplicatesOf(_) => "Duplicates",
            Route::Rated => "Liked & disliked",
            Route::Trash => "Trash",
            Route::RequestArtist(_) => "Choose albums",
            Route::RequestLabel(_) => "Label",
            Route::RequestComplete(_) => "Find the rest",
            Route::Settings => "Settings",
            Route::Section(s) => s.label(),
            Route::Device(_) => "Device",
            Route::Automation(_) => "Automation",
        }
    }

    pub fn parent_label(self) -> &'static str {
        match self {
            Route::Artist(_)
            | Route::Album(_)
            | Route::Covers
            | Route::Tidy
            | Route::TidyAlbum(_)
            | Route::TidyNames(_)
            | Route::Duplicates
            | Route::Rated
            | Route::Trash => "Artists",
            Route::Queue => "Music",
            Route::RequestComplete(_) | Route::DuplicatesOf(_) => "Album",
            Route::RequestArtist(_) | Route::RequestLabel(_) => "Requests",
            Route::Playlist(_) => "Playlists",
            Route::Section(_) => "Settings",
            Route::Device(_) => "Devices",
            Route::Automation(_) => "Automations",
            _ => "",
        }
    }
}

/// A Tags & names album id as the server writes it: sixteen hex digits.
fn tidy_id(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Leaked for the life of the page so that `Route` can stay `Copy`.
pub fn intern(s: &str) -> &'static str {
    use std::cell::RefCell;
    use std::collections::HashSet;
    thread_local! {
        static SEEN: RefCell<HashSet<&'static str>> = RefCell::new(HashSet::new());
    }
    SEEN.with(|seen| {
        let mut seen = seen.borrow_mut();
        if let Some(&known) = seen.get(s) {
            return known;
        }
        let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
        seen.insert(leaked);
        leaked
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MBID: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab";

    fn all_routes() -> Vec<Route> {
        let mut v = vec![
            Route::Radios,
            Route::Artists,
            Route::Artist(7),
            Route::Album(123),
            Route::Playlists,
            Route::Playlist(2),
            Route::Requests,
            Route::RequestArtist(MBID),
            Route::RequestLabel(MBID),
            Route::RequestComplete(7),
            Route::Covers,
            Route::Tidy,
            Route::TidyAlbum("00ab12cd34ef5678"),
            Route::TidyNames("00ab12cd34ef5678"),
            Route::Duplicates,
            Route::DuplicatesOf(12),
            Route::Rated,
            Route::Trash,
            Route::Settings,
            Route::Device(4),
            Route::Automation(9),
            Route::RadiosDiscover,
            Route::Player,
            Route::Queue,
        ];
        v.extend(Section::ALL.into_iter().map(Route::Section));
        v
    }

    #[test]
    fn tab_hashes_map_to_routes() {
        assert_eq!(Route::from_hash(""), Route::Radios);
        assert_eq!(Route::from_hash("#/radios"), Route::Radios);
        assert_eq!(Route::from_hash("#/music"), Route::Artists);
        assert_eq!(Route::from_hash("#/settings"), Route::Settings);
        assert_eq!(Route::from_hash("#/nope"), Route::Radios);
        assert_eq!(Route::from_hash("#/music/unknown"), Route::Radios);
    }

    #[test]
    fn a_tags_link_without_a_valid_album_id_opens_the_page_itself() {
        assert_eq!(Route::from_hash("#/music/tags/album/nope"), Route::Tidy);
        assert_eq!(
            Route::from_hash("#/music/tags/names/00ab12cd34ef567"),
            Route::Tidy
        );
        assert_eq!(Route::from_hash("#/music/tags/else"), Route::Tidy);
    }

    #[test]
    fn every_tab_round_trips_through_its_href() {
        for tab in Tab::ALL {
            assert_eq!(Route::from_hash(tab.href()).tab(), tab);
        }
    }

    #[test]
    fn every_route_round_trips_through_its_href() {
        for r in all_routes() {
            assert_eq!(Route::from_hash(&r.href()), r, "{r:?}");
        }
    }

    #[test]
    fn music_routes_parse() {
        assert_eq!(Route::from_hash("#/music/artist/12"), Route::Artist(12));
        assert_eq!(Route::from_hash("#/music/album/3"), Route::Album(3));
        assert_eq!(Route::from_hash("#/music/playlist/0"), Route::Playlist(0));
        assert_eq!(Route::from_hash("#/music/requests"), Route::Requests);
        assert_eq!(
            Route::from_hash(&format!("#/music/requests/artist/{MBID}")),
            Route::RequestArtist(MBID)
        );
        assert_eq!(
            Route::from_hash("#/music/requests/artist/x"),
            Route::Requests
        );
        assert_eq!(
            Route::from_hash("#/music/requests/complete/42"),
            Route::RequestComplete(42)
        );
        assert_eq!(
            Route::from_hash("#/music/requests/complete/x"),
            Route::Requests
        );
        assert_eq!(Route::RequestComplete(42).parent(), Some(Route::Album(42)));
        assert_eq!(Route::from_hash("#/music/covers/"), Route::Covers);
    }

    #[test]
    fn bad_ids_fall_back_to_the_list() {
        assert_eq!(Route::from_hash("#/music/artist/x"), Route::Artists);
        assert_eq!(Route::from_hash("#/music/album/-1"), Route::Artists);
        assert_eq!(Route::from_hash("#/music/playlist/zz"), Route::Playlists);
    }

    #[test]
    fn unknown_settings_section_shows_the_settings_page() {
        assert_eq!(Route::from_hash("#/settings/nope"), Route::Settings);
        assert_eq!(
            Route::from_hash("#/settings/room-audio"),
            Route::Section(Section::RoomAudio)
        );
    }

    #[test]
    fn sub_pages_stay_on_their_tab_and_have_a_parent() {
        assert_eq!(Route::Album(1).tab(), Tab::Music);
        assert_eq!(Route::Section(Section::About).tab(), Tab::Settings);
        assert_eq!(
            Route::Section(Section::About).parent(),
            Some(Route::Settings)
        );
        assert_eq!(Route::Playlist(1).parent(), Some(Route::Playlists));
        assert_eq!(Route::Artists.parent(), None);
        assert_eq!(Route::Settings.parent(), None);
        for r in all_routes() {
            assert_eq!(r.parent().is_some(), !r.parent_label().is_empty(), "{r:?}");
        }
    }

    #[test]
    fn device_and_automation_pages_belong_to_their_lists() {
        assert_eq!(Route::from_hash("#/settings/devices/3"), Route::Device(3));
        assert_eq!(
            Route::Device(3).parent(),
            Some(Route::Section(Section::Devices))
        );
        assert_eq!(
            Route::from_hash("#/settings/automations/x"),
            Route::Settings
        );
        assert_eq!(Route::Automation(1).tab(), Tab::Settings);
    }

    #[test]
    fn radio_routes_parse() {
        assert_eq!(Route::from_hash("#/radios"), Route::Radios);
        assert_eq!(Route::from_hash("#/radios/discover"), Route::RadiosDiscover);
        assert_eq!(Route::RadiosDiscover.tab(), Tab::Radios);
        assert_eq!(Route::RadiosDiscover.parent(), None);
    }

    #[test]
    fn player_and_queue_routes() {
        assert_eq!(Route::from_hash("#/queue"), Route::Queue);
        assert_eq!(Route::from_hash("#/player"), Route::Player);
        assert_eq!(Route::Queue.parent(), Some(Route::Artists));
        assert_eq!(Route::Player.parent(), None);
        assert_eq!(Route::Queue.tab(), Tab::Music);
    }

    #[test]
    fn section_slugs_are_unique() {
        for (i, a) in Section::ALL.iter().enumerate() {
            for b in &Section::ALL[i + 1..] {
                assert_ne!(a.slug(), b.slug());
            }
        }
    }
}
