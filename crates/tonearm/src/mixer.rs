//! A sound card's volume control, turned by a process of its own.
//!
//! The server has no access to the sound cards (`PrivateDevices=yes`). `tonearm-mixer.socket`
//! starts `tonearm mixer` for each connection: a process that alone may open the ALSA control
//! devices and speaks a line protocol on its standard input and output:
//!
//! ```text
//! get CARD            ->  ok LEVEL on|off|none     (the mute switch, when the card has one)
//! probe CARD          ->  ok switch|none CONTROL   (the control that is turned)
//! set CARD PERCENT    ->  ok
//! switch CARD on|off  ->  ok
//! ```
//!
//! Any other line, a card that does not exist or a value out of range is answered `err …`.
//! `CARD` is an ALSA card number or id (`1`, `DAC`), never a path.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use crate::host::playback_control;

const MAX_LINE: u64 = 64;
const IO_TIMEOUT: Duration = Duration::from_secs(3);

/// What a card says: its level, and whether its mute switch is on (`None`: it has none).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    pub percent: u8,
    pub on: Option<bool>,
}

/// The side of the server: asks the mixer process.
pub trait Card: Send + Sync {
    fn level(&self, card: &str) -> Result<Level, String>;
    fn set(&self, card: &str, percent: u8) -> Result<(), String>;
    fn switch(&self, card: &str, on: bool) -> Result<(), String>;
}

/// The connection to `tonearm-mixer.socket`, kept between requests and made again when it
/// breaks.
pub struct Socket {
    path: PathBuf,
    conn: Mutex<Option<BufReader<UnixStream>>>,
}

impl Socket {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            conn: Mutex::new(None),
        }
    }

    fn connect(&self) -> Result<BufReader<UnixStream>, String> {
        let stream = UnixStream::connect(&self.path)
            .map_err(|_| "The mixer service is not running".to_owned())?;
        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
        Ok(BufReader::new(stream))
    }

    fn exchange(conn: &mut BufReader<UnixStream>, line: &str) -> Result<String, String> {
        writeln!(conn.get_mut(), "{line}").map_err(|e| e.to_string())?;
        let mut answer = String::new();
        let n = conn
            .by_ref()
            .take(MAX_LINE * 4)
            .read_line(&mut answer)
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("closed".to_owned());
        }
        Ok(answer.trim_end().to_owned())
    }

    /// One request; a connection that went away is made again once. It waits on the socket with
    /// the lock held: never call it from async code.
    fn ask(&self, line: &str) -> Result<String, String> {
        let mut slot = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        for attempt in 0..2 {
            let mut conn = match slot.take() {
                Some(c) => c,
                None => self.connect()?,
            };
            match Self::exchange(&mut conn, line) {
                Ok(answer) => {
                    *slot = Some(conn);
                    return match answer.strip_prefix("err ") {
                        Some(why) => Err(why.to_owned()),
                        None => Ok(answer),
                    };
                }
                Err(_) if attempt == 0 => {}
                Err(_) => return Err("The mixer service did not answer".to_owned()),
            }
        }
        Err("The mixer service did not answer".to_owned())
    }
}

impl Socket {
    /// The control that is turned on a card, for the root helper, which asks instead of
    /// opening the card. The name is written into `mpd.conf`, so it is checked here, not
    /// trusted: 1 to 64 characters, none of them a quote, a backslash or a control character.
    pub fn probe(&self, card: &str) -> Result<String, String> {
        let answer = self.ask(&format!("probe {card}"))?;
        let name = answer.splitn(3, ' ').nth(2).unwrap_or_default();
        let plain = |c: char| c != '"' && c != '\\' && !c.is_control();
        if name.is_empty() || name.chars().count() > 64 || !name.chars().all(plain) {
            return Err("The mixer service answered something else".to_owned());
        }
        Ok(name.to_owned())
    }
}

