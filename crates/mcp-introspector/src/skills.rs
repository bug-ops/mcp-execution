//! The skills a server offers over the Skills extension (#784): their names and descriptions.
//!
//! Skill content is never fetched. What a server says of its skills is untrusted text, so it is
//! sanitized and bounded before it is kept, and a failure to list it never fails discovery.

use mcp_execution_core::redact_urls_in_text;
use mcp_execution_core::untrusted::{MAX_UNTRUSTED_FIELD_LEN, sanitize_untrusted_text};
use mcp_execution_core::{ServerConfig, ServerId};
use rmcp::RoleClient;
use rmcp::model::PaginatedRequestParams;
use rmcp::service::{RunningService, ServiceError};
use serde::Serialize;

use crate::{Discovery, WithHttpCauses};

/// Most skills kept of one server's listing.
const MAX_SKILLS: usize = 100;
/// Longest skill name kept, in characters.
const MAX_SKILL_NAME_LEN: usize = 64;
/// Longest skill description kept, in characters.
const MAX_SKILL_DESCRIPTION_LEN: usize = 1024;

/// One skill of a server's listing: its name and description, sanitized and bounded.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::SkillInfo;
///
/// let skill = SkillInfo::new("billing\u{202e}", "Issue invoices\u{1b}[31m");
/// assert!(!skill.name().contains('\u{202e}'));
/// assert!(!skill.description().contains('\u{1b}'));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkillInfo {
    name: String,
    description: String,
}

impl SkillInfo {
    /// Sanitizes what a server sent and cuts the name to 64 and the description to 1024
    /// characters.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_introspector::SkillInfo;
    ///
    /// let skill = SkillInfo::new(&"n".repeat(200), "Issue invoices");
    /// assert_eq!(skill.name().chars().count(), 64);
    /// ```
    #[must_use]
    pub fn new(name: &str, description: &str) -> Self {
        Self {
            name: sanitize_untrusted_text(name, MAX_SKILL_NAME_LEN),
            description: sanitize_untrusted_text(description, MAX_SKILL_DESCRIPTION_LEN),
        }
    }

    /// The skill's name.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_introspector::SkillInfo;
    ///
    /// assert_eq!(SkillInfo::new("billing", "Issue invoices").name(), "billing");
    /// ```
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The skill's description.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_introspector::SkillInfo;
    ///
    /// let skill = SkillInfo::new("billing", "Issue invoices");
    /// assert_eq!(skill.description(), "Issue invoices");
    /// ```
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }
}

/// What a server answered about its skills.
///
/// Serializes with a `status` field: `not_offered`, `listed` or `unavailable`.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::ServerSkills;
///
/// let json = serde_json::to_value(ServerSkills::NotOffered).unwrap();
/// assert_eq!(json, serde_json::json!({ "status": "not_offered" }));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ServerSkills {
    /// The server does not declare the Skills extension; nothing was asked.
    NotOffered,
    /// The listing the server gave.
    Listed {
        /// The skills, in the server's order.
        skills: Vec<SkillInfo>,
        /// Whether the server offered more than the 100 kept here.
        truncated: bool,
    },
    /// The server declares the extension, but the listing failed, was malformed or timed out.
    Unavailable {
        /// Why, sanitized and bounded; it may quote the server.
        reason: String,
    },
}

/// The result of [`Introspector::discover_with_skills`](crate::Introspector::discover_with_skills).
///
/// # Examples
///
/// ```no_run
/// use mcp_execution_core::{ServerConfig, ServerId};
/// use mcp_execution_introspector::{Introspector, ServerSkills};
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let config = ServerConfig::builder().command("server".to_string()).build()?;
/// let found = Introspector::new()
///     .discover_with_skills(ServerId::new("demo")?, &config)
///     .await?;
/// if let ServerSkills::Listed { skills, .. } = &found.skills {
///     println!("{} tools, {} skills", found.discovery.info.tools.len(), skills.len());
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SkillDiscovery {
    /// The tools and listing hints, as [`Introspector::discover`](crate::Introspector::discover)
    /// returns them.
    pub discovery: Discovery,
    /// What the server said about its skills.
    pub skills: ServerSkills,
}

/// Asks a connected server for its skills, bounded by `config`'s discover timeout.
///
/// A server that does not declare the extension is not asked.
pub async fn list_server_skills(
    server_id: &ServerId,
    config: &ServerConfig,
    client: &RunningService<RoleClient, ()>,
) -> ServerSkills {
    if !client
        .peer_info()
        .is_some_and(|info| info.capabilities.supports_skills())
    {
        return ServerSkills::NotOffered;
    }
    let timeout = config.discover_timeout();
    let reason = match tokio::time::timeout(timeout, list_pages(client)).await {
        Ok(Ok((skills, truncated))) => return ServerSkills::Listed { skills, truncated },
        Ok(Err(error)) => failure_reason(&WithHttpCauses::from(error)),
        Err(_elapsed) => format!(
            "the server did not list its skills within {} seconds",
            timeout.as_secs()
        ),
    };
    tracing::warn!(server = %server_id, %reason, "cannot list the server's skills");
    ServerSkills::Unavailable { reason }
}

