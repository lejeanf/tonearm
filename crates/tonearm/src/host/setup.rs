//! `tonearm setup …`: what the installer asks of the binary, so that the checks and the file
//! contents are the same as the ones Settings uses. Secrets come in on stdin only.

use std::io::Read as _;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use tonearm_proto::host::{Output, OutputKind, folder_path};
use tonearm_proto::setting;

use super::{files, probe};
use crate::config::Config;
use crate::secrets::{Secret, Secrets};
use crate::settings::Settings;

pub const USAGE: &str = "\
tonearm setup probe [--json] <folder>     can this user read it, and how many audio files
tonearm setup folder <folder>             check a music folder path and print it tidied
tonearm setup set-folder <config> <dir>   set [library] music_root in a config file
tonearm setup render-output <alsa:DEV|httpd:PORT|null> [--keep-card] [--volume]
tonearm setup read-output <mpd.conf>      the output of an mpd.conf, in that form
tonearm setup dropin <tonearm|mpd> <dir>  the systemd drop-in for a music folder
tonearm setup get <key>                   a setting saved from the interface
tonearm setup set <key> <value>           save a setting (lidarr.url, room.cuemix_url)
tonearm setup has-secret <name>           exit 0 when the secret is set
tonearm setup set-secret <name>           save a secret read from stdin";

/// The settings and secrets the installer may write.
const SETTINGS: [&str; 2] = [setting::LIDARR_URL, setting::ROOM_CUEMIX_URL];
const SECRETS: [&str; 5] = [
    crate::lidarr::KEY_NAME,
    "covers_fanart_tv",
    "covers_discogs",
    "covers_lastfm",
    "mpd_password",
];
const MAX_SECRET: u64 = 512;

fn output_spec(spec: &str) -> Result<Output> {
    let (kind, rest) = spec.split_once(':').unwrap_or((spec, ""));
    let output = match kind {
        "alsa" => Output {
            kind: OutputKind::Alsa,
            device: rest.to_owned(),
            port: 0,
            ..Output::default()
        },
        "httpd" => Output {
            kind: OutputKind::Httpd,
            device: String::new(),
            port: rest.parse().context("the stream port is not a number")?,
            ..Output::default()
        },
        "null" => Output {
            kind: OutputKind::Null,
            device: String::new(),
            port: 0,
            ..Output::default()
        },
        _ => bail!("an output is alsa:DEVICE, httpd:PORT or null"),
    };
    output.checked().map_err(|e| anyhow!(e))
}

fn spec_of(output: &Output) -> String {
    match output.kind {
        OutputKind::Alsa => format!("alsa:{}", output.device),
        OutputKind::Httpd => format!("httpd:{}", output.port),
        OutputKind::Null => "null".to_owned(),
    }
}

fn known<'a>(list: &[&str], name: &'a str) -> Result<&'a str> {
    if list.contains(&name) {
        Ok(name)
    } else {
        bail!("{name} is not one of: {}", list.join(", "))
    }
}

/// Whether the command reads or writes the state directory the configuration names.
pub fn needs_config(args: &[String]) -> bool {
    matches!(
        args.first().map(String::as_str),
        Some("get" | "set" | "has-secret" | "set-secret")
    )
}

