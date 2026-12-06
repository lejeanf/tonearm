//! Every line of the input through the line classifier and the greeting parser. Properties: no
//! panic; a `key: value` pair re-assembles to the line it came from; error messages stay short
//! whatever the line (a hostile reply must not flood the log).
#![no_main]

use libfuzzer_sys::fuzz_target;
use tonearm::mpd::protocol::{Line, parse_greeting, parse_line};

/// An error message holds at most 80 characters of the input, plus its own words.
const MAX_MESSAGE_CHARS: usize = 200;

fn check_message(e: &impl std::fmt::Display) {
    let msg = e.to_string();
    assert!(msg.chars().count() <= MAX_MESSAGE_CHARS, "{msg}");
}

fuzz_target!(|data: &[u8]| {
    for raw in data.split(|&b| b == b'\n') {
        match parse_line(raw) {
            Ok(Line::Pair(key, value)) => {
                assert!(!key.is_empty() && !key.contains(':'));
                let joined = format!("{key}: {value}");
                assert!(
                    joined.as_bytes() == raw
                        || (value.is_empty() && raw == format!("{key}:").as_bytes()),
                    "{raw:?} split into {key:?} and {value:?}"
                );
            }
            Ok(Line::Ack(a)) => check_message(&a),
            Ok(Line::Ok | Line::ListOk) => {}
            Err(e) => check_message(&e),
        }
        if let Err(e) = parse_greeting(raw) {
            check_message(&e);
        }
    }
});
