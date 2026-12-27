//! Skill generation for generated MCP TypeScript SDKs.
//!
//! This crate provides functionality to generate Claude Code skill files (SKILL.md)
//! from generated TypeScript files.
//!
//! # Architecture
//!
//! The skill generation flow:
//! 1. `parser` - Reads the `_meta.json` sidecar emitted by codegen
//! 2. `context` - Builds structured context from parsed tools
//! 3. `template` - Renders Handlebars template with context
//!
//! # Examples
//!
//! ```no_run
//! use mcp_execution_core::{ServerId, ServerSlug, ServersDir};
//! use mcp_execution_skill::{build_skill_context, scan_tools_directory};
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let slug = ServerSlug::new("github")?;
//! let server_dir = ServersDir::resolve(None)?.server(&ServerId::from(slug.clone()));
//! let result = scan_tools_directory(&server_dir).await?;
//! let context = build_skill_context(&slug, &result.tools, None, None, None);
//! # Ok(())
//! # }
//! ```
#![warn(missing_docs, missing_debug_implementations)]
#![forbid(unsafe_code)]

mod context;
mod inert;
mod output_path;
mod parser;
pub mod scripts;
mod stale;
mod template;
pub mod types;

pub use context::{build_skill_context, build_skill_context_in};
pub use inert::to_inert_skill_text;
pub use output_path::{OutputPathError, resolve_skill_output_path, skill_directory_name};
pub use parser::{
    MAX_FILE_SIZE, MAX_FRONTMATTER_SIZE, MAX_TOOL_FILES, ParsedParameter, ParsedToolFile,
    ScanError, ScanResult, SkillMetadataError, extract_skill_metadata, scan_tools_directory,
};
pub use stale::{StaleSkill, stale_skill};
pub use template::{
    CatalogInsertion, TemplateError, ensure_no_delimiter, render_skill_md, server_entry_example,
};
pub use types::{
    ClaudeDirText, ClaudeDirTextError, GenerateSkillParams, GenerateSkillResult,
    MAX_SERVER_ID_LENGTH, MAX_SKILL_DESCRIPTION_LENGTH, MAX_SKILL_NAME_LENGTH,
    MAX_USE_CASE_HINT_LENGTH, MAX_USE_CASE_HINTS, SaveSkillParams, SaveSkillResult, ServersDirText,
    ServersDirTextError, SkillCategory, SkillDescription, SkillDescriptionError,
    SkillDirectoryMismatch, SkillMetadata, SkillName, SkillNameError, SkillTool, ToolExample,
};

/// Compiles the README examples as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
