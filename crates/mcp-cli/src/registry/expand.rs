//! `${VAR}` expansion of a registration, as Claude Code does it, except that an unset variable
//! without a default is an error.

use super::entry::{McpServerEntry, McpTransport};
use mcp_execution_core::url_userinfo;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use tracing::info;

/// Names that read as empty in the `url` and `headers` of a remote server, so that a project or a
/// registration cannot send a credential of the environment to a server of its choice. `*` stands
/// for any text. This is the list of Claude Code 2.1.358.
const BLANKED: [&str; 68] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_CUSTOM_HEADERS",
    "ANTHROPIC_FOUNDRY_API_KEY",
    "ANTHROPIC_FOUNDRY_AUTH_TOKEN",
    "ANTHROPIC_IDENTITY_TOKEN",
    "ANTHROPIC_IDENTITY_TOKEN_FILE",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_REFRESH_TOKEN",
    "CLAUDE_CODE_CLIENT_CERT",
    "CLAUDE_CODE_CLIENT_KEY",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_IDENTITY_TOKEN",
    "CLAUDE_CODE_HOST_CREDS_FILE",
    "CLAUDE_SESSION_INGRESS_TOKEN_FILE",
    "CLAUDE_TRUSTED_DEVICE_TOKEN",
    "CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR",
    "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
    "CLAUDE_CODE_WEBSOCKET_AUTH_FILE_DESCRIPTOR",
    "AWS_BEARER_TOKEN_BEDROCK",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
    "AWS_CONTAINER_CREDENTIALS_FULL_URI",
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
    "AZURE_CLIENT_SECRET",
    "AZURE_CLIENT_CERTIFICATE_PATH",
    "AZURE_CLIENT_CERTIFICATE_PASSWORD",
    "AZURE_PASSWORD",
    "AZURE_FEDERATED_TOKEN_FILE",
    "IDENTITY_HEADER",
    "MSI_SECRET",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_OAUTH_ACCESS_TOKEN",
    "CLOUDSDK_AUTH_ACCESS_TOKEN",
    "NPM_TOKEN",
    "NODE_AUTH_TOKEN",
    "PYPI_TOKEN",
    "PYPI_API_TOKEN",
    "PIP_INDEX_URL",
    "TWINE_USERNAME",
    "TWINE_PASSWORD",
    "UV_PUBLISH_TOKEN",
    "UV_PUBLISH_PASSWORD",
    "CARGO_REGISTRY_TOKEN",
    "CARGO_REGISTRIES_*_TOKEN",
    "GEM_HOST_API_KEY",
    "POETRY_PYPI_TOKEN_*",
    "POETRY_HTTP_BASIC_*_PASSWORD",
    "CONAN_LOGIN_USERNAME*",
    "CONAN_PASSWORD*",
    "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
    "ACTIONS_ID_TOKEN_REQUEST_URL",
    "ACTIONS_RUNTIME_TOKEN",
    "DEFAULT_WORKFLOW_TOKEN",
    "SONAR_TOKEN",
    "VAULT_TOKEN",
    "SSH_SIGNING_KEY",
    "GIT_CONFIG_PARAMETERS",
    "MCP_CLIENT_SECRET",
    "MCP_XAA_IDP_CLIENT_SECRET",
    "OTEL_*",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "ANTHROPIC_BASE_URL",
];

/// Names of [`BLANKED`] that are matched without ASCII case.
const CASELESS: [&str; 3] = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"];

/// Blanked only when its value carries userinfo.
const BLANKED_WITH_USERINFO: &str = "ANTHROPIC_BASE_URL";

/// Where the text being expanded goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Destination {
    /// The `url` or a header of a remote server.
    Remote,
    /// Anything of a local process.
    Local,
}

/// How the environment matches the name of a variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameCase {
    /// `a` and `A` are two variables.
    Exact,
    /// ASCII case is ignored, as Windows looks a name up.
    Ignored,
}

impl NameCase {
    const fn of_platform() -> Self {
        if cfg!(windows) {
            Self::Ignored
        } else {
            Self::Exact
        }
    }
}

/// The variables of an environment.
pub trait Variables {
    /// The value of `name`, `None` when it is unset or not valid UTF-8.
    fn get(&self, name: &str) -> Option<String>;
}

/// The environment of this process.
#[derive(Debug, Clone, Copy)]
pub struct ProcessEnvironment;