impl Card for Socket {
    fn level(&self, card: &str) -> Result<Level, String> {
        let answer = self.ask(&format!("get {card}"))?;
        let mut words = answer.split_whitespace().skip(1);
        let percent = words.next().and_then(|w| w.parse().ok());
        let on = match words.next() {
            Some("on") => Some(true),
            Some("off") => Some(false),
            Some("none") => None,
            _ => return Err("The mixer service answered something else".to_owned()),
        };
        Ok(Level {
            percent: percent.ok_or("The mixer service answered something else")?,
            on,
        })
    }

    fn set(&self, card: &str, percent: u8) -> Result<(), String> {
        self.ask(&format!("set {card} {percent}")).map(|_| ())
    }

    fn switch(&self, card: &str, on: bool) -> Result<(), String> {
        let state = if on { "on" } else { "off" };
        self.ask(&format!("switch {card} {state}")).map(|_| ())
    }
}

/// Runs `amixer` with the arguments; `None` when it fails.
pub type Run<'a> = &'a dyn Fn(&[&str]) -> Option<String>;

/// The mixer process's side.
pub struct Service<'a> {
    run: Run<'a>,
    /// Whether the card exists, by its number or id.
    exists: &'a dyn Fn(&str) -> bool,
    /// The control to turn and whether it has a mute switch, by card: `amixer` is asked once,
    /// and again after a write it refused, since the card may have changed under its name.
    controls: HashMap<String, (String, bool)>,
}

/// The control to turn, from `amixer scontents`, and whether it has a mute switch.
fn find_control(contents: &str) -> Option<(String, bool)> {
    let name = playback_control(contents)?;
    let switch = contents
        .split("Simple mixer control ")
        .find(|c| c.starts_with(&format!("'{name}',0")))
        .is_some_and(|c| c.contains("pswitch"));
    Some((name, switch))
}

/// The level and switch of the first channel in `amixer sget`.
fn parse_level(text: &str) -> Option<Level> {
    let line = text.lines().find(|l| l.contains("%]"))?;
    let end = line.find("%]")?;
    let percent = line[..end].rsplit('[').next()?.parse::<u8>().ok()?;
    let on = if line.contains("[off]") {
        Some(false)
    } else {
        line.contains("[on]").then_some(true)
    };
    Some(Level {
        percent: percent.min(100),
        on,
    })
}

fn card_name(word: &str) -> Result<&str, String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if word.is_empty() || word.len() > 32 || !word.chars().all(plain) {
        return Err("not a sound card".to_owned());
    }
    Ok(word)
}

impl<'a> Service<'a> {
    pub fn new(run: Run<'a>, exists: &'a dyn Fn(&str) -> bool) -> Self {
        Self {
            run,
            exists,
            controls: HashMap::new(),
        }
    }

    fn control(&mut self, card: &str) -> Result<(String, bool), String> {
        let card = card_name(card)?;
        if !(self.exists)(card) {
            return Err("no such sound card".to_owned());
        }
        if let Some(found) = self.controls.get(card) {
            return Ok(found.clone());
        }
        let device = format!("hw:{card}");
        let contents = (self.run)(&["-D", &device, "scontents"]).ok_or("amixer failed")?;
        let found = find_control(&contents).ok_or("this card has no volume control")?;
        self.controls.insert(card.to_owned(), found.clone());
        Ok(found)
    }

    fn sset(&mut self, card: &str, value: &str) -> Result<String, String> {
        let (name, _) = self.control(card)?;
        let device = format!("hw:{card}");
        (self.run)(&["-D", &device, "sset", &name, value]).ok_or_else(|| {
            self.controls.remove(card);
            "the card did not accept the change".to_owned()
        })
    }