/// Runs one `setup` command: what to print and the exit code.
pub fn run(args: &[String], config: &Config) -> Result<(String, i32)> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let state_dir = &config.storage.state_dir;
    let ok = |s: String| Ok((s, 0));
    match args.as_slice() {
        ["probe", rest @ ..] => {
            let (json, path) = match rest {
                ["--json", p] => (true, *p),
                [p] => (false, *p),
                _ => bail!("{USAGE}"),
            };
            let report = probe::probe(Path::new(path), &super::user_name());
            let code = if report.readable { 0 } else { 3 };
            let text = if json {
                serde_json::to_string(&report)?
            } else {
                std::iter::once(report.message.clone())
                    .chain(report.notes.iter().cloned())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok((text, code))
        }
        ["folder", path] => ok(folder_path(path).map_err(|e| anyhow!(e))?),
        ["set-folder", file, path] => {
            let path = folder_path(path).map_err(|e| anyhow!(e))?;
            let text =
                std::fs::read_to_string(file).with_context(|| format!("cannot read {file}"))?;
            std::fs::write(file, files::set_music_root(&text, &path))
                .with_context(|| format!("cannot write {file}"))?;
            ok(String::new())
        }
        ["render-output", spec, rest @ ..] => {
            let release = !rest.contains(&"--keep-card");
            let output = output_spec(spec)?;
            let mixer = super::mixer(&output, rest.contains(&"--volume"), |card| {
                super::playback_control(&super::amixer(card)?)
            });
            ok(files::render_output(&output, release, &mixer)
                .trim_end()
                .to_owned())
        }
        ["read-output", file] => {
            let text =
                std::fs::read_to_string(file).with_context(|| format!("cannot read {file}"))?;
            match files::read_output(&text) {
                Some((output, release)) => ok(format!(
                    "{}\n{}",
                    spec_of(&output),
                    if release { "release" } else { "keep" }
                )),
                None => Ok((String::new(), 3)),
            }
        }
        ["dropin", unit, path] => {
            let path = folder_path(path).map_err(|e| anyhow!(e))?;
            let text = match *unit {
                "tonearm" => files::unit_dropin(&path),
                "mpd" => files::mpd_dropin(&path),
                _ => bail!("{USAGE}"),
            };
            ok(text.trim_end().to_owned())
        }
        ["get", key] => {
            let (settings, _) = Settings::load(state_dir, Default::default())?;
            ok(settings.get(known(&SETTINGS, key)?))
        }
        ["set", key, value] => {
            let (settings, _) = Settings::load(state_dir, Default::default())?;
            settings
                .set(known(&SETTINGS, key)?, value)
                .map_err(|e| anyhow!(e))?;
            ok(String::new())
        }
        ["has-secret", name] => {
            let (secrets, _) = Secrets::load(state_dir, None)?;
            let set = secrets
                .get(known(&SECRETS, name)?)
                .is_some_and(|s| !s.expose().is_empty());
            Ok((String::new(), if set { 0 } else { 3 }))
        }
        ["set-secret", name] => {
            let name = known(&SECRETS, name)?;
            let mut value = String::new();
            std::io::stdin()
                .take(MAX_SECRET)
                .read_to_string(&mut value)?;
            let value = value.trim();
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_graphic()) {
                bail!("a secret may only contain letters, digits and punctuation, without spaces");
            }
            let (mut secrets, _) = Secrets::load(state_dir, None)?;
            secrets.set(name, Secret::new(value))?;
            ok(String::new())
        }
        _ => bail!("{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(tag: &str) -> Config {
        let d = std::env::temp_dir().join(format!("tonearm-setup-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut c = Config::default();
        c.storage.state_dir = d;
        c
    }

    fn call(c: &Config, args: &[&str]) -> Result<(String, i32)> {
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        run(&args, c)
    }

    #[test]
    fn settings_are_saved_where_the_server_reads_them() {
        let c = config("settings");
        call(&c, &["set", "lidarr.url", "http://192.0.2.4:8686"]).unwrap();
        assert_eq!(
            call(&c, &["get", "lidarr.url"]).unwrap().0,
            "http://192.0.2.4:8686"
        );
        assert!(call(&c, &["set", "lidarr.url", "nonsense"]).is_err());
        assert!(call(&c, &["set", "update.auto_install", "on"]).is_err());
        assert_eq!(call(&c, &["has-secret", "lidarr_api_key"]).unwrap().1, 3);
        assert!(call(&c, &["has-secret", "admin_token"]).is_err());
        let _ = std::fs::remove_dir_all(&c.storage.state_dir);
    }

    #[test]
    fn outputs_go_round_through_mpd_conf() {
        let c = config("output");
        let block = call(&c, &["render-output", "alsa:hw:1,0", "--keep-card"])
            .unwrap()
            .0;
        let file = c.storage.state_dir.join("mpd.conf");
        std::fs::write(&file, block).unwrap();
        let read = call(&c, &["read-output", file.to_str().unwrap()]).unwrap();
        assert_eq!(read.0, "alsa:hw:1,0\nkeep");
        for bad in ["alsa:", "httpd:80", "pulse"] {
            assert!(call(&c, &["render-output", bad]).is_err(), "{bad}");
        }
        let _ = std::fs::remove_dir_all(&c.storage.state_dir);
    }
}
