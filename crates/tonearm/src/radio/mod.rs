//! Radio favourites: the stored list, the strict checks on what goes into it, the outbound
//! address rules, and the importers (myMPD favourites, `.m3u`, `.pls`).
//!
//! What the server fetches: the directory's answers ([`directory`]), a pasted address once to
//! see what it is ([`resolve`]), and a station's logo, by the proxy in [`logo`]; streams are fetched by
//! MPD. The HTTP side is in [`crate::web::radio_api`], the commands in [`handle`].

pub mod cli;
pub mod directory;
pub mod import;
pub mod logo;
pub mod resolve;
pub mod ssrf;
pub mod store;
pub mod validate;

pub use store::{RadioError, RadioStore};

use tonearm_proto::Command;

/// Runs a radio command; `None` when `cmd` is not one of them. The error text is what the
/// client's `Ack` carries.
pub fn handle(cmd: &Command, store: &RadioStore) -> Option<Result<(), String>> {
    let result = match cmd {
        Command::RadioAdd { station } => store.add((**station).clone()).map(|_| ()),
        Command::RadioMove { id, delta } => store.move_by(*id, *delta),
        Command::RadioRemove { id } => store.remove(*id),
        Command::RadioPlay { id } => match store.get(*id) {
            None => Err(RadioError::NotFound),
            // Playing is done by the WebSocket session through the engine (`play_station` in
            // web/ws.rs); this fallback only answers callers that have no player.
            Some(_) => return Some(Err("the player is not available yet".to_owned())),
        },
        _ => return None,
    };
    Some(result.map_err(|e| e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::StationDraft;

    fn add(name: &str) -> Command {
        Command::RadioAdd {
            station: Box::new(StationDraft {
                name: name.into(),
                streams: vec![format!("https://stream.example.com/{name}")],
                ..StationDraft::default()
            }),
        }
    }

    #[test]
    fn commands_change_the_list_and_report_errors_as_text() {
        let store = RadioStore::memory();
        assert_eq!(handle(&add("a"), &store), Some(Ok(())));
        assert_eq!(handle(&add("b"), &store), Some(Ok(())));
        let err = handle(&add("a"), &store).unwrap().unwrap_err();
        assert!(err.contains("already"), "{err}");
        assert_eq!(
            handle(&Command::RadioMove { id: 1, delta: 1 }, &store),
            Some(Ok(()))
        );
        assert_eq!(store.list()[0].station.name, "b");
        assert_eq!(
            handle(&Command::RadioRemove { id: 2 }, &store),
            Some(Ok(()))
        );
        assert!(
            handle(&Command::RadioRemove { id: 2 }, &store)
                .unwrap()
                .is_err()
        );
        assert_eq!(handle(&Command::Ping, &store), None);
    }

    #[test]
    fn playing_says_the_player_is_not_there_yet() {
        let store = RadioStore::memory();
        handle(&add("a"), &store);
        let err = handle(&Command::RadioPlay { id: 1 }, &store)
            .unwrap()
            .unwrap_err();
        assert!(err.contains("not available"), "{err}");
        let err = handle(&Command::RadioPlay { id: 9 }, &store)
            .unwrap()
            .unwrap_err();
        assert!(err.contains("not in your favourites"), "{err}");
    }
}