/// Reads `skills/list` page by page until it ends, repeats its cursor or passes [`MAX_SKILLS`].
/// Returns the skills and whether some were left out.
async fn list_pages(
    client: &RunningService<RoleClient, ()>,
) -> Result<(Vec<SkillInfo>, bool), ServiceError> {
    let mut skills = Vec::new();
    let mut cursor = None;
    // Bounds pages that carry no skill; every other one counts toward MAX_SKILLS.
    for _ in 0..=MAX_SKILLS {
        let params = PaginatedRequestParams::default().with_cursor(cursor.clone());
        let page = client.list_skills(Some(params)).await?;
        let room = MAX_SKILLS - skills.len();
        let truncated = page.skills.len() > room;
        skills.extend(
            page.skills.iter().take(room).map(|skill| {
                SkillInfo::new(&skill.frontmatter.name, &skill.frontmatter.description)
            }),
        );
        if truncated {
            return Ok((skills, true));
        }
        if page.next_cursor.is_none() || page.next_cursor == cursor {
            return Ok((skills, false));
        }
        cursor = page.next_cursor;
    }
    Ok((skills, true))
}

/// `error` and its causes as one bounded line. The server chooses part of this text.
pub fn failure_reason(error: &(dyn std::error::Error + 'static)) -> String {
    let chain: Vec<String> = std::iter::successors(Some(error), |cause| cause.source())
        .map(ToString::to_string)
        .collect();
    // Capped last: a cut URL could lose the `@` that marks its userinfo.
    let line = redact_urls_in_text(&sanitize_untrusted_text(&chain.join(": "), usize::MAX));
    sanitize_untrusted_text(&line, MAX_UNTRUSTED_FIELD_LEN)
}

#[cfg(all(test, feature = "test-fixtures"))]
#[expect(clippy::unwrap_used, reason = "test code may panic on failure")]
mod tests {
    use super::*;
    use rmcp::model::{
        ErrorData as McpError, ListSkillsResult, ServerCapabilities,
        ServerConfig as ServerIdentity, Skill, SkillFrontmatter, SkillResources,
    };
    use rmcp::service::RequestContext;
    use rmcp::{RoleServer, ServerHandler, ServiceExt};

    /// Serves `per_page` skills on each of `pages` pages; with `repeat` every page carries the
    /// same cursor.
    #[derive(Clone, Copy)]
    struct Paged {
        pages: usize,
        per_page: usize,
        repeat: bool,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "rmcp's handler methods are async; this one answers without awaiting"
    )]
    impl ServerHandler for Paged {
        fn get_info(&self) -> ServerIdentity {
            ServerIdentity::new(
                ServerCapabilities::builder()
                    .enable_resources()
                    .enable_skills()
                    .build(),
            )
        }

        async fn list_skills(
            &self,
            request: Option<PaginatedRequestParams>,
            _context: RequestContext<RoleServer>,
        ) -> Result<ListSkillsResult, McpError> {
            let page: usize = request
                .and_then(|params| params.cursor)
                .and_then(|cursor| cursor.parse().ok())
                .unwrap_or(0);
            let skills = (0..self.per_page)
                .map(|index| {
                    let name = format!("s{page}-{index}");
                    Skill::new(
                        format!("skill://{name}/SKILL.md"),
                        SkillFrontmatter::new(name, "d"),
                        SkillResources::Dynamic,
                    )
                })
                .collect();
            let mut result = ListSkillsResult::with_all_items(skills);
            result.next_cursor = if self.repeat {
                Some("same".to_string())
            } else {
                (page + 1 < self.pages).then(|| (page + 1).to_string())
            };
            Ok(result)
        }
    }

    async fn listed(server: Paged) -> (usize, bool) {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            if let Ok(running) = server.serve(server_io).await {
                let _ = running.waiting().await;
            }
        });
        let client = ().serve(client_io).await.unwrap();
        let (skills, truncated) = list_pages(&client).await.unwrap();
        (skills.len(), truncated)
    }

    #[tokio::test]
    async fn listing_stops_at_the_bound_and_on_a_repeated_cursor() {
        for (pages, per_page, repeat, expected) in [
            (2, 50, false, (100, false)),
            (3, 50, false, (100, true)),
            (1, 101, false, (100, true)),
            (1, 1, true, (2, false)),
            (1_000, 0, false, (0, true)),
        ] {
            let server = Paged {
                pages,
                per_page,
                repeat,
            };
            assert_eq!(listed(server).await, expected, "{pages} x {per_page}");
        }
    }
}