    fn command(&mut self, line: &str) -> Result<String, String> {
        let words: Vec<&str> = line.split(' ').collect();
        match words.as_slice() {
            ["get", card] => {
                let (name, _) = self.control(card)?;
                let device = format!("hw:{card}");
                let sget = (self.run)(&["-D", &device, "sget", &name]).ok_or("amixer failed")?;
                let level = parse_level(&sget).ok_or("the card gave no level")?;
                let on = match level.on {
                    Some(true) => "on",
                    Some(false) => "off",
                    None => "none",
                };
                Ok(format!("ok {} {on}", level.percent))
            }
            ["probe", card] => {
                let (name, switch) = self.control(card)?;
                Ok(format!(
                    "ok {} {name}",
                    if switch { "switch" } else { "none" }
                ))
            }
            ["set", card, percent] => {
                let percent: u8 = percent.parse().map_err(|_| "not a level")?;
                if percent > 100 {
                    return Err("not a level".to_owned());
                }
                self.sset(card, &format!("{percent}%")).map(|_| "ok".into())
            }
            ["switch", card, state @ ("on" | "off")] => {
                if !self.control(card)?.1 {
                    return Err("this card has no mute switch".to_owned());
                }
                let word = if *state == "on" { "unmute" } else { "mute" };
                self.sset(card, word).map(|_| "ok".into())
            }
            _ => Err("not a request".to_owned()),
        }
    }

    /// The answer to one line.
    pub fn answer(&mut self, line: &str) -> String {
        match self.command(line) {
            Ok(ok) => ok,
            Err(why) => format!("err {why}"),
        }
    }
}

/// Serves one connection until it closes.
pub fn serve(input: impl Read, mut output: impl Write, service: &mut Service) {
    let mut input = BufReader::new(input);
    loop {
        let mut line = String::new();
        match input.by_ref().take(MAX_LINE).read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) if !line.ends_with('\n') => {
                let _ = writeln!(output, "err request too long");
                return;
            }
            Ok(_) => {}
        }
        let answer = service.answer(line.trim_end());
        if writeln!(output, "{answer}")
            .and_then(|()| output.flush())
            .is_err()
        {
            return;
        }
    }
}

