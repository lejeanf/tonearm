use crate::util::clip;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tonearm_proto::lidarr::{Stage, valid_mbid};
use tonearm_proto::setting;
use tonearm_proto::unstick::{
    Candidate, Candidates, GrabRequest, LINK_FORMATS, LinkRequest, Reason, Stuck, WhyState,
};
use tonearm_proto::{Severity, Source};

use super::client::Client;
use super::store::{Entry, SoulseekFetch};
use super::{Inner, Lidarr, LidarrError, model, slskd, unzip};
use crate::engine::activity::NewEntry;
use crate::net::Fetcher;
use crate::secrets::{KeySlot, Secret};
use crate::util::{lock, now_ms};

pub const SLSKD_KEY_NAME: &str = "slskd_api_key";
pub(super) const RECHECK_MS: u64 = 6 * 60 * 60 * 1000;
const IMPORT_GIVE_UP_MS: u64 = 10 * 60 * 1000;
const MAX_CANDIDATES: usize = 100;
const MAX_DOWNLOAD: u64 = 3 << 30;
const MAX_DOWNLOADS_AT_ONCE: usize = 3;
const SLSKD_FOR: Duration = Duration::from_secs(10);
const SEARCHES_FOR: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Default)]
struct Found {
    at_ms: u64,
    items: Vec<Candidate>,
    error: String,
}

#[derive(Debug, Clone, Default)]
struct Link {
    note: String,
    busy: bool,
    sent: Option<(u64, String)>,
}

#[derive(Default)]
struct Memory {
    found: HashMap<String, Found>,
    asking: HashSet<String>,
    searches: HashMap<String, Option<i64>>,
    queue: HashMap<String, (i64, String)>,
    links: HashMap<String, Link>,
}

type Told<T> = Arc<Result<Vec<T>, slskd::Error>>;
type Kept<T> = tokio::sync::Mutex<Option<(Instant, Told<T>)>>;

pub(super) struct Unstick {
    memory: Mutex<Memory>,
    asking: tokio::sync::Mutex<()>,
    rev: AtomicU32,
    transfers: Kept<slskd::UserTransfers>,
    searches: Kept<slskd::Search>,
    memory_key: Mutex<Option<Secret>>,
    activity: Option<crate::engine::Handle>,
    fetcher: Arc<Fetcher>,
    pub(super) import: Option<(PathBuf, String)>,
}

impl Unstick {
    pub(super) fn new(
        activity: Option<crate::engine::Handle>,
        connect_to: Option<std::net::SocketAddr>,
        import: Option<(PathBuf, String)>,
    ) -> Self {
        Self {
            memory: Mutex::default(),
            asking: tokio::sync::Mutex::new(()),
            rev: AtomicU32::new(0),
            transfers: Kept::default(),
            searches: Kept::default(),
            memory_key: Mutex::new(None),
            activity,
            fetcher: Fetcher::new(connect_to),
            import,
        }
    }

    pub(super) fn rev(&self) -> u32 {
        self.rev.load(Ordering::Relaxed)
    }

    pub(super) fn search_wanted(&self, id: &str) {
        let mut m = lock(&self.memory);
        m.searches.insert(id.to_owned(), None);
        m.found.remove(id);
        m.links.remove(id);
    }

    pub(super) fn search_sent(&self, id: &str, answer: &[u8]) {
        let command = serde_json::from_slice::<Value>(answer)
            .ok()
            .and_then(|v| v.get("id").and_then(Value::as_i64));
        let mut m = lock(&self.memory);
        match command {
            Some(c) => m.searches.insert(id.to_owned(), Some(c)),
            None => m.searches.remove(id),
        };
    }

    pub(super) fn forget(&self, id: &str) {
        let mut m = lock(&self.memory);
        m.found.remove(id);
        m.searches.remove(id);
        m.queue.remove(id);
        m.links.remove(id);
    }

    pub(super) fn searching(&self) -> bool {
        !lock(&self.memory).searches.is_empty()
    }
}

fn invalid(message: &str) -> LidarrError {
    LidarrError::Invalid(message.to_owned())
}

pub(super) fn candidate(r: model::Release) -> Option<Candidate> {
    (!r.guid.is_empty() && r.guid.len() <= 2048).then(|| Candidate {
        guid: r.guid,
        indexer_id: r.indexer_id,
        title: clip(&r.title, 240),
        quality: clip(&r.quality.quality.name, 40),
        size: r.size.max(0.0) as u64,
        seeders: r.seeders,
        protocol: if r.protocol.to_ascii_lowercase().starts_with("usenet") {
            "usenet".to_owned()
        } else {
            "torrent".to_owned()
        },
        indexer: clip(&r.indexer, 60),
        rejections: r.rejections.iter().take(6).map(|x| clip(x, 200)).collect(),
    })
}

