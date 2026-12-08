//! What MPD knows by path (stored playlists, stickers, the queue) follows renamed files.

use std::collections::HashMap;
use std::time::Duration;

use crate::mpd::protocol::{Response, quote};
use crate::mpd::{Client, Conn};

/// Longest a database rescan is waited for.
const SCAN_PATIENCE: Duration = Duration::from_secs(3600);

/// A renamed song: old path, new path, the stickers it had.
pub type Moved = (String, String, Vec<(String, String)>);

fn arg(s: &str) -> Result<String, String> {
    quote(s).map_err(|e| format!("{s}: {e}"))
}

async fn run(conn: &mut Conn, line: &str) -> Result<Response, String> {
    conn.command(line).await.map_err(|e| e.to_string())
}

fn all<'a>(r: &'a Response, key: &'a str) -> impl Iterator<Item = &'a str> {
    r.pairs
        .iter()
        .filter(move |(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

/// The stickers of one song; empty when it has none or MPD keeps none.
pub async fn stickers(conn: &mut Conn, uri: &str) -> Vec<(String, String)> {
    let Ok(uri) = arg(uri) else {
        return Vec::new();
    };
    let Ok(r) = run(conn, &format!("sticker list song {uri}")).await else {
        return Vec::new();
    };
    all(&r, "sticker")
        .filter_map(|s| s.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

#[derive(Debug, Default)]
pub struct Queue {
    /// (position, song id, path)
    entries: Vec<(u32, u32, String)>,
    current: Option<u32>,
    elapsed: String,
    state: String,
}

impl Queue {
    /// Whether every song of `earlier` is still queued.
    pub fn keeps(&self, earlier: &Queue) -> bool {
        earlier
            .entries
            .iter()
            .all(|e| self.entries.iter().any(|now| now.1 == e.1))
    }
}

fn parse_queue(r: &Response) -> Vec<(u32, u32, String)> {
    let mut out: Vec<(u32, u32, String)> = Vec::new();
    for (k, v) in &r.pairs {
        match k.to_ascii_lowercase().as_str() {
            "file" => out.push((0, 0, v.clone())),
            key @ ("pos" | "id") => {
                if let (Some(e), Ok(n)) = (out.last_mut(), v.parse()) {
                    if key == "pos" {
                        e.0 = n;
                    } else {
                        e.1 = n;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

pub async fn queue(client: &Client) -> Result<Queue, String> {
    let mut conn = client.connect().await.map_err(|e| e.to_string())?;
    let status = run(&mut conn, "status").await?;
    let entries = parse_queue(&run(&mut conn, "playlistinfo").await?);
    Ok(Queue {
        entries,
        current: status.get("songid").and_then(|v| v.parse().ok()),
        elapsed: status.get("elapsed").unwrap_or("0").to_owned(),
        state: status.get("state").unwrap_or("stop").to_owned(),
    })
}

/// One database update, waited for.
pub async fn rescan(client: &Client) -> Result<(), String> {
    let mut conn = client.connect().await.map_err(|e| e.to_string())?;
    run(&mut conn, "update").await?;
    let started = tokio::time::Instant::now();
    loop {
        tokio::time::sleep(Duration::from_millis(300)).await;
        if !crate::library::scan::is_updating(&run(&mut conn, "status").await?) {
            return Ok(());
        }
        if started.elapsed() > SCAN_PATIENCE {
            return Err("MPD is still scanning".into());
        }
    }
}

async fn playlists(conn: &mut Conn, moved: &HashMap<&str, &str>, failed: &mut Vec<String>) {
    let names: Vec<String> = match run(conn, "listplaylists").await {
        Ok(r) => all(&r, "playlist").map(str::to_owned).collect(),
        Err(e) => return failed.push(format!("the playlists cannot be read: {e}")),
    };
    for name in names {
        let Ok(quoted) = arg(&name) else { continue };
        let Ok(r) = run(conn, &format!("listplaylist {quoted}")).await else {
            continue;
        };
        let entries: Vec<String> = all(&r, "file").map(str::to_owned).collect();
        for (pos, uri) in entries.iter().enumerate() {
            let Some(new) = moved.get(uri.as_str()) else {
                continue;
            };
            let done = match arg(new) {
                Ok(new) => {
                    let add = format!("playlistadd {quoted} {new} {pos}");
                    let drop = format!("playlistdelete {quoted} {}", pos + 1);
                    conn.command_list(&[&add, &drop])
                        .await
                        .map(drop_replies)
                        .map_err(|e| e.to_string())
                }
                Err(e) => Err(e),
            };
            if let Err(e) = done {
                failed.push(format!("playlist {name}: {uri} was not updated ({e})"));
            }
        }
    }
}

fn drop_replies(_: Vec<Response>) {}

async fn restore_queue(
    conn: &mut Conn,
    before: &Queue,
    moved: &HashMap<&str, &str>,
) -> Result<(), String> {
    let now = parse_queue(&run(conn, "playlistinfo").await?);
    let mut length = now.len();
    let mut resume = None;
    for (pos, id, uri) in &before.entries {
        let Some(new) = moved.get(uri.as_str()) else {
            continue;
        };
        if now.iter().any(|e| e.1 == *id && e.2 == *uri) {
            run(conn, &format!("deleteid {id}")).await?;
            length -= 1;
        }
        let at = (*pos as usize).min(length);
        let r = run(conn, &format!("addid {} {at}", arg(new)?)).await?;
        length += 1;
        if before.current == Some(*id) {
            resume = r.get("Id").and_then(|v| v.parse::<u32>().ok());
        }
    }
    if let Some(id) = resume
        && before.state != "stop"
    {
        run(conn, &format!("seekid {id} {}", before.elapsed)).await?;
        if before.state == "pause" {
            run(conn, "pause 1").await?;
        }
    }
    Ok(())
}

/// After the rescan: playlists, stickers and the queue take the new paths. Returns what
/// could not be updated.
pub async fn follow(client: &Client, moves: &[Moved], before: &Queue) -> Vec<String> {
    let mut failed = Vec::new();
    if moves.is_empty() {
        return failed;
    }
    let moved: HashMap<&str, &str> = moves.iter().map(|m| (m.0.as_str(), m.1.as_str())).collect();
    let mut conn = match client.connect().await {
        Ok(c) => c,
        Err(e) => return vec![format!("the player cannot be reached: {e}")],
    };
    playlists(&mut conn, &moved, &mut failed).await;
    for (old, new, stickers) in moves {
        let (Ok(old_q), Ok(new_q)) = (arg(old), arg(new)) else {
            continue;
        };
        for (name, value) in stickers {
            let (Ok(name), Ok(value)) = (arg(name), arg(value)) else {
                continue;
            };
            if let Err(e) = run(
                &mut conn,
                &format!("sticker set song {new_q} {name} {value}"),
            )
            .await
            {
                failed.push(format!("{new}: a rating or count was not kept ({e})"));
            }
        }
        if !stickers.is_empty() {
            // The old rows are tidied where MPD allows it for a song that is gone.
            let _ = run(&mut conn, &format!("sticker delete song {old_q}")).await;
        }
    }
    if let Err(e) = restore_queue(&mut conn, before, &moved).await {
        failed.push(format!("the queue was not fully restored: {e}"));
    }
    failed
}