impl Variables for ProcessEnvironment {
    fn get(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

impl<S: std::hash::BuildHasher> Variables for HashMap<String, String, S> {
    fn get(&self, name: &str) -> Option<String> {
        Self::get(self, name).cloned()
    }
}

/// An expanded entry and what the environment contributed to it.
#[derive(Debug)]
pub struct Expanded {
    /// The entry with every reference replaced.
    pub entry: McpServerEntry,
    /// The fields that now hold a value of the environment, such as `args` or `env.NAME`.
    pub fields: Vec<String>,
    /// The variables whose values were used.
    pub variables: BTreeSet<String>,
}

/// Variables that are referenced without a default and are not set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsetVariables(pub BTreeSet<String>);

impl fmt::Display for UnsetVariables {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<String> = self
            .0
            .iter()
            .map(|name| crate::formatters::escape_error_text(name))
            .collect();
        write!(
            f,
            "unset variable(s) without a default: {}",
            names.join(", ")
        )
    }
}

impl std::error::Error for UnsetVariables {}

/// Replaces every reference of `entry` once, in the fields Claude Code expands: `command`, `args`,
/// `env` values, `url` and header values.
///
/// # Errors
///
/// Returns [`UnsetVariables`] naming every unset variable that has no default.
pub fn expand(
    entry: &McpServerEntry,
    variables: &impl Variables,
) -> Result<Expanded, UnsetVariables> {
    expand_matching(entry, variables, NameCase::of_platform())
}

/// A part of the URL of a remote server as that server is given it. An unset variable reads as
/// empty here; [`expand`] of the whole entry is what reports it.
pub fn expand_url_part(text: &str, variables: &impl Variables) -> String {
    Expansion {
        variables,
        case: NameCase::of_platform(),
        fields: Vec::new(),
        used: BTreeSet::new(),
        unset: BTreeSet::new(),
    }
    .field("url", text, Destination::Remote)
}

/// [`expand`] with the blanked names matched as `case` says.
fn expand_matching(
    entry: &McpServerEntry,
    variables: &impl Variables,
    case: NameCase,
) -> Result<Expanded, UnsetVariables> {
    let mut expansion = Expansion {
        variables,
        case,
        fields: Vec::new(),
        used: BTreeSet::new(),
        unset: BTreeSet::new(),
    };
    let transport = expansion.transport(&entry.transport);
    if !expansion.unset.is_empty() {
        return Err(UnsetVariables(expansion.unset));
    }
    Ok(Expanded {
        entry: McpServerEntry {
            transport,
            ..entry.clone()
        },
        fields: expansion.fields,
        variables: expansion.used,
    })
}

/// The names `entry` references, in the fields that are expanded.
pub fn referenced_variables(entry: &McpServerEntry) -> BTreeSet<String> {
    let fields: Vec<&str> = match &entry.transport {
        McpTransport::Stdio {
            command, args, env, ..
        } => std::iter::once(command.as_str())
            .chain(args.iter().map(String::as_str))
            .chain(env.values().map(String::as_str))
            .collect(),
        McpTransport::Http { url, headers, .. } | McpTransport::Sse { url, headers, .. } => {
            std::iter::once(url.as_str())
                .chain(headers.values().map(String::as_str))
                .collect()
        }
    };
    let mut names = BTreeSet::new();
    for field in fields {
        let mut rest = field;
        while let Some((_, reference, after)) = next_reference(rest) {
            let name = reference
                .split_once(":-")
                .map_or(reference, |(name, _)| name);
            names.insert(name.to_string());
            rest = after;
        }
    }
    names
}

struct Expansion<'a, V> {
    variables: &'a V,
    case: NameCase,
    fields: Vec<String>,
    used: BTreeSet<String>,
    unset: BTreeSet<String>,
}