fn kind_of(rejection: &str) -> String {
    let r = rejection.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| r.contains(w));
    let label = if has(&["blocklist", "blacklist"]) {
        "blocklisted"
    } else if has(&["not wanted in profile", "quality", "custom format"]) {
        "quality profile"
    } else if has(&["seeder"]) {
        "not enough seeders"
    } else if has(&["track"]) {
        "track count"
    } else if has(&[
        "unknown artist",
        "unknown album",
        "wrong album",
        "wrong artist",
        "unable to identify",
        "unable to parse",
    ]) {
        "another album or artist"
    } else if has(&["size", "larger than", "smaller than"]) {
        "size limit"
    } else if has(&["delay"]) {
        "delay profile"
    } else if has(&["queue", "already"]) {
        "already grabbed"
    } else if has(&["free space", "disk space"]) {
        "disk space"
    } else if has(&["language"]) {
        "language"
    } else {
        return clip(rejection, 60);
    };
    label.to_owned()
}

fn reasons(items: &[Candidate]) -> Vec<Reason> {
    let mut out: Vec<Reason> = Vec::new();
    for c in items {
        let Some(first) = c.rejections.first() else {
            continue;
        };
        let label = kind_of(first);
        match out.iter_mut().find(|r| r.label == label) {
            Some(r) => r.count += 1,
            None => out.push(Reason { label, count: 1 }),
        }
    }
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.label.cmp(&b.label)));
    out.truncate(4);
    out
}

pub(super) fn queue_reason(r: &model::QueueRecord) -> String {
    let said = r
        .error_message
        .as_deref()
        .filter(|t| !t.is_empty())
        .or_else(|| {
            r.status_messages
                .iter()
                .find_map(|m| m.messages.first().map(String::as_str))
        })
        .unwrap_or_default();
    let lower = said.to_ascii_lowercase();
    if lower.contains("stalled") {
        return "stalled, no seeders or connections".to_owned();
    }
    if lower.contains("metadata") {
        return "waiting for the torrent's details: no peer has sent them".to_owned();
    }
    if !said.is_empty() {
        return clip(said, 160);
    }
    match r.status.to_ascii_lowercase().as_str() {
        "queued" => "queued in the download client",
        "paused" => "paused in the download client",
        "delay" => "held back by a delay profile in Lidarr",
        "downloadclientunavailable" => "Lidarr can't reach its download client",
        _ => "",
    }
    .to_owned()
}

fn audio_kind(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"fLaC") {
        Some("flac")
    } else if head.starts_with(b"ID3")
        || (head.len() > 1 && head[0] == 0xff && matches!(head[1], 0xfb | 0xf3 | 0xf2))
    {
        Some("mp3")
    } else if head.starts_with(b"OggS") {
        Some("ogg")
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WAVE") {
        Some("wav")
    } else if head.get(4..8) == Some(b"ftyp") {
        Some("m4a")
    } else {
        None
    }
}

fn leaf_of(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    path.rsplit('/').next().unwrap_or_default().to_owned()
}

fn share(path: &Path, dir: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if dir { 0o775 } else { 0o664 };
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = (path, dir);
}

fn new_folder(root: &Path, name: &str) -> Result<(PathBuf, String), String> {
    for n in 1..20 {
        let leaf = if n == 1 {
            name.to_owned()
        } else {
            format!("{name} ({n})")
        };
        let path = root.join(&leaf);
        match std::fs::create_dir(&path) {
            Ok(()) => {
                share(&path, true);
                return Ok((path, leaf));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("cannot write into the import folder: {e}")),
        }
    }
    Err("the import folder already holds many folders of that name".to_owned())
}

fn place(part: &Path, work: &Path, root: &Path, name: &str, track: &str) -> Result<String, String> {
    let failed = |e: std::io::Error| format!("cannot write into the import folder: {e}");
    if work.exists() {
        std::fs::remove_dir_all(work).map_err(failed)?;
    }
    std::fs::create_dir(work).map_err(failed)?;
    lay_out(part, work, track)?;
    share(work, true);
    let (folder, leaf) = new_folder(root, name)?;
    if let Err(e) = std::fs::rename(work, &folder) {
        let _ = std::fs::remove_dir(&folder);
        return Err(failed(e));
    }
    Ok(leaf)
}

fn unfinished(id: &str, kind: &str) -> String {
    format!(".tonearm-{}-{id}.{kind}", std::process::id())
}

fn leftover(name: &str) -> Option<bool> {
    let (pid, rest) = name.strip_prefix(".tonearm-")?.split_once('-')?;
    let (id, kind) = rest.rsplit_once('.')?;
    let earlier = pid.parse::<u32>().is_ok_and(|p| p != std::process::id());
    let folder = match kind {
        "part" => false,
        "unpacked" => true,
        _ => return None,
    };
    (earlier && valid_mbid(id)).then_some(folder)
}

pub(super) fn sweep(root: &Path) -> u32 {
    let mut gone = 0;
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let Some(folder) = entry.file_name().to_str().and_then(leftover) else {
            continue;
        };
        let removed = match entry.file_type() {
            Ok(t) if folder && t.is_dir() => std::fs::remove_dir_all(entry.path()).is_ok(),
            Ok(t) if !folder && t.is_file() => std::fs::remove_file(entry.path()).is_ok(),
            _ => false,
        };
        gone += u32::from(removed);
    }
    gone
}

