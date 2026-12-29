use std::io::ErrorKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    Missing,
    Link,
    Changed,
    Full,
    LowSpace,
    NoRoom,
    ReadOnly,
    ReadOnlyFolder,
    DeniedFolder,
    NoAccess,
    Taken,
    Outside(String),
    NoAnswer,
    Unconfirmed,
    Replanned,
    TooLarge,
    Unsupported,
    Unreadable,
    Unsaved,
    OthersLost(String),
    SoundChanged,
    Changes(&'static str),
    Damaged,
    NotBack,
    Other(String),
}

impl FileError {
    pub fn for_good(&self) -> bool {
        matches!(
            self,
            Self::TooLarge
                | Self::Unsupported
                | Self::Unreadable
                | Self::Unsaved
                | Self::OthersLost(_)
                | Self::SoundChanged
                | Self::Changes(_)
                | Self::Damaged
                | Self::NotBack
        )
    }

    pub fn worth_retrying(&self) -> bool {
        matches!(
            self,
            Self::Full
                | Self::LowSpace
                | Self::NoRoom
                | Self::ReadOnly
                | Self::ReadOnlyFolder
                | Self::DeniedFolder
                | Self::NoAccess
                | Self::NoAnswer
                | Self::Unconfirmed
                | Self::Other(_)
        )
    }
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Missing => "the file is not there any more",
            Self::Link => "it is a link, not a file: left alone",
            Self::Changed => "the file changed on disk while Tonearm was working on it",
            Self::Full => "the disk is full",
            Self::LowSpace => {
                "the disk is almost full: the last 2 GB (5 % of a smaller disk) are kept for moving files and for Tonearm's lists. Empty the trash to free some"
            }
            Self::NoRoom => {
                "the disk is too full to rewrite this file: a copy of it and 64 MB more must fit beside it. Empty the trash to free some"
            }
            Self::ReadOnly => "it cannot be written: read-only, or no permission",
            Self::ReadOnlyFolder => crate::tidy::files::READ_ONLY,
            Self::DeniedFolder => {
                "Tonearm has no permission to write in the music folder: preview only."
            }
            Self::NoAccess => "the server has no permission to read the file",
            Self::Taken => "something already has this name where it would go",
            Self::Outside(why) | Self::Other(why) => why,
            Self::NoAnswer => {
                "the music folder did not answer in time; the change may still finish: check the trash"
            }
            Self::Unconfirmed => "the move could not be confirmed on disk",
            Self::Replanned => "it was changed since this was planned",
            Self::TooLarge => "it is too large to rewrite safely",
            Self::Unsupported => "this file type cannot be tagged",
            Self::Unreadable => "its tags have a field that cannot be read",
            Self::Unsaved => "its layout cannot be rewritten",
            Self::OthersLost(what) => {
                return write!(f, "rewriting it would lose a tag it holds ({what})");
            }
            Self::SoundChanged => "rewriting it would change the sound",
            Self::Changes(what) => return write!(f, "rewriting it would change {what}"),
            Self::Damaged => "its tag is damaged and cannot be read to its end",
            Self::NotBack => "the new value did not read back",
        })
    }
}

impl From<std::io::Error> for FileError {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            ErrorKind::NotFound => Self::Missing,
            ErrorKind::AlreadyExists | ErrorKind::DirectoryNotEmpty => Self::Taken,
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => Self::ReadOnly,
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::Full,
            ErrorKind::TimedOut => Self::NoAnswer,
            _ => Self::Other(e.to_string()),
        }
    }
}

impl From<FileError> for String {
    fn from(e: FileError) -> Self {
        e.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_map_to_their_reasons() {
        let other = |kind| FileError::Other(std::io::Error::from(kind).to_string());
        for (kind, reason) in [
            (ErrorKind::NotFound, FileError::Missing),
            (ErrorKind::AlreadyExists, FileError::Taken),
            (ErrorKind::DirectoryNotEmpty, FileError::Taken),
            (ErrorKind::PermissionDenied, FileError::ReadOnly),
            (ErrorKind::ReadOnlyFilesystem, FileError::ReadOnly),
            (ErrorKind::StorageFull, FileError::Full),
            (ErrorKind::QuotaExceeded, FileError::Full),
            (ErrorKind::TimedOut, FileError::NoAnswer),
            (ErrorKind::Interrupted, other(ErrorKind::Interrupted)),
        ] {
            assert_eq!(
                FileError::from(std::io::Error::from(kind)),
                reason,
                "{kind:?}"
            );
        }
    }
}
