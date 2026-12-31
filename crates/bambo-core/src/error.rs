//! Shared error types across Bambo.Far crates.

use thiserror::Error;

/// Unified result alias for fallible core operations.
pub type BamboResult<T> = Result<T, BamboError>;

/// Top-level error categories for Bambo.Far.
#[derive(Debug, Error)]
pub enum BamboError {
    /// Invalid configuration value or file.
    #[error("configuration error: {0}")]
    Config(String),

    /// I/O error from filesystem or networking.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// Protocol framing or codec validation failure.
    #[error("protocol error: {0}")]
    Protocol(String),

    /// Storage integrity, checksum, or format failure.
    #[error("storage error: {0}")]
    Storage(String),

    /// Concurrency, scheduling, or queue-capacity failure.
    #[error("scheduler error: {0}")]
    Scheduler(String),

    /// Security check or permission rejection.
    #[error("security error: {0}")]
    Security(String),

    /// Requested resource was not found.
    #[error("not found: {0}")]
    NotFound(String),
}