fn lay_out(part: &Path, folder: &Path, name: &str) -> Result<(), String> {
    use std::io::Read;
    let mut head = [0u8; 16];
    let n = std::fs::File::open(part)
        .and_then(|mut f| f.read(&mut head))
        .map_err(|e| format!("cannot read the downloaded file: {e}"))?;
    let head = &head[..n];
    if head.starts_with(b"PK\x03\x04") {
        unzip::extract(part, folder)?;
    } else {
        let kind = audio_kind(head)
            .ok_or("the address did not give an audio file or a zip (a web page, perhaps)")?;
        let mut file = unzip::safe_name(name);
        if !unzip::AUDIO.contains(&unzip::extension(&file).as_str()) {
            file = unzip::safe_name(&format!("{file}.{kind}"));
        }
        std::fs::rename(part, folder.join(&file))
            .map_err(|e| format!("cannot write into the import folder: {e}"))?;
    }
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        share(&entry.path(), false);
    }
    Ok(())
}

fn join_remote(base: &str, leaf: &str) -> String {
    let sep = if base.contains('\\') { '\\' } else { '/' };
    format!("{}{sep}{leaf}", base.trim_end_matches(['/', '\\']))
}

async fn told<T>(
    kept: &Kept<T>,
    keep: Duration,
    ask: impl Future<Output = Result<Vec<T>, slskd::Error>>,
) -> Told<T> {
    let mut kept = kept.lock().await;
    if let Some((at, told)) = &*kept
        && at.elapsed() < if told.is_ok() { keep } else { SLSKD_FOR }
    {
        return told.clone();
    }
    let told = Arc::new(ask.await);
    *kept = Some((Instant::now(), told.clone()));
    told
}

impl Lidarr {
    fn slskd_key(&self) -> Option<Secret> {
        self.inner.slskd_key()
    }

    pub fn set_slskd_key(&self, key: &str) -> Result<(), LidarrError> {
        self.inner.slskd_key_slot().set(key)?;
        self.inner.bump();
        Ok(())
    }

    pub async fn why(&self) -> WhyState {
        let inner = &self.inner;
        let entries: Vec<Entry> = lock(&inner.store)
            .entries
            .iter()
            .filter(|e| e.removed_ms.is_none())
            .cloned()
            .collect();
        let stages: HashMap<String, Stage> = inner
            .state
            .borrow()
            .requests
            .iter()
            .map(|r| (r.id.clone(), r.stage))
            .collect();
        let waiting: Vec<&Entry> = entries
            .iter()
            .filter(|e| stages.get(&e.id).is_some_and(|s| *s != Stage::Imported))
            .collect();
        let client = inner.slskd();
        let seen = match &client {
            Some(c) if !waiting.is_empty() => {
                Some((c, tokio::join!(inner.transfers(c), inner.searches(c))))
            }
            _ => None,
        };
        let mut offline: HashMap<String, bool> = HashMap::new();
        let mut items = Vec::new();
        for e in waiting {
            let mut s = inner.stuck(e);
            let told = seen
                .as_ref()
                .map(|(c, (transfers, searches))| (c, transfers.as_ref(), searches.as_ref()));
            match told {
                Some((c, Ok(transfers), searches)) => {
                    let requested = stages.get(&e.id) == Some(&Stage::Requested);
                    let search = searches
                        .as_ref()
                        .ok()
                        .and_then(|all| slskd::searched(all, &e.artist, &e.title))
                        .filter(|_| requested);
                    let transfer = slskd::matching(transfers, &e.artist, &e.title)
                        .filter(|(_, dir)| !search.is_some_and(|s| s.after(dir)));
                    if let Some((user, dir)) = transfer {
                        if !offline.contains_key(user) {
                            offline.insert(user.to_owned(), c.offline(user).await == Some(true));
                        }
                        let gone = offline.get(user).copied().unwrap_or(false);
                        s.soulseek = slskd::words(&clip(user, 60), dir, gone);
                    } else if let Some(search) = search {
                        s.soulseek = search.words();
                        s.soulseek_ms = search.at_ms();
                    } else if let Err(err) = searches
                        && requested
                    {
                        s.soulseek = err.words();
                    } else if requested {
                        s.soulseek = "Soulseek: no search seen yet".to_owned();
                    }
                }
                Some((_, Err(err), _)) => s.soulseek = err.words(),
                None => {}
            }
            items.push(s);
        }
        WhyState {
            items,
            slskd: client.is_some(),
            slskd_key_set: self.slskd_key().is_some(),
            direct: inner.unstick.import.is_some(),
        }
    }

    fn entry(&self, id: &str) -> Result<Entry, LidarrError> {
        lock(&self.inner.store)
            .entries
            .iter()
            .find(|e| e.id == id && e.removed_ms.is_none())
            .cloned()
            .ok_or_else(|| invalid("that request is not followed"))
    }

