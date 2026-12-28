//! Typed error definitions for `oms-tui-apps` (RFC-0002 `CS-32`).

use std::io;

use oms_contracts::ContractError;
use oms_sdk::SdkError;
use thiserror::Error;

/// Errors returned by auxiliary TUI app operations, trait data sources, and exporters.
#[derive(Debug, Error)]
pub enum TuiAppError {
    /// An injected data source (git, process monitor, log history, AI stage hook) failed.
    #[error("data source error: {0}")]
    DataSource(String),

    /// An input or rendered artifact exceeded its configured memory or count bound (`CS-37`).
    #[error("{resource} exceeds limit ({actual} > {limit})")]
    CapacityExceeded {
        /// Human-readable name of the bounded resource.
        resource: &'static str,
        /// Observed size or count.
        actual: usize,
        /// Enforced maximum bound.
        limit: usize,
    },

    /// A caller or external feed supplied invalid or malformed input.
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// An action or payload was rejected fail-closed (`CS-34`).
    #[error("action rejected: {0}")]
    Rejected(String),

    /// A filesystem or terminal I/O operation failed.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    /// A contract validation or identifier overflow error occurred.
    #[error("contract error: {0}")]
    Contract(#[from] ContractError),

    /// An OMS SDK error occurred.
    #[error("SDK error: {0}")]
    Sdk(#[from] SdkError),
}
