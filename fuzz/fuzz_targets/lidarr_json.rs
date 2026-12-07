//! Whatever Lidarr (or something pretending to be it) answers: every document the server
//! reads, and the error bodies, on arbitrary bytes. The address check and the path mapping see
//! user and Lidarr text too. Property: no panic.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    tonearm::lidarr::model::parse_everything(data);
    let text = String::from_utf8_lossy(data);
    let _ = tonearm_proto::validate::lidarr_url(&text);
    let _ = tonearm::lidarr::model::map_to_library("/music", &text);
});