    pub async fn releases(&self, id: &str, refresh: bool) -> Result<Candidates, LidarrError> {
        let e = self.entry(id)?;
        if e.album_id.is_none() {
            return Err(invalid(
                "Lidarr is still adding this album: try in a moment",
            ));
        }
        let found = self.inner.ask_indexers(&e, refresh).await;
        if !found.error.is_empty() {
            return Err(LidarrError::Failed(found.error));
        }
        Ok(Candidates {
            checked_ms: found.at_ms,
            items: found.items,
        })
    }

    pub async fn search_again(&self, id: &str) -> Result<(), LidarrError> {
        let e = self.entry(id)?;
        self.inner.room.look().await?;
        self.retry(id)?;
        if self.inner.first_in_line().is_none_or(|first| first == id) {
            self.inner.unstick.search_wanted(id);
        }
        self.inner.bump();
        self.inner
            .log(
                Severity::Info,
                "lidarr.search",
                &format!("Searching again for {} ({})", e.title, e.artist),
            )
            .await;
        Ok(())
    }

    pub async fn grab(&self, req: &GrabRequest) -> Result<(), LidarrError> {
        let e = self.entry(&req.id)?;
        self.inner.room.look().await?;
        let album_id = e
            .album_id
            .ok_or_else(|| invalid("that album is not in Lidarr"))?;
        let listed = |found: &Found| {
            found
                .items
                .iter()
                .find(|c| c.guid == req.guid && c.indexer_id == req.indexer_id)
                .cloned()
        };
        let known = lock(&self.inner.unstick.memory)
            .found
            .get(&req.id)
            .and_then(listed);
        let c = known.ok_or_else(|| invalid("that release is no longer listed: look again"))?;
        let client = self.inner.client()?;
        let album: model::Album = client.get(&format!("/album/{album_id}")).await?;
        let body = json!({
            "guid": c.guid,
            "indexerId": c.indexer_id,
            "albumId": album_id,
            "artistId": album.artist_id,
        });
        if let Err(first) = client.post("/release", &body).await {
            if !matches!(&first, LidarrError::Failed(m) if m.contains("cache")) {
                return Err(first);
            }
            if listed(&self.inner.ask_indexers(&e, true).await).is_none() {
                return Err(invalid("the indexers no longer offer that release"));
            }
            client.post("/release", &body).await?;
        }
        lock(&self.inner.unstick.memory).links.remove(&req.id);
        let rejected = c
            .rejections
            .first()
            .map(|r| format!(" (although Lidarr rejected it: {r})"))
            .unwrap_or_default();
        self.inner
            .log(
                Severity::Info,
                "lidarr.grab",
                &format!("Grabbed {} from {}{rejected}", c.title, c.indexer),
            )
            .await;
        self.inner.kick.notify_one();
        Ok(())
    }

    pub async fn blocklist(&self, id: &str) -> Result<(), LidarrError> {
        let e = self.entry(id)?;
        let queued = lock(&self.inner.unstick.memory).queue.get(id).cloned();
        let (queue_id, _) = queued.ok_or_else(|| invalid("there is no download to remove"))?;
        let client = self.inner.client()?;
        client
            .delete(&format!(
                "/queue/{queue_id}?removeFromClient=true&blocklist=true"
            ))
            .await?;
        {
            let mut m = lock(&self.inner.unstick.memory);
            m.queue.remove(id);
            m.found.remove(id);
        }
        self.inner.bump();
        self.inner
            .log(
                Severity::Info,
                "lidarr.blocklist",
                &format!(
                    "Removed and blocklisted the download of {} ({})",
                    e.title, e.artist
                ),
            )
            .await;
        self.inner.kick.notify_one();
        Ok(())
    }

    pub async fn link(&self, req: LinkRequest) -> Result<(), LidarrError> {
        self.inner.room.look().await?;
        let (e, how) = match req {
            LinkRequest::Torrent { id, url, format } => {
                let e = self.entry(&id)?;
                self.push_torrent(&e, url.trim(), &format).await?;
                (e, "sent to Lidarr's download client")
            }
            LinkRequest::Soulseek { id, user, folder } => {
                let e = self.entry(&id)?;
                self.fetch_folder(&e, user.trim(), folder.trim()).await?;
                (e, "slskd is downloading the folder")
            }
            LinkRequest::File { id, url } => {
                let e = self.entry(&id)?;
                if let Some((root, _)) = &self.inner.unstick.import {
                    self.inner.room.look_at(root).await?;
                }
                self.start_download(&e, url.trim())?;
                (e, "Tonearm is downloading the file")
            }
        };
        self.inner.bump();
        self.inner
            .log(
                Severity::Info,
                "lidarr.link",
                &format!("Link given for {} ({}): {how}", e.title, e.artist),
            )
            .await;
        self.inner.kick.notify_one();
        Ok(())
    }

