//! Core types, traits, and errors for MCP Code Execution.
//!
//! This crate provides the foundational types and abstractions used across
//! all other crates in the MCP execution workspace.
//!
//! # Architecture
//!
//! The core consists of:
//! - Strong domain types (`ServerId`, `ToolName`)
//! - Error hierarchy with contextual information
//! - Server configuration with security validation
//! - Command validation utilities
//!
//! # Examples
//!
//! ```
//! use mcp_execution_core::{ServerConfig, ServerId};
//!
//! // Create a server configuration
//! let config = ServerConfig::builder()
//!     .command("docker".to_string())
//!     .arg("run".to_string())
//!     .env("LOG_LEVEL".to_string(), "debug".to_string())
//!     .build()
//!     .unwrap();
//!
//! // Server ID
//! let server_id = ServerId::new("github").unwrap();
//! ```

#![warn(missing_docs, missing_debug_implementations)]
#![forbid(unsafe_code)]

mod bounded_read;
mod category;
mod command;
mod confinement;
mod error;
mod hex;
mod home;
mod masking;
mod path;
mod redact;
mod server_config;
mod types;
mod wording;

pub mod annotations;
pub mod cli;
pub mod helper_protocol;
pub mod metadata;
pub mod provenance;
#[doc(hidden)]
pub mod state_dir;
pub mod untrusted;

#[doc(hidden)]
pub use bounded_read::{BoundedBytes, read_bounded};

#[doc(hidden)]
pub use wording::counted;

#[doc(hidden)]
pub use category::{UNCATEGORIZED, compare_categories};

#[doc(hidden)]
pub use hex::lower_hex;

#[doc(hidden)]
pub use masking::{argument_credentials, env_credentials, url_credentials, url_userinfo};

// Re-export error types
pub use error::{Error, ResourceKind, Result, SignInReason};

// Re-export domain types
pub use types::{
    MAX_SERVER_ID_LENGTH, ServerId, ServerIdError, ServerIdSlugError, ServerSlug, ToolName,
    ToolNameError,
};

// Re-export server configuration types
pub use server_config::{KeyExchangePolicy, ServerConfig, ServerConfigBuilder, Transport};

// Re-export command validation
pub use command::{
    MAX_ARG_COUNT, MAX_ARG_LEN, MAX_ENV_COUNT, MAX_ENV_VALUE_LEN, MAX_HEADER_COUNT,
    MAX_HEADER_VALUE_LEN, MAX_URL_LEN, validate_server_config, validate_url_scheme,
};

// Re-export home-directory resolution
pub use home::{ClaudeDir, HomeDir, HomeDirError, ServersDir, SkillsDir, expand_home};

// Re-export path helpers shared by confinement checks
pub use path::{
    contains_parent_dir, first_disallowed_identifier_char, sanitize_path_for_error,
    validate_path_segment,
};

#[doc(hidden)]
pub use path::is_reserved_device_name;

// Re-export the shared path-confinement walk
pub use confinement::{
    ConfinementError, ConfinementTarget, DirTarget, EntryKind, EntryName, FileTarget, HeldDir,
    InvalidEntryName, RegularFileError, open_confined_write, open_regular_file,
    resolve_confined_dir, resolve_confined_existing, resolve_confined_file, resolve_confined_path,
    resolve_confined_segment, write_confined_file,
};

// Re-export Debug-redaction helpers shared by secret-shaped fields
pub use redact::{
    REDACTED_PLACEHOLDER, RedactedItems, RedactedMapValues, RedactedUrl, redact_urls_in_text,
};

/// Compiles the README examples as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
