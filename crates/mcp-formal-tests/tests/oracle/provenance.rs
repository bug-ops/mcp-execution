//! PROV-001 to PROV-003: digest and fingerprint preimages, compared through SHA-256.

use mcp_execution_core::annotations::{AnnotationTitle, Hint, ToolAnnotations};
use mcp_execution_core::provenance::{
    ConfigFingerprint, DefinitionFingerprint, ToolDigest, ToolDigestEntry, ToolEntryDigest,
};
use mcp_execution_core::{ServerConfig, argument_credentials, env_credentials, url_credentials};
use proptest::prelude::*;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::ops::Range;

use super::{Oracle, check, hex, sha256_of};

#[derive(Debug, Clone)]
struct Tool {
    name: String,
    description: String,
    input: Value,
    output: Option<Value>,
    /// Title and the four hints as the oracle numbers them.
    annotations: Option<(Option<String>, [u8; 4])>,
}

fn tagged(value: &Value) -> Value {
    match value {
        Value::Null => json!(["null"]),
        Value::Bool(b) => json!(["bool", b]),
        Value::Number(n) => json!(["num", hex(n.to_string())]),
        Value::String(s) => json!(["str", hex(s)]),
        Value::Array(items) => json!(["arr", items.iter().map(tagged).collect::<Vec<_>>()]),
        Value::Object(members) => json!([
            "obj",
            members
                .iter()
                .map(|(key, value)| json!([hex(key), tagged(value)]))
                .collect::<Vec<_>>()
        ]),
    }
}

impl Tool {
    fn to_oracle(&self) -> Value {
        json!({
            "name": hex(&self.name),
            "description": hex(&self.description),
            "input": tagged(&self.input),
            "output": self.output.as_ref().map(tagged),
            "annotations": self.annotations.as_ref().map(|(title, hints)| json!({
                "title": title.as_ref().map(hex),
                "hints": hints,
            })),
        })
    }

    fn annotations(&self) -> Option<ToolAnnotations> {
        let (title, hints) = self.annotations.as_ref()?;
        let hint = |n: u8| match n {
            0 => Hint::NotStated,
            1 => Hint::StatedFalse,
            _ => Hint::StatedTrue,
        };
        let mut annotations = ToolAnnotations::not_stated();
        annotations.title = title.as_deref().and_then(AnnotationTitle::new);
        [
            annotations.read_only,
            annotations.destructive,
            annotations.idempotent,
            annotations.open_world,
        ] = hints.map(hint);
        Some(annotations)
    }

    fn entry<'a>(&'a self, annotations: Option<&'a ToolAnnotations>) -> ToolDigestEntry<'a> {
        let mut entry = ToolDigestEntry::new(&self.name, &self.description, &self.input);
        entry.output_schema = self.output.as_ref();
        entry.annotations = annotations;
        entry
    }

    fn entry_digest(&self) -> ToolEntryDigest {
        let annotations = self.annotations();
        ToolEntryDigest::compute(&self.entry(annotations.as_ref()))
    }
}

fn text() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => "[a-c]{0,3}",
        2 => any::<String>(),
        // Lengths on both sides of one byte of the length prefix.
        1 => "x{254,258}",
    ]
}

fn number() -> impl Strategy<Value = Value> {
    prop_oneof![
        any::<i64>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        any::<f64>()
            .prop_filter("finite", |f| f.is_finite())
            .prop_map(Value::from),
        prop::sample::select(vec![0.0, -0.0, 1.0, 1e300, 5e-324]).prop_map(Value::from),
    ]
}

fn value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        number(),
        text().prop_map(Value::from),
    ];
    leaf.prop_recursive(4, 40, 5, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(Value::from),
            prop::collection::vec((text(), inner), 0..5)
                .prop_map(|members| Value::Object(members.into_iter().collect::<Map<_, _>>())),
        ]
    })
}

fn tool() -> impl Strategy<Value = Tool> {
    let hints = prop::array::uniform4(0_u8..3);
    (
        text(),
        text(),
        value(),
        prop::option::of(value()),
        prop::option::of((prop::option::of("[a-z]{1,6}"), hints)),
    )
        .prop_map(|(name, description, input, output, annotations)| Tool {
            name,
            description,
            input,
            output,
            annotations,
        })
}

fn entry_agrees(oracle: &Oracle, tool: &Tool) -> Result<(), TestCaseError> {
    let preimage = oracle.call("tool_entry_preimage", &tool.to_oracle());
    let code = tool.entry_digest();
    prop_assert_eq!(code.as_str(), sha256_of(&preimage), "{:?}", tool);
    Ok(())
}

