//! Feeds arbitrary bytes to the MPD reply parser, line by line as the client does, and then to
//! the typed views. The property: never a panic, whatever MPD (or something pretending to be
//! it) sends.
#![no_main]

use libfuzzer_sys::fuzz_target;
use tonearm::mpd::protocol::{
    ResponseBuilder, Status, Step, parse_greeting, parse_idle, parse_line, parse_songs,
};

fuzz_target!(|data: &[u8]| {
    let _ = parse_greeting(data);
    let _ = parse_line(data);
    let mut builder = ResponseBuilder::new();
    for line in data.split(|&b| b == b'\n') {
        match builder.push_line(line) {
            Ok(Step::Done(r)) | Ok(Step::ListOk(r)) => {
                let _ = r.get("file");
                let _ = Status::parse(&r);
                if let Ok(songs) = parse_songs(&r) {
                    for s in &songs {
                        let _ = s.to_track();
                    }
                }
                let _ = parse_idle(&r);
                builder = ResponseBuilder::new();
            }
            Ok(Step::Failed(a)) => {
                let _ = a.to_string();
                builder = ResponseBuilder::new();
            }
            Ok(Step::More) => {}
            Err(_) => break,
        }
    }
});
