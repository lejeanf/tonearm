//! The disk snapshot of the index: `<state>/library.json.gz`, so a restart can serve the
//! library before MPD has been read again. MPD stays the source of truth: the snapshot is
//! used only while its `db_update` matches what MPD reports, and rebuilt otherwise.

use std::io::{Read as _, Write as _};
use std::path::Path;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;

use super::model::{FORMAT, Index};

pub const FILE_NAME: &str = "library.json.gz";
/// The snapshot is refused beyond this size once uncompressed (memory guard).
const MAX_JSON_BYTES: u64 = 512 * 1024 * 1024;

pub fn save(dir: &Path, index: &Index) -> std::io::Result<()> {
    let json = serde_json::to_vec(index).map_err(std::io::Error::other)?;
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(&json)?;
    let bytes = gz.finish()?;
    super::write_atomic(&dir.join(FILE_NAME), &bytes)
}

/// The saved index, or why it cannot be used (missing, damaged or of another format).
pub fn load(dir: &Path) -> Result<Index, String> {
    let file = std::fs::File::open(dir.join(FILE_NAME)).map_err(|e| e.to_string())?;
    let mut json = Vec::new();
    GzDecoder::new(file)
        .take(MAX_JSON_BYTES)
        .read_to_end(&mut json)
        .map_err(|e| format!("damaged: {e}"))?;
    let mut index: Index = serde_json::from_slice(&json).map_err(|e| format!("damaged: {e}"))?;
    if index.format != FORMAT {
        return Err(format!(
            "format {} is not the current one ({FORMAT})",
            index.format
        ));
    }
    index.relink();
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::super::model::DbSong;
    use super::*;

    #[test]
    fn a_snapshot_round_trips_and_a_bad_one_is_refused() {
        let dir = std::env::temp_dir().join(format!("tonearm-snap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(load(&dir).is_err());
        let idx = Index::build(
            vec![DbSong {
                uri: "a/b.flac".into(),
                album: "B".into(),
                artist: "A".into(),
                ..DbSong::default()
            }],
            42,
            1,
        );
        save(&dir, &idx).unwrap();
        let back = load(&dir).unwrap();
        assert_eq!(back.db_update, 42);
        assert!(back.track("a/b.flac").is_some(), "lookups are rebuilt");
        std::fs::write(dir.join(FILE_NAME), b"garbage").unwrap();
        assert!(load(&dir).unwrap_err().starts_with("damaged"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
