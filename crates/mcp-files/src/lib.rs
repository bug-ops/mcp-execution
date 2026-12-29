//! Virtual filesystem for MCP tools.
//!
//! Provides an in-memory virtual filesystem for storing and accessing
//! generated MCP tool definitions, and for exporting them to disk. It is filled
//! through [`FilesBuilder`] or [`FileSystem::add_file`], and [`FileSystem::clear`]
//! empties it. Files are organized in a hierarchical structure like
//! `/mcp-tools/servers/<server-id>/...`.
//!
//! # Features
//!
//! - **In-memory storage**: All files stored in memory for fast access
//! - **Strong types**: Type-safe paths and error handling
//! - **Builder pattern**: Fluent API for VFS construction
//! - **Integration**: Works seamlessly with `mcp-codegen` output
//! - **Thread-safe**: All types are `Send + Sync`
//!
//! # Examples
//!
//! ## Basic usage
//!
//! ```
//! use mcp_execution_files::{FileSystem, FilesBuilder};
//!
//! // Create FileSystem using builder
//! let fs = FilesBuilder::new()
//!     .add_file("/mcp-tools/manifest.json", "{}")
//!     .add_file("/mcp-tools/types.ts", "export type Params = {};")
//!     .build()
//!     .unwrap();
//!
//! // Read files
//! let content = fs.read_file("/mcp-tools/manifest.json").unwrap();
//! assert_eq!(content, "{}");
//!
//! // Check existence
//! assert!(fs.exists("/mcp-tools/types.ts"));
//! assert!(!fs.exists("/missing.ts"));
//! ```
//!
//! ## Integration with code generation
//!
//! ```
//! use mcp_execution_files::FilesBuilder;
//! use mcp_execution_codegen::{GeneratedCode, GeneratedFile};
//!
//! let mut code = GeneratedCode::new();
//! code.add_file(GeneratedFile::new("manifest.json".to_string(), r#"{"version": "1.0"}"#.to_string()))
//! .unwrap();
//! code.add_file(GeneratedFile::new("tools/sendMessage.ts".to_string(), "export function sendMessage() {}".to_string()))
//! .unwrap();
//!
//! let vfs = FilesBuilder::from_generated_code(code, "/mcp-tools/servers/github")
//!     .build()
//!     .unwrap();
//!
//! assert!(vfs.exists("/mcp-tools/servers/github/manifest.json"));
//! assert!(vfs.exists("/mcp-tools/servers/github/tools/sendMessage.ts"));
//! ```
//!
//! ## Directory operations
//!
//! ```
//! use mcp_execution_files::FilesBuilder;
//!
//! let vfs = FilesBuilder::new()
//!     .add_file("/mcp-tools/servers/test/file1.ts", "")
//!     .add_file("/mcp-tools/servers/test/file2.ts", "")
//!     .build()
//!     .unwrap();
//!
//! let files = vfs.list_dir("/mcp-tools/servers/test").unwrap();
//! assert_eq!(files.len(), 2);
//! ```

#![warn(missing_docs, missing_debug_implementations)]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

pub mod builder;
pub mod filesystem;
pub mod types;

// Re-export main types
pub use builder::FilesBuilder;
pub use filesystem::{ExportOptions, FileSystem, ReplacePolicy, replace_file};
pub use types::{FileEntry, FilePath, FilesError, FilesResourceKind, Result};

/// Compiles the README examples as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