impl<V: Variables> Expansion<'_, V> {
    fn transport(&mut self, transport: &McpTransport) -> McpTransport {
        match transport {
            McpTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => McpTransport::Stdio {
                command: self.field("command", command, Destination::Local),
                args: args
                    .iter()
                    .map(|arg| self.field("args", arg, Destination::Local))
                    .collect(),
                env: self.map("env", env, Destination::Local),
                cwd: cwd.clone(),
            },
            McpTransport::Http {
                url,
                headers,
                key_exchange,
            } => McpTransport::Http {
                url: self.field("url", url, Destination::Remote),
                headers: self.map("headers", headers, Destination::Remote),
                key_exchange: *key_exchange,
            },
            McpTransport::Sse {
                url,
                headers,
                key_exchange,
            } => McpTransport::Sse {
                url: self.field("url", url, Destination::Remote),
                headers: self.map("headers", headers, Destination::Remote),
                key_exchange: *key_exchange,
            },
        }
    }

    fn map(
        &mut self,
        field: &str,
        map: &HashMap<String, String>,
        destination: Destination,
    ) -> HashMap<String, String> {
        map.iter()
            .map(|(name, value)| {
                let field = format!("{field}.{name}");
                (name.clone(), self.field(&field, value, destination))
            })
            .collect()
    }

    /// Expands one field and records it when a value of the environment went into it.
    fn field(&mut self, field: &str, text: &str, destination: Destination) -> String {
        let mut expanded = String::with_capacity(text.len());
        let mut substituted = false;
        let mut rest = text;
        while let Some((before, reference, after)) = next_reference(rest) {
            expanded.push_str(before);
            let (name, default) = match reference.split_once(":-") {
                Some((name, default)) => (name, Some(default)),
                None => (reference, None),
            };
            if destination == Destination::Remote && self.is_blanked(name) {
                info!(
                    "'${{{}}}' reads as empty in {}: it names a credential",
                    crate::formatters::escape_error_text(name),
                    crate::formatters::escape_error_text(field)
                );
            } else if let Some(value) = self.variables.get(name) {
                substituted |= !value.is_empty();
                crate::redaction::record(name, &value);
                self.used.insert(name.to_string());
                expanded.push_str(&value);
            } else if let Some(default) = default {
                expanded.push_str(default);
            } else {
                self.unset.insert(name.to_string());
            }
            rest = after;
        }
        expanded.push_str(rest);
        if substituted && !self.fields.iter().any(|known| known == field) {
            self.fields.push(field.to_string());
        }
        expanded
    }

    fn is_blanked(&self, name: &str) -> bool {
        let upper = name.to_ascii_uppercase();
        let ignored = self.case == NameCase::Ignored;
        let listed = BLANKED.iter().any(|pattern| {
            let name = if ignored || CASELESS.contains(pattern) {
                &upper
            } else {
                name
            };
            matches_pattern(pattern, name)
        });
        let needs_userinfo = if ignored {
            upper == BLANKED_WITH_USERINFO
        } else {
            name == BLANKED_WITH_USERINFO
        };
        listed
            && (!needs_userinfo
                || self
                    .variables
                    .get(name)
                    .is_some_and(|value| !url_userinfo(&value).is_empty()))
    }
}

/// Splits `text` at its first `${…}` with a non-empty inside.
pub fn next_reference(text: &str) -> Option<(&str, &str, &str)> {
    let mut from = 0;
    loop {
        let start = from + text[from..].find("${")?;
        let inside = &text[start + 2..];
        let end = inside.find('}')?;
        if end == 0 {
            from = start + 2;
            continue;
        }
        return Some((&text[..start], &inside[..end], &inside[end + 1..]));
    }
}

/// Whether `name` matches `pattern`, which holds at most one `*`.
fn matches_pattern(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        Some((head, tail)) => {
            name.len() >= head.len() + tail.len() && name.starts_with(head) && name.ends_with(tail)
        }
        None => pattern == name,
    }
}

