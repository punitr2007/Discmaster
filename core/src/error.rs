use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Stream(#[from] std::io::Error),
    #[error("{0}")]
    Parse(String),
    #[error("{0} was not found. Install it, or place it next to the DiscMaster program.")]
    ToolMissing(&'static str),
    #[error("{tool} failed:\n{stderr_tail}")]
    ToolFailed { tool: String, stderr_tail: String },
    #[error("Cancelled.")]
    Cancelled,
    #[error("This DVD is copy-protected (CSS). DiscMaster cannot rip it.")]
    EncryptedDvd,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Attach the path to an I/O error so users see which file failed.
pub(crate) trait IoAt<T> {
    fn at(self, path: &Path) -> Result<T>;
}

impl<T> IoAt<T> for std::io::Result<T> {
    fn at(self, path: &Path) -> Result<T> {
        self.map_err(|source| Error::Io { path: path.to_path_buf(), source })
    }
}