    async fn push_torrent(&self, e: &Entry, url: &str, format: &str) -> Result<(), LidarrError> {
        if !LINK_FORMATS.contains(&format) {
            return Err(invalid("choose the format of the files"));
        }
        let lower = url.to_ascii_lowercase();
        let magnet = lower.starts_with("magnet:?") && lower.contains("xt=urn:bt");
        let web = lower.starts_with("https://") || lower.starts_with("http://");
        if !(magnet || web) || url.len() > 4000 || url.chars().any(char::is_control) {
            return Err(invalid(
                "paste a magnet link or the address of a .torrent file",
            ));
        }
        let year = e.year.map(|y| format!(" ({y})")).unwrap_or_default();
        let mut body = json!({
            "title": format!("{} - {}{year} [WEB {}]", e.artist, e.title, format.replace('-', " ")),
            "protocol": "TorrentDownloadProtocol",
            "publishDate": jiff::Timestamp::now().to_string(),
            "downloadUrl": url,
        });
        if magnet && let Some(o) = body.as_object_mut() {
            o.insert("magnetUrl".into(), json!(url));
        }
        let client = self.inner.client()?;
        let answer = client.post("/release/push", &body).await?;
        let answer: Value = model::parse(&answer).map_err(|_| LidarrError::NotLidarr)?;
        let one = match &answer {
            Value::Array(a) => a.first().cloned().unwrap_or_default(),
            other => other.clone(),
        };
        let refused: Vec<String> = one
            .get("rejections")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| clip(s, 120))
                    .collect()
            })
            .unwrap_or_default();
        if one.get("approved").and_then(Value::as_bool) != Some(true) {
            return Err(LidarrError::Invalid(if refused.is_empty() {
                "Lidarr did not take the link".to_owned()
            } else {
                format!("Lidarr refused it: {}", refused.join(", "))
            }));
        }
        lock(&self.inner.unstick.memory).links.insert(
            e.id.clone(),
            Link {
                note: "Your link was sent to Lidarr's download client".to_owned(),
                ..Link::default()
            },
        );
        Ok(())
    }

    async fn fetch_folder(&self, e: &Entry, user: &str, folder: &str) -> Result<(), LidarrError> {
        let bad =
            |s: &str, max: usize| s.is_empty() || s.len() > max || s.chars().any(char::is_control);
        if bad(user, 64) || bad(folder, 600) {
            return Err(invalid("give the Soulseek user and the folder"));
        }
        if self.inner.settings.get(setting::SLSKD_DOWNLOADS).is_empty() {
            return Err(invalid(
                "set where Lidarr sees slskd's downloads, in Settings, Requests",
            ));
        }
        let client = self
            .inner
            .slskd()
            .ok_or_else(|| invalid("set up slskd in Settings, Requests"))?;
        let folder = folder.trim_end_matches(['\\', '/']);
        let failed = |e: slskd::Error| LidarrError::Invalid(e.words());
        let files: Vec<slskd::Shared> = client
            .folder(user, folder)
            .await
            .map_err(failed)?
            .into_iter()
            .filter(|f| {
                let ext = unzip::extension(&f.filename);
                unzip::AUDIO.contains(&ext.as_str())
                    || matches!(ext.as_str(), "jpg" | "png" | "cue")
            })
            .take(200)
            .map(|mut f| {
                if !f.filename.contains('\\') {
                    f.filename = format!("{folder}\\{}", f.filename);
                }
                f
            })
            .collect();
        if files.is_empty() {
            return Err(invalid("that user shares no audio files in that folder"));
        }
        client.enqueue(user, &files).await.map_err(failed)?;
        self.inner.update_entry(&e.id, |x| {
            x.soulseek = Some(SoulseekFetch {
                user: user.to_owned(),
                folder: folder.to_owned(),
            });
        });
        *self.inner.unstick.transfers.lock().await = None;
        lock(&self.inner.unstick.memory).links.insert(
            e.id.clone(),
            Link {
                note: "slskd is downloading your folder".to_owned(),
                ..Link::default()
            },
        );
        Ok(())
    }

    fn start_download(&self, e: &Entry, url: &str) -> Result<(), LidarrError> {
        let Some((root, remote)) = self.inner.unstick.import.clone() else {
            return Err(invalid(
                "direct links need an import folder: see [lidarr] import_dir in config.toml",
            ));
        };
        if !url.to_ascii_lowercase().starts_with("http") || url.len() > 4000 {
            return Err(invalid("paste the https address of an audio file or a zip"));
        }
        if !root.is_dir() {
            return Err(invalid("the import folder does not exist"));
        }
        {
            let mut m = lock(&self.inner.unstick.memory);
            if m.links.get(&e.id).is_some_and(|l| l.busy) {
                return Err(invalid("a file is already downloading for this album"));
            }
            if m.links.values().filter(|l| l.busy).count() >= MAX_DOWNLOADS_AT_ONCE {
                return Err(invalid("wait for the other downloads to finish"));
            }
            m.links.insert(
                e.id.clone(),
                Link {
                    note: "Downloading your file".to_owned(),
                    busy: true,
                    sent: None,
                },
            );
        }
        let inner = self.inner.clone();
        let (e, url) = (e.clone(), url.to_owned());
        tokio::spawn(async move {
            let done = inner.download(&e, &url, &root, &remote).await;
            let link = match done {
                Ok(folder) => Link {
                    note: "Handed to Lidarr to import".to_owned(),
                    busy: false,
                    sent: Some((now_ms(), folder)),
                },
                Err(why) => {
                    inner
                        .log(
                            Severity::Warn,
                            "lidarr.link",
                            &format!("The link for {} could not be used: {why}", e.title),
                        )
                        .await;
                    Link {
                        note: format!("Your link failed: {why}"),
                        ..Link::default()
                    }
                }
            };
            lock(&inner.unstick.memory).links.insert(e.id.clone(), link);
            inner.bump();
            inner.kick.notify_one();
        });
        Ok(())
    }
}