#[test]
#[ignore = "needs the Lean oracle"]
fn preimage_value_agrees() {
    let oracle = Oracle::start();
    check(&value(), |input| {
        let tool = Tool {
            name: String::new(),
            description: String::new(),
            input,
            output: None,
            annotations: None,
        };
        // The entry preimage embeds the value's encoding right before the two absence bytes.
        let entry = oracle.call("tool_entry_preimage", &tool.to_oracle());
        let value = oracle.call("preimage_value", &tagged(&tool.input));
        let embedded = format!("{}0000", value.as_str().expect("hex"));
        prop_assert!(entry.as_str().expect("hex").ends_with(&embedded));
        entry_agrees(&oracle, &tool)
    });
}

#[test]
#[ignore = "needs the Lean oracle"]
fn tool_entry_preimage_agrees() {
    let oracle = Oracle::start();
    check(&tool(), |tool| entry_agrees(&oracle, &tool));
}

#[test]
#[ignore = "needs the Lean oracle"]
fn tool_digest_preimage_agrees() {
    let oracle = Oracle::start();
    let tools = prop::collection::vec(tool(), 0..5).prop_flat_map(|tools| {
        let repeated = tools.first().cloned();
        (Just(tools), Just(repeated), any::<bool>()).prop_map(|(mut tools, repeated, repeat)| {
            tools.extend(repeated.filter(|_| repeat));
            tools
        })
    });
    check(&tools, |tools| {
        let annotations: Vec<_> = tools.iter().map(Tool::annotations).collect();
        let entries: Vec<_> = tools
            .iter()
            .zip(&annotations)
            .map(|(tool, annotations)| tool.entry(annotations.as_ref()))
            .collect();
        let digests: Vec<String> = tools
            .iter()
            .map(|tool| tool.entry_digest().as_str().to_owned())
            .collect();

        let preimage = oracle.call("tool_digest_preimage", &json!(digests));

        let code = ToolDigest::compute(&entries);
        prop_assert_eq!(code.as_str(), sha256_of(&preimage));
        Ok(())
    });
}

#[derive(Debug, Clone)]
enum Transport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: HashMap<String, String>,
        cwd: Option<String>,
    },
    Network {
        sse: bool,
        url: String,
        headers: HashMap<String, String>,
    },
}

fn pairs(entries: &HashMap<String, String>) -> Vec<Value> {
    entries
        .iter()
        .map(|(key, value)| json!([hex(key), hex(value)]))
        .collect()
}

impl Transport {
    fn to_oracle(&self) -> Value {
        match self {
            Self::Stdio {
                command,
                args,
                env,
                cwd,
            } => json!({
                "kind": "stdio",
                "command": hex(command),
                "args": args.iter().map(hex).collect::<Vec<_>>(),
                "env": pairs(env),
                "cwd": cwd.as_ref().map(hex),
            }),
            Self::Network { sse, url, headers } => json!({
                "kind": if *sse { "sse" } else { "http" },
                "url": hex(url),
                "headers": pairs(headers),
            }),
        }
    }

    /// `None` for a transport that validation refuses.
    fn build(&self) -> Option<ServerConfig> {
        let builder = ServerConfig::builder();
        match self.clone() {
            Self::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                let builder = builder.command(command).args(args).environment(env);
                match cwd {
                    Some(cwd) => builder.cwd(cwd.into()),
                    None => builder,
                }
            }
            Self::Network { sse, url, headers } => if sse {
                builder.sse_transport(url)
            } else {
                builder.http_transport(url)
            }
            .headers(headers),
        }
        .build()
        .ok()
    }
}

fn url() -> impl Strategy<Value = String> {
    let structured = (
        "(http|https|HTTP|hTtPs)://",
        prop::option::of("[a-z]{0,3}(:[a-z/?#]{0,3})?@"),
        "[a-z.]{0,6}(:[0-9]{1,4})?",
        "(/[a-z@%:]{0,3}){0,3}",
        prop::option::of("\\?([a-c=&#?@/]{0,12})"),
        prop::option::of("#[a-c=&?@]{0,6}"),
    )
        .prop_map(|(scheme, userinfo, host, path, query, fragment)| {
            [
                scheme,
                userinfo.unwrap_or_default(),
                host,
                path,
                query.unwrap_or_default(),
                fragment.unwrap_or_default(),
            ]
            .concat()
        });
    prop_oneof![
        8 => structured,
        1 => "https?://[!-~]{0,20}",
        1 => "https?://\\PC{0,8}",
    ]
}

fn transport() -> impl Strategy<Value = Transport> {
    let stdio = (
        "[a-z]{1,8}",
        prop::collection::vec("[a-z0-9=-]{0,6}", 0..4),
        prop::collection::hash_map("[A-Za-z_][A-Za-z0-9_]{0,5}", "[a-z]{0,4}", 0..4),
        prop::option::of("(/[a-zé ]{0,4}){1,3}"),
    )
        .prop_map(|(command, args, env, cwd)| Transport::Stdio {
            command,
            args,
            env,
            cwd,
        });
    let network = (
        any::<bool>(),
        url(),
        prop::collection::hash_map("[A-Za-z-]{1,6}", "[a-z]{0,4}", 0..4),
    )
        .prop_map(|(sse, url, headers)| Transport::Network { sse, url, headers });
    prop_oneof![1 => stdio, 2 => network]
}

