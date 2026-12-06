//! Command arguments: `quote` must either refuse an argument or produce one word that MPD's
//! tokenizer (as the fake MPD implements it) reads back unchanged, so no argument can end the
//! command line or start another command.
#![no_main]

use libfuzzer_sys::fuzz_target;
use tonearm::mpd::fake::split_args;
use tonearm::mpd::protocol::quote;

fuzz_target!(|data: &[u8]| {
    let Ok(arg) = std::str::from_utf8(data) else {
        return;
    };
    match quote(arg) {
        Ok(q) => {
            assert!(!q.contains(['\n', '\r', '\0']));
            let line = format!("add {q}");
            assert_eq!(
                split_args(&line),
                Ok(vec!["add".to_owned(), arg.to_owned()])
            );
        }
        Err(_) => assert!(arg.contains(['\n', '\r', '\0'])),
    }
});
