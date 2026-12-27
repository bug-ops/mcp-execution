//! MCP server library for TypeScript SDK generation.
//!
//! This crate provides an MCP server that helps generate a typed TypeScript
//! SDK for other MCP servers. It leverages Claude's natural
//! language understanding for tool categorization - no separate LLM API needed.
//!
//! # Architecture
//!
//! Besides its tools the server offers one skill, `generate-tool-sdk`, over the Skills extension
//! (`skills/list`, `skills/get` and `resources/read`), which describes how to use them.
//!
//! The server implements five tools:
//!
//! 1. **`introspect_server`** - Connect to a target MCP server and discover its tools
//! 2. **`save_categorized_tools`** - Generate TypeScript files with Claude's categorization
//! 3. **`list_generated_servers`** - List all servers with generated files
//! 4. **`generate_skill`** - Return the context Claude needs to write a `SKILL.md`
//! 5. **`save_skill`** - Validate and save that `SKILL.md`
//!
//! # Workflow
//!
//! 1. User asks Claude to generate a TypeScript SDK for an MCP server
//! 2. Claude calls `introspect_server` to discover tools
//! 3. Claude analyzes tool metadata and assigns categories, keywords, descriptions
//! 4. Claude calls `save_categorized_tools` with categorization
//! 5. Server generates TypeScript files with discovery headers
//! 6. Optionally, Claude calls `generate_skill`, writes the skill and calls `save_skill`
//!
//! # Examples
//!
//! ```no_run
//! use mcp_execution_server::service::GeneratorService;
//! use rmcp::transport::stdio;
//! use rmcp::ServiceExt;
//!
//! # async fn example() -> anyhow::Result<()> {
//! // Create and run the service
//! let service = GeneratorService::new().serve(stdio()).await?;
//! service.waiting().await?;
//! # Ok(())
//! # }
//! ```
//!
//! # State Management
//!
//! The server maintains temporary session state between `introspect_server` and
//! `save_categorized_tools` calls. Sessions expire after 30 minutes and are
//! cleaned up lazily.
//!
//! # Key Benefits
//!
//! - **No LLM API**: Claude (the conversation LLM) does categorization
//! - **Human-in-the-loop**: User can review and adjust categories
//! - **Typed SDK**: one TypeScript file per tool, a type-only catalog and a runtime bridge
//! - **Type-safe**: Full TypeScript types from MCP schemas
//! - **Discoverable**: grep-friendly headers for tool discovery
#![warn(missing_docs, missing_debug_implementations)]

#[doc(hidden)]
pub mod clock;
mod output_dir;
mod served_skill;
pub mod service;
#[doc(hidden)]
pub mod state;
pub mod types;

#[doc(hidden)]
pub use clock::{Clock, SystemClock};
#[doc(hidden)]
pub use output_dir::{OutputDirError, relative_subpath, resolve_output_dir};
pub use service::GeneratorService;
#[doc(hidden)]
pub use state::StateManager;
pub use types::{
    CategorizedTool, GeneratedServerInfo, IntrospectServerParams, IntrospectServerResult,
    IntrospectedToolSummary, ListGeneratedServersParams, ListGeneratedServersResult,
    PendingGeneration, SaveCategorizedToolsParams, SaveCategorizedToolsResult,
};

// Re-export skill types from mcp-skill crate
pub use mcp_execution_skill::{
    GenerateSkillParams, GenerateSkillResult, SaveSkillParams, SaveSkillResult, SkillCategory,
    SkillDescription, SkillDescriptionError, SkillMetadata, SkillTool, ToolExample,
};

/// Compiles the README examples as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