#[test]
#[ignore = "needs the Lean oracle"]
fn fingerprint_projection_agrees() {
    let oracle = Oracle::start();
    let built = std::cell::Cell::new(0_u32);
    let generated = std::cell::Cell::new(0_u32);
    check(&transport(), |transport| {
        generated.set(generated.get() + 1);
        let Some(config) = transport.build() else {
            return Ok(());
        };
        built.set(built.get() + 1);

        let model = oracle.call("fingerprint_projection", &transport.to_oracle());

        let code = ConfigFingerprint::compute(&config);
        prop_assert_eq!(
            code.as_str(),
            sha256_of(&model["preimage"]),
            "{:?}: model projection {}",
            transport,
            model["projection"]
        );
        Ok(())
    });
    assert!(
        built.get() > generated.get() / 2,
        "only {} of {} generated transports are valid",
        built.get(),
        generated.get()
    );
}

/// The pieces of `text` whose credential ranges are `ranges`.
fn pieces(text: &str, ranges: Vec<Range<usize>>) -> Vec<Value> {
    let mut pieces = Vec::new();
    let mut at = 0;
    let kept = |part: &str| json!(["kept", hex(part)]);
    for range in ranges {
        if range.start > at {
            pieces.push(kept(&text[at..range.start]));
        }
        pieces.push(json!(["marker"]));
        at = range.end;
    }
    if at < text.len() {
        pieces.push(kept(&text[at..]));
    }
    pieces
}

/// The oracle's view of a transport with the masking already applied: the masking rules are
/// outside the model.
fn definition_input(transport: &Transport) -> Value {
    match transport {
        Transport::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            let mut previous = None;
            let args: Vec<_> = args
                .iter()
                .map(|argument| {
                    let ranges = argument_credentials(previous, argument);
                    previous = Some(argument.as_str());
                    pieces(argument, ranges)
                })
                .collect();
            let env: Vec<Value> = env
                .iter()
                .map(|(name, value)| {
                    json!([hex(name), pieces(value, env_credentials(name, value))])
                })
                .collect();
            json!({
                "transport": "stdio",
                "command": hex(command),
                "args": args,
                "env": env,
                "cwd": cwd.as_ref().map(hex),
            })
        }
        Transport::Network { sse, url, headers } => json!({
            "transport": if *sse { "sse" } else { "http" },
            "url": pieces(url, url_credentials(url)),
            "headers": headers.keys().map(hex).collect::<Vec<_>>(),
        }),
    }
}

/// A transport that often holds credentials, so that markers reach the preimage.
fn credential_transport() -> impl Strategy<Value = Transport> {
    let argument = prop_oneof![
        Just("--token".to_owned()),
        Just("--api-key=abc".to_owned()),
        Just("--no-token".to_owned()),
        Just("https://u:p@h/x?token=t".to_owned()),
        "[a-z=-]{0,6}",
    ];
    let name = prop_oneof![
        Just("API_KEY".to_owned()),
        Just("LOG_LEVEL".to_owned()),
        "[A-Z_]{1,6}",
    ];
    (
        "[a-z]{1,8}",
        prop::collection::vec(argument, 0..5),
        prop::collection::hash_map(name, "[a-z:/@.]{0,8}", 0..4),
        prop::option::of("(/[a-zé ]{0,4}){1,3}"),
    )
        .prop_map(|(command, args, env, cwd)| Transport::Stdio {
            command,
            args,
            env,
            cwd,
        })
}

#[test]
#[ignore = "needs the Lean oracle"]
fn definition_projection_agrees() {
    let oracle = Oracle::start();
    let built = std::cell::Cell::new(0_u32);
    let generated = std::cell::Cell::new(0_u32);
    let transports = prop_oneof![1 => transport(), 1 => credential_transport()];
    check(&transports, |transport| {
        generated.set(generated.get() + 1);
        let Some(config) = transport.build() else {
            return Ok(());
        };
        built.set(built.get() + 1);

        let input = definition_input(&transport);
        let model = oracle.call("definition_projection", &input);

        let code = DefinitionFingerprint::compute(&config);
        prop_assert_eq!(
            code.as_str(),
            sha256_of(&model["preimage"]),
            "{:?}: {}",
            transport,
            input
        );
        Ok(())
    });
    assert!(
        built.get() > generated.get() / 2,
        "only {} of {} generated transports are valid",
        built.get(),
        generated.get()
    );
}