/// `tonearm mixer`: the process behind a connection to `tonearm-mixer.socket`.
pub fn run() {
    let amixer = |args: &[&str]| {
        let out = std::process::Command::new("amixer")
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let exists = |card: &str| {
        let dir = if card.chars().all(|c| c.is_ascii_digit()) {
            format!("/proc/asound/card{card}")
        } else {
            format!("/proc/asound/{card}")
        };
        std::path::Path::new(&dir).exists()
    };
    let mut service = Service::new(&amixer, &exists);
    serve(std::io::stdin(), std::io::stdout().lock(), &mut service);
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    const SCONTENTS: &str = "Simple mixer control 'PCM',0\n  Capabilities: pvolume pswitch\n";
    const NO_SWITCH: &str = "Simple mixer control 'PCM',0\n  Capabilities: pvolume\n";

    /// A card of the given contents; `sset` calls are recorded.
    fn card(
        contents: &'static str,
        calls: &RefCell<Vec<String>>,
    ) -> impl Fn(&[&str]) -> Option<String> {
        move |args: &[&str]| match args {
            [_, _, "scontents"] => Some(contents.to_owned()),
            [_, _, "sget", _] => {
                Some("  Front Left: Playback 60 [60%] [-8.00dB] [off]\n".to_owned())
            }
            [_, _, "sset", _, value] => {
                calls.borrow_mut().push((*value).to_owned());
                (*value != "fail").then(String::new)
            }
            _ => None,
        }
    }

    #[test]
    fn only_a_plain_card_and_a_level_are_accepted() {
        let calls = RefCell::new(Vec::new());
        let run = card(SCONTENTS, &calls);
        let exists = |c: &str| c == "1" || c == "DAC";
        let mut s = Service::new(&run, &exists);
        assert_eq!(s.answer("get 1"), "ok 60 off");
        assert_eq!(s.answer("set DAC 40"), "ok");
        assert_eq!(s.answer("switch 1 on"), "ok");
        assert_eq!(s.answer("switch 1 off"), "ok");
        assert_eq!(*calls.borrow(), ["40%", "unmute", "mute"]);
        for bad in [
            "set 1 101",
            "set 1 -1",
            "set 1 x",
            "set 9 10",
            "set ../x 10",
            "set 1;ls 10",
            "set  1 10",
            "get",
            "get 1 2",
            "switch 1 maybe",
            "reboot",
            "",
        ] {
            assert!(s.answer(bad).starts_with("err "), "{bad}");
        }
        assert_eq!(calls.borrow().len(), 3);
    }

    #[test]
    fn a_card_without_a_switch_or_a_control_says_so() {
        let calls = RefCell::new(Vec::new());
        let run = card(NO_SWITCH, &calls);
        let exists = |_: &str| true;
        let mut s = Service::new(&run, &exists);
        assert_eq!(s.answer("switch 1 off"), "err this card has no mute switch");
        let none = card(
            "Simple mixer control 'Mic',0\n  Capabilities: cvolume\n",
            &calls,
        );
        let mut s = Service::new(&none, &exists);
        assert_eq!(s.answer("get 1"), "err this card has no volume control");
    }

    #[test]
    fn a_failing_amixer_is_an_error_and_the_control_is_looked_up_again() {
        let calls = RefCell::new(Vec::new());
        let run = card(SCONTENTS, &calls);
        let exists = |_: &str| true;
        let mut s = Service::new(&run, &exists);
        assert_eq!(s.answer("set 1 10"), "ok");
        assert!(s.controls.contains_key("1"));
        let broken = |args: &[&str]| (args[2] == "scontents").then(|| SCONTENTS.to_owned());
        let mut s = Service::new(&broken, &exists);
        assert_eq!(
            s.answer("set 1 10"),
            "err the card did not accept the change"
        );
        assert!(s.controls.is_empty());
    }

    #[test]
    fn a_connection_is_served_line_by_line_and_a_long_line_ends_it() {
        let calls = RefCell::new(Vec::new());
        let run = card(SCONTENTS, &calls);
        let exists = |_: &str| true;
        let mut s = Service::new(&run, &exists);
        let mut out = Vec::new();
        serve("get 1\nset 1 5\n".as_bytes(), &mut out, &mut s);
        assert_eq!(String::from_utf8(out).unwrap(), "ok 60 off\nok\n");
        let long = format!("get {}\nget 1\n", "1".repeat(200));
        let mut out = Vec::new();
        serve(long.as_bytes(), &mut out, &mut s);
        assert_eq!(String::from_utf8(out).unwrap(), "err request too long\n");
    }

    fn probe_answered(answer: &str) -> Result<String, String> {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tonearm-probe-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mixer.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let answer = answer.to_owned();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(conn.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            writeln!(conn, "{answer}").unwrap();
        });
        let probed = Socket::new(path).probe("1");
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        probed
    }

    #[test]
    fn the_helper_takes_a_control_name_only_if_it_is_safe_for_mpd_conf() {
        assert_eq!(
            probe_answered("ok none Master Playback"),
            Ok("Master Playback".to_owned())
        );
        for bad in [
            "ok none A\" B",
            "ok none A\\ B",
            "ok none",
            "ok switch ",
            "ok none x".repeat(10).as_str(),
        ] {
            assert!(probe_answered(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_level_and_switch_come_from_amixer() {
        let text =
            "Simple mixer control 'PCM',0\n  Front Left: Playback 200 [78%] [-8.00dB] [off]\n";
        assert_eq!(
            parse_level(text),
            Some(Level {
                percent: 78,
                on: Some(false)
            })
        );
        let plain = "  Mono: Playback 10 [100%] [0.00dB]\n";
        assert_eq!(
            parse_level(plain),
            Some(Level {
                percent: 100,
                on: None
            })
        );
        assert_eq!(parse_level("nothing here"), None);
    }
}
