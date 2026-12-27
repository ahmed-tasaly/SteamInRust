//! Steam content downloader.
//!
//! - [`cdn`]: content servers, ranked by measured speed, with failover.
//! - [`manifest`]: depot manifests (file lists with chunk maps).
//! - [`chunk`]: decrypt + decompress chunks (VZip/LZMA, VZstd, zip).
//! - [`install`]: install/update a set of depots into a folder.
//! - [`patch`]: writing an update's changes into the installed files.
//!
//! Getting depot keys, manifest request codes and the server list needs a
//! logged-in CM connection; that orchestration lives in the `client` crate.

pub mod cdn;
pub mod chunk;
pub mod crypto;
pub mod install;
pub mod manifest;
pub mod patch;
pub mod resume;

pub use cdn::{Cdn, Server};
pub use install::{DepotJob, Phase, Progress, Report, install, update};
pub use manifest::Manifest;
pub use patch::Patching;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("download failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("disk error: {0}")]
    Io(#[from] std::io::Error),
    #[error("bad data: {0}")]
    Format(String),
    #[error("bad manifest: {0}")]
    Decode(#[from] prost::DecodeError),
    #[error("decryption failed: {0}")]
    Crypto(String),
    /// Bytes missing on the drive.
    #[error("Not enough disk space: needs {} MB more", .0.div_ceil(1_048_576))]
    NoSpace(u64),
    #[error("no content servers available")]
    NoServers,
    #[error("cancelled")]
    Cancelled,
    /// Set aside for another download; what's on disk is kept.
    #[error("stopped")]
    Stopped,
}

pub type Result<T> = std::result::Result<T, Error>;