impl Inner {
    pub(super) fn bump(&self) {
        self.unstick.rev.fetch_add(1, Ordering::Relaxed);
        self.publish();
    }

    async fn log(&self, severity: Severity, code: &'static str, message: &str) {
        if let Some(a) = &self.unstick.activity {
            a.log(NewEntry::new(severity, Source::Lidarr, code, message))
                .await;
        }
    }

    fn slskd_key_slot(&self) -> KeySlot<'_> {
        KeySlot {
            name: SLSKD_KEY_NAME,
            secrets: self.secrets.as_deref(),
            memory: &self.unstick.memory_key,
        }
    }

    fn slskd_key(&self) -> Option<Secret> {
        self.slskd_key_slot().get()
    }

    fn slskd(&self) -> Option<slskd::Client> {
        let url = self.settings.get(setting::SLSKD_URL);
        if url.is_empty() {
            return None;
        }
        slskd::Client::new(&url, &self.slskd_key()?)
    }

    async fn transfers(&self, client: &slskd::Client) -> Told<slskd::UserTransfers> {
        told(&self.unstick.transfers, SLSKD_FOR, client.downloads()).await
    }

    async fn searches(&self, client: &slskd::Client) -> Told<slskd::Search> {
        told(&self.unstick.searches, SEARCHES_FOR, client.searches()).await
    }

    fn stuck(&self, e: &Entry) -> Stuck {
        let m = lock(&self.unstick.memory);
        let found = m.found.get(&e.id);
        let link = m
            .links
            .get(&e.id)
            .map(|l| match &l.sent {
                Some((at, folder)) if now_ms().saturating_sub(*at) > IMPORT_GIVE_UP_MS => format!(
                    "Lidarr did not import your files: open Lidarr, Wanted, Manual Import, and choose {folder}"
                ),
                _ => l.note.clone(),
            })
            .unwrap_or_default();
        Stuck {
            id: e.id.clone(),
            searching: m.searches.contains_key(&e.id) || m.asking.contains(&e.id),
            checked_ms: found.filter(|f| f.error.is_empty()).map(|f| f.at_ms),
            results: found.map_or(0, |f| f.items.len() as u32),
            rejected: found.map_or(0, |f| {
                f.items.iter().filter(|c| !c.rejections.is_empty()).count() as u32
            }),
            reasons: found.map(|f| reasons(&f.items)).unwrap_or_default(),
            error: found.map(|f| f.error.clone()).unwrap_or_default(),
            queue: m.queue.get(&e.id).map(|q| q.1.clone()).unwrap_or_default(),
            removable: m.queue.contains_key(&e.id),
            soulseek: String::new(),
            soulseek_ms: None,
            link,
        }
    }

    async fn ask_indexers(&self, e: &Entry, refresh: bool) -> Found {
        let recent = |m: &Memory| {
            m.found
                .get(&e.id)
                .filter(|f| now_ms().saturating_sub(f.at_ms) < RECHECK_MS)
                .cloned()
        };
        let started = now_ms();
        if !refresh {
            let mut m = lock(&self.unstick.memory);
            if let Some(f) = recent(&m) {
                m.asking.remove(&e.id);
                return f;
            }
        }
        lock(&self.unstick.memory).asking.insert(e.id.clone());
        self.bump();
        let _one = self.unstick.asking.lock().await;
        let meanwhile = {
            let mut m = lock(&self.unstick.memory);
            let f = recent(&m).filter(|f| !refresh || f.at_ms > started);
            if f.is_some() {
                m.asking.remove(&e.id);
            }
            f
        };
        if let Some(f) = meanwhile {
            self.bump();
            return f;
        }
        let answer: Result<Vec<model::Release>, LidarrError> = async {
            let album = e.album_id.ok_or_else(|| invalid("not in Lidarr yet"))?;
            self.client()?
                .get(&format!("/release?albumId={album}"))
                .await
        }
        .await;
        let found = match answer {
            Ok(list) => {
                let mut items: Vec<Candidate> = list.into_iter().filter_map(candidate).collect();
                items.sort_by_key(|c| {
                    (
                        c.rejections.len(),
                        std::cmp::Reverse(c.seeders.unwrap_or(0)),
                    )
                });
                items.truncate(MAX_CANDIDATES);
                Found {
                    at_ms: now_ms(),
                    items,
                    error: String::new(),
                }
            }
            Err(err) => Found {
                at_ms: now_ms(),
                items: Vec::new(),
                error: err.to_string(),
            },
        };
        {
            let mut m = lock(&self.unstick.memory);
            m.asking.remove(&e.id);
            m.found.insert(e.id.clone(), found.clone());
        }
        self.bump();
        found
    }

    fn ask_later(self: &Arc<Self>, e: &Entry, refresh: bool) {
        if !lock(&self.unstick.memory).asking.insert(e.id.clone()) {
            return;
        }
        let (inner, e) = (self.clone(), e.clone());
        tokio::spawn(async move {
            inner.ask_indexers(&e, refresh).await;
        });
    }

    pub(super) async fn follow_stuck(
        self: &Arc<Self>,
        client: &Client,
        entries: &[Entry],
        queue: &model::Queue,
        stages: &HashMap<String, Stage>,
    ) {
        let before = lock(&self.unstick.memory).queue.clone();
        let now: HashMap<String, (i64, String)> = entries
            .iter()
            .filter_map(|e| {
                let r = queue.records.iter().find(|r| r.album_id == e.album_id)?;
                e.album_id?;
                Some((e.id.clone(), (r.id, queue_reason(r))))
            })
            .collect();
        if before != now {
            lock(&self.unstick.memory).queue = now;
            self.bump();
        }
        lock(&self.unstick.memory).searches.retain(|id, c| {
            c.is_some() || entries.iter().any(|e| &e.id == id && e.error.is_none())
        });
        let searches: Vec<(String, i64)> = lock(&self.unstick.memory)
            .searches
            .iter()
            .filter_map(|(id, c)| Some((id.clone(), (*c)?)))
            .collect();
        for (id, command) in searches {
            let status: Result<model::Command, _> =
                client.get(&format!("/command/{command}")).await;
            if status.is_ok_and(|c| matches!(c.status.as_str(), "queued" | "started")) {
                continue;
            }
            lock(&self.unstick.memory).searches.remove(&id);
            match entries.iter().find(|e| e.id == id) {
                Some(e) if stages.get(&id) == Some(&Stage::Requested) => self.ask_later(e, true),
                _ => self.bump(),
            }
        }
        for e in entries {
            if e.setup && e.error.is_none() && stages.get(&e.id) == Some(&Stage::Requested) {
                let due = {
                    let m = lock(&self.unstick.memory);
                    !m.searches.contains_key(&e.id)
                        && m.found
                            .get(&e.id)
                            .is_none_or(|f| now_ms().saturating_sub(f.at_ms) >= RECHECK_MS)
                };
                if due {
                    self.ask_later(e, false);
                }
            }
            if stages.get(&e.id) == Some(&Stage::Imported) {
                self.unstick.forget(&e.id);
            } else if let Some(job) = &e.soulseek {
                self.follow_folder(client, e, job).await;
            }
        }
    }

    async fn follow_folder(&self, client: &Client, e: &Entry, job: &SoulseekFetch) {
        let Some(slskd) = self.slskd() else { return };
        let all = self.transfers(&slskd).await;
        let Ok(all) = all.as_ref() else { return };
        let Some(dir) = all
            .iter()
            .filter(|u| u.username == job.user)
            .flat_map(|u| &u.directories)
            .find(|d| d.directory.eq_ignore_ascii_case(&job.folder))
        else {
            return;
        };
        let active = dir.files.iter().any(|f| !slskd::has(&f.state, "Completed"));
        if active {
            return;
        }
        let link = if slskd::finished(dir) {
            let leaf = job.folder.rsplit(['\\', '/']).next().unwrap_or_default();
            let path = join_remote(&self.settings.get(setting::SLSKD_DOWNLOADS), leaf);
            match import(client, &path).await {
                Ok(()) => Link {
                    note: "Handed to Lidarr to import".to_owned(),
                    busy: false,
                    sent: Some((now_ms(), path)),
                },
                Err(_) => return,
            }
        } else {
            Link {
                note: "Your Soulseek download failed: look in slskd".to_owned(),
                ..Link::default()
            }
        };
        lock(&self.unstick.memory).links.insert(e.id.clone(), link);
        self.update_entry(&e.id, |x| x.soulseek = None);
        self.bump();
    }

    async fn download(
        &self,
        e: &Entry,
        url: &str,
        root: &Path,
        remote: &str,
    ) -> Result<String, String> {
        let part = root.join(unfinished(&e.id, "part"));
        let result = async {
            let mut file = tokio::fs::File::create(&part)
                .await
                .map_err(|e| format!("cannot write into the import folder: {e}"))?;
            let mut shown = 0;
            self.unstick
                .fetcher
                .download(url, &mut file, MAX_DOWNLOAD, |done, total| {
                    let pct = total.and_then(|t| (done * 100).checked_div(t));
                    if let Some(pct) = pct
                        && pct >= shown + 5
                    {
                        shown = pct;
                        if let Some(l) = lock(&self.unstick.memory).links.get_mut(&e.id) {
                            l.note = format!("Downloading your file \u{b7} {pct} %");
                        }
                        self.bump();
                    }
                })
                .await?;
            file.sync_all()
                .await
                .map_err(|e| format!("cannot write into the import folder: {e}"))?;
            drop(file);
            let name = unzip::safe_name(&format!("{} - {}", e.artist, e.title));
            let (from, root, track) = (part.clone(), root.to_owned(), leaf_of(url));
            let work = root.join(unfinished(&e.id, "unpacked"));
            let leaf = tokio::task::spawn_blocking(move || {
                let laid = place(&from, &work, &root, &name, &track);
                if laid.is_err() {
                    let _ = std::fs::remove_dir_all(&work);
                }
                laid
            })
            .await
            .map_err(|_| "unpacking stopped unexpectedly".to_owned())
            .and_then(|r| r)?;
            let path = join_remote(remote, &leaf);
            let client = self.client().map_err(|e| e.to_string())?;
            import(&client, &path).await.map_err(|e| e.to_string())?;
            Ok(path)
        }
        .await;
        let _ = tokio::fs::remove_file(&part).await;
        result
    }
}

