//! What removing an album moves: its folder when only its music is in there, else its files.

use std::collections::BTreeSet;
use std::path::Path;

use crate::library::model::{Album, Index, parent};
use crate::tidy::files;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Paths to move, relative to the music root: one folder, or files.
    pub units: Vec<String>,
    pub files: u32,
    pub bytes: u64,
}

/// The file a track is in: itself, or the CUE sheet or container it is listed under.
fn file_of(root: &Path, uri: &str) -> Result<String, String> {
    if files::file(root, uri).is_ok() {
        return Ok(uri.to_owned());
    }
    let up = parent(uri);
    if files::file(root, up).is_ok() {
        return Ok(up.to_owned());
    }
    Err(format!(
        "{uri}: the file is not there (rescan the library first)"
    ))
}

/// Every file under `rel` with its size; links are not followed.
fn walk(root: &Path, rel: &str, depth: u8, out: &mut Vec<(String, u64)>) -> Result<(), String> {
    for entry in std::fs::read_dir(root.join(rel)).map_err(files::words)? {
        let entry = entry.map_err(files::words)?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| format!("{rel}: holds a file name that is not text"))?;
        let path = format!("{rel}/{name}");
        let meta = std::fs::symlink_metadata(entry.path()).map_err(files::words)?;
        if meta.is_dir() {
            if depth == 0 {
                return Err(format!("{rel}: too many folders inside"));
            }
            walk(root, &path, depth - 1, out)?;
        } else {
            out.push((path, meta.len()));
        }
    }
    Ok(())
}

fn size(root: &Path, rel: &str) -> u64 {
    std::fs::symlink_metadata(root.join(rel)).map_or(0, |m| m.len())
}

/// Whether all of `dir` is this album's.
fn whole_folder(root: &Path, index: &Index, album: &Album, own: &BTreeSet<String>) -> Option<Plan> {
    let dir = album.dir.as_str();
    let inside = format!("{dir}/");
    if dir.is_empty() || !own.iter().all(|f| f.starts_with(&inside)) {
        return None;
    }
    let others = index
        .albums
        .iter()
        .filter(|a| a.id != album.id)
        .flat_map(|a| a.tracks.iter())
        .any(|t| t.uri.starts_with(&inside));
    let real = files::inside(root, dir).ok()?;
    if others || !std::fs::symlink_metadata(real).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    let mut all = Vec::new();
    walk(root, dir, 6, &mut all).ok()?;
    // A CUE sheet's audio file is not a track of its own.
    let cue = own.iter().any(|f| f.to_ascii_lowercase().ends_with(".cue"));
    if !cue
        && all
            .iter()
            .any(|(f, _)| files::is_audio(Path::new(f)) && !own.contains(f))
    {
        return None;
    }
    Some(Plan {
        units: vec![dir.to_owned()],
        files: u32::try_from(all.len()).unwrap_or(u32::MAX),
        bytes: all.iter().map(|f| f.1).sum(),
    })
}

pub fn plan(root: &Path, index: &Index, album: &Album) -> Result<Plan, String> {
    let own = album
        .tracks
        .iter()
        .map(|t| file_of(root, &t.uri))
        .collect::<Result<BTreeSet<_>, _>>()?;
    if own.is_empty() {
        return Err("The album has no files".into());
    }
    if let Some(p) = whole_folder(root, index, album, &own) {
        return Ok(p);
    }
    if own.iter().any(|f| f.to_ascii_lowercase().ends_with(".cue")) {
        return Err("This album is a CUE sheet in a folder it shares with other music".into());
    }
    Ok(Plan {
        files: u32::try_from(own.len()).unwrap_or(u32::MAX),
        bytes: own.iter().map(|f| size(root, f)).sum(),
        units: own.into_iter().collect(),
    })
}