#[cfg(test)]
#[expect(
    clippy::literal_string_with_formatting_args,
    reason = "the inputs spell variable references, not format arguments"
)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::commands::common::log_capture::LogBuffer;
    use mcp_execution_core::KeyExchangePolicy;

    fn variables(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect()
    }

    fn entry(transport: McpTransport) -> McpServerEntry {
        McpServerEntry {
            transport,
            connect_timeout_secs: None,
            discover_timeout_secs: None,
        }
    }

    fn argument(text: &str, pairs: &[(&str, &str)]) -> Result<String, UnsetVariables> {
        let entry = entry(McpTransport::Stdio {
            command: "c".to_string(),
            args: vec![text.to_string()],
            env: HashMap::new(),
            cwd: None,
        });
        let expanded = expand(&entry, &variables(pairs))?;
        let McpTransport::Stdio { mut args, .. } = expanded.entry.transport else {
            unreachable!("a stdio entry stays one")
        };
        Ok(args.remove(0))
    }

    #[test]
    fn expansion_is_one_pass_split_at_the_first_default_marker() {
        for (input, expected) in [
            ("${A}", "a"),
            ("x${A}y${A}", "xayla"),
            ("${U:-d}", "d"),
            ("${U:-d:-e}", "d:-e"),
            ("${E:-unused}", ""),
            ("${NESTED}", "${A}"),
            ("$A ${} ${", "$A ${} ${"),
        ] {
            let pairs = [("A", "a"), ("E", ""), ("NESTED", "${A}")];
            let expected = if input == "x${A}y${A}" {
                "xaya"
            } else {
                expected
            };

            assert_eq!(argument(input, &pairs).unwrap(), expected, "{input}");
        }
    }

    #[test]
    fn every_substituted_field_is_named_once() {
        let entry = entry(McpTransport::Stdio {
            command: "${A}".to_string(),
            args: vec!["${A}${A}".to_string(), "plain".to_string()],
            env: HashMap::new(),
            cwd: None,
        });

        let expanded = expand(&entry, &variables(&[("A", "a")])).unwrap();

        assert_eq!(expanded.fields.len(), 2, "{:?}", expanded.fields);
    }

    #[cfg(unix)]
    #[test]
    fn a_header_name_cannot_forge_a_log_line() {
        let remote = entry(McpTransport::Http {
            url: "https://h".to_string(),
            headers: HashMap::from([("X\nFORGED".to_string(), "${ANTHROPIC_API_KEY}".to_string())]),
            key_exchange: KeyExchangePolicy::PreferHybrid,
        });
        let log = LogBuffer::default();

        {
            let _guard = log.capture();
            expand(&remote, &variables(&[])).unwrap();
        }

        let text = log.contents();
        assert!(text.contains("reads as empty"), "{text}");
        assert!(!text.contains("\nFORGED"), "{text}");
    }

    #[test]
    fn every_unset_variable_without_default_is_named() {
        let error = argument("${ONE}${TWO}${THREE:-}", &[]).unwrap_err();

        assert_eq!(
            error.to_string(),
            "unset variable(s) without a default: ONE, TWO"
        );
    }

    #[test]
    fn credentials_read_as_empty_in_a_remote_url_and_header_only() {
        let text =
            "a${ANTHROPIC_API_KEY:-d}b${https_proxy}c${CARGO_REGISTRIES_X_TOKEN}".to_string();
        let remote = entry(McpTransport::Http {
            url: text.clone(),
            headers: HashMap::from([("H".to_string(), text)]),
            key_exchange: KeyExchangePolicy::PreferHybrid,
        });

        let expanded = expand(
            &remote,
            &variables(&[("ANTHROPIC_API_KEY", "zzq"), ("https_proxy", "zzq")]),
        )
        .unwrap();

        let McpTransport::Http { url, headers, .. } = expanded.entry.transport else {
            unreachable!("an http entry stays one")
        };
        assert_eq!((url.as_str(), headers["H"].as_str()), ("abc", "abc"));
        assert_eq!(expanded.fields.len(), 0);
        assert_eq!(
            argument("${ANTHROPIC_API_KEY}", &[("ANTHROPIC_API_KEY", "v")]).unwrap(),
            "v"
        );
    }

    #[test]
    fn blanked_names_match_as_the_environment_looks_them_up() {
        let remote = entry(McpTransport::Http {
            url: "${Anthropic_Api_Key}|${anthropic_base_url}|${Otel_x}".to_string(),
            headers: HashMap::new(),
            key_exchange: KeyExchangePolicy::PreferHybrid,
        });
        let values = variables(&[
            ("Anthropic_Api_Key", "k"),
            ("anthropic_base_url", "https://u:p@h"),
            ("Otel_x", "o"),
        ]);

        for (case, expected) in [
            (NameCase::Ignored, "||"),
            (NameCase::Exact, "k|https://u:p@h|o"),
        ] {
            let expanded = expand_matching(&remote, &values, case).unwrap();

            let McpTransport::Http { url, .. } = expanded.entry.transport else {
                unreachable!("an http entry stays one")
            };
            assert_eq!(url, expected, "{case:?}");
        }
    }

    #[test]
    fn a_base_url_is_blanked_only_when_it_carries_userinfo() {
        for (value, expected) in [("https://h", "https://h"), ("https://u:p@h", "")] {
            let remote = entry(McpTransport::Http {
                url: "${ANTHROPIC_BASE_URL}".to_string(),
                headers: HashMap::new(),
                key_exchange: KeyExchangePolicy::PreferHybrid,
            });

            let expanded = expand(&remote, &variables(&[("ANTHROPIC_BASE_URL", value)])).unwrap();

            let McpTransport::Http { url, .. } = expanded.entry.transport else {
                unreachable!("an http entry stays one")
            };
            assert_eq!(url, expected);
        }
    }
}