async fn import(client: &Client, path: &str) -> Result<(), LidarrError> {
    client
        .post(
            "/command",
            &json!({"name": "DownloadedAlbumsScan", "path": path, "importMode": "move"}),
        )
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn rejected(why: &str) -> Candidate {
        Candidate {
            rejections: vec![why.to_owned()],
            ..Candidate::default()
        }
    }

    #[test]
    fn only_tonearms_own_unfinished_downloads_are_swept() {
        let dir = TempDir::new("import-sweep");
        let id = "22222222-aaaa-4bbb-8ccc-000000000002";
        let earlier = std::process::id().wrapping_add(1);
        let unpacked = dir.join(format!(".tonearm-{earlier}-{id}.unpacked"));
        std::fs::create_dir_all(&unpacked).unwrap();
        std::fs::write(unpacked.join("01.flac"), b"half").unwrap();
        let running = unfinished(id, "part");
        for name in [
            &format!(".tonearm-{earlier}-{id}.part"),
            &running,
            ".tonearm-7-notes.part",
            "song.part",
        ] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        std::fs::create_dir(dir.join("Artist - Album")).unwrap();
        assert_eq!(sweep(&dir), 2);
        let mut left: Vec<_> = std::fs::read_dir(&*dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        left.sort();
        let mut kept = [
            ".tonearm-7-notes.part",
            "Artist - Album",
            "song.part",
            &running,
        ];
        kept.sort_unstable();
        assert_eq!(left, kept, "a running download or a file of someone else");
    }

    #[test]
    fn rejections_are_counted_by_kind() {
        let list = [
            rejected("MP3-192 is not wanted in profile"),
            rejected("Quality Profile does not allow this"),
            rejected("Not enough seeders: 0. Minimum seeders: 1"),
            rejected("Something new"),
            Candidate::default(),
        ];
        let r: Vec<(String, u32)> = reasons(&list)
            .into_iter()
            .map(|r| (r.label, r.count))
            .collect();
        assert_eq!(
            r,
            [
                ("quality profile".to_owned(), 2),
                ("Something new".to_owned(), 1),
                ("not enough seeders".to_owned(), 1),
            ]
        );
    }

    #[test]
    fn a_stalled_download_is_named() {
        let r = |status: &str, error: &str| model::QueueRecord {
            status: status.into(),
            error_message: (!error.is_empty()).then(|| error.to_owned()),
            ..model::QueueRecord::default()
        };
        assert!(
            queue_reason(&r("warning", "The download is stalled with no connections"))
                .starts_with("stalled")
        );
        assert!(
            queue_reason(&r("queued", "qBittorrent is downloading metadata")).contains("details")
        );
        assert_eq!(
            queue_reason(&r("queued", "")),
            "queued in the download client"
        );
        assert_eq!(queue_reason(&r("downloading", "")), "");
    }

    #[test]
    fn a_download_becomes_an_album_folder() {
        let root = TempDir::new("layout");
        let (folder, leaf) = new_folder(&root, "A - B").unwrap();
        assert_eq!(leaf, "A - B");
        assert_eq!(new_folder(&root, "A - B").unwrap().1, "A - B (2)");
        let part = root.join("x.part");
        std::fs::write(&part, b"fLaC....").unwrap();
        lay_out(&part, &folder, "track%201").unwrap();
        assert!(folder.join("track%201.flac").is_file());
        std::fs::write(&part, b"<!doctype html>").unwrap();
        assert!(lay_out(&part, &folder, "a.flac").is_err());
        assert_eq!(leaf_of("https://x.example/a/b.flac?t=1"), "b.flac");
        assert_eq!(join_remote("/data/downloads/", "A"), "/data/downloads/A");
        assert_eq!(join_remote("D:\\dl", "A"), "D:\\dl\\A");
    }
}
