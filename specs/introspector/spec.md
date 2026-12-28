---
aliases:
  - mcp-execution-introspector spec
  - Introspection spec
tags:
  - sdd
  - spec
  - introspector
  - security
created: 2026-07-27
status: documented
related:
  - "[[../constitution]]"
  - "[[../core/spec]]"
  - "[[../codegen/spec]]"
---

# Block: MCP Server Introspection (`mcp-execution-introspector`)

> [!abstract]
> Path: `crates/mcp-introspector`. Connects to a target MCP server (stdio
> subprocess, or Streamable HTTP for both `Http`/`Sse` transports) using the
> official `rmcp` SDK, discovers its tools/capabilities, and returns a bounded
> `ServerInfo`. Depends only on `mcp-execution-core` within the workspace.

## 1. Responsibility

Given a `ServerId` + `ServerConfig`, spawn/connect to the described server,
run the MCP handshake, page through `tools/list`, and produce a `ServerInfo`
that downstream `mcp-codegen` can turn into TypeScript. The `Introspector` is stateless: it
retains no discovered servers between calls (the former in-process cache and its accessors were
removed, #470).

## 2. Public API Surface

```rust
pub struct Introspector; // stateless; derives Debug, Default
impl Introspector {
    pub const fn new() -> Self;
    pub async fn discover_server(&self, server_id: ServerId, config: &ServerConfig) -> Result<ServerInfo>;
    pub async fn discover_with_skills(&self, server_id: ServerId, config: &ServerConfig) -> Result<SkillDiscovery>;
}

pub struct SkillDiscovery { pub discovery: Discovery, pub skills: ServerSkills } // #[non_exhaustive]
pub enum ServerSkills { NotOffered, Listed { skills: Vec<SkillInfo>, truncated: bool }, Unavailable { reason: String } } // #[non_exhaustive]
pub struct SkillInfo { /* private: name, description */ } // new(&str, &str) sanitizes; name(), description()

pub struct ServerInfo { pub id: ServerId, pub name: String, pub version: String, pub tools: Vec<ToolInfo>, pub capabilities: ServerCapabilities }
pub struct ToolInfo { pub name: ToolName, pub description: String, pub input_schema: serde_json::Value, pub output_schema: Option<serde_json::Value>, pub annotations: Option<ToolAnnotations> /* #[serde(default, skip_serializing_if = "Option::is_none")] */ }
pub struct ServerCapabilities { pub supports_tools: bool, pub supports_resources: bool, pub supports_prompts: bool }
```

Resource-limit constants (all `pub`):

| Constant | Value | Guards |
|---|---|---|
| `MAX_TOOL_COUNT` | 1000 | total tools returned by `tools/list` (paged); re-exported from `mcp-core::metadata`, shared with the skill scan (#585) |
| `MAX_TOOL_NAME_LEN` | 256 | bytes, per tool name |
| `MAX_TOOL_DESCRIPTION_LEN` | 8 KiB | bytes, per tool description |
| `MAX_SCHEMA_SIZE_BYTES` | 64 KiB | serialized bytes, per input **or** output schema |
| `MAX_SERVER_NAME_LEN` | 256 | bytes kept of the handshake server name; longer values are truncated at a character boundary, not rejected (#599) |
| `MAX_SERVER_VERSION_LEN` | 64 | bytes kept of the handshake server version; truncated likewise (#599) |

`MAX_SCHEMA_SIZE_BYTES` is the dominant term multiplied through every
downstream derived budget (`mcp-codegen::MAX_GENERATED_BYTES`,
`mcp-files::MAX_EXPORT_BYTES`, `mcp-server::state::MAX_TOTAL_PENDING_BYTES`)
— it was deliberately shrunk 4x (from 256 KiB) specifically to shrink those
derived budgets proportionally without touching their own formulas.

## 3. Discovery Flow (`discover_server`)

The whole method carries a `#[tracing::instrument(skip_all, fields(server_id =
%server_id))]` span (issue #211): every `tracing` call made during the steps
below runs inside that span, so under the default `fmt` subscriber each log
line gets a `discover_server{server_id=...}:` prefix. No existing log
message's text changed — only this added span context, which lets
concurrently-discovered servers' log output be correlated.

1. `validate_server_config(config)` — defense in depth, even though a
   builder-constructed `ServerConfig` is already validated (see
   [[../core/spec#Defense in depth]]).
2. Dispatch on `config.transport()`:
   - `Stdio` → `discover_via_stdio_process`: spawns the child as a
     `ProcessTree` (section [[#Process trees]]), deliberately *not* relying on
     `rmcp`'s own `TokioChildProcess` cleanup, whose `tokio::spawn`-based
     `Drop` can be starved under a short-lived runtime; wires stdout through a **size-bounded** decoder
     (`bounded_response_stream`, see [[#4. Response-Line Bounding (stdio)]])
     instead of `rmcp`'s default unbounded `AsyncRwTransport`; always kills
     the child and what it started afterward regardless of outcome.
   - `Http`/`Sse` → `discover_via_http`: builds a `StreamableHttpClientTransport`
     over this crate's own client (section [[#Transport security]]), with caller headers converted to `http::HeaderValue`/`HeaderName` and the
     response limits of [[#5. HTTP Response Limits]] set explicitly.

   Both branches converge on a single private `connect_and_list_tools`
   helper, generic over the connect future each transport builds (issue
   #294): `discover_via_stdio` and `discover_via_http` used to copy-paste the
   same connect/list-tools/timeout/error-mapping pipeline for their shared
   `RunningService<RoleClient, ()>` client, and now both delegate to it.
   Steps 3–5 below are that shared pipeline — timeout durations, error
   types/messages, and success output are unchanged from before the dedup.
   An HTTP client is closed after the listing, on success and on error, and
   awaited for at most `CLOSE_GRACE` (2 s), as `Session::close` does (#907,
   [[#Closing an HTTP connection]]).
3. `client.serve(transport)` bounded by `config.connect_timeout()` →
   `Error::Timeout { operation: "connect to {id}", .. }` on expiry. The
   handshake is a legacy `initialize` request declaring rmcp's
   `ProtocolVersion::LATEST` (`2026-07-28` as of rmcp 3.5.0, taken from
   `().serve`'s default client config); `server/discover` and
   `ClientLifecycleMode::Auto` are not used (deferred, ADR-529). Accepted
   failure classes: a strict server that rejects the unknown requested
   version instead of counter-offering yields `ConnectionFailed`; a server
   that echoes `2026-07-28` via `initialize` makes rmcp switch to
   per-request `_meta` semantics, which a legacy server may reject at
   `tools/list`; an initialize-less server yields `ConnectionFailed`.
   Guarded by `test_adr_529_protocol_version_latest_gate` (`lib.rs`) and
   `test_discover_server_http_handshake_is_initialize_at_latest`
   (`tests/http_transport_test.rs`); stdio shares the identical
   `().serve` call and is not separately tested.
4. `list_tools_bounded(&client)` — pages via `list_tools`, bailing out as
   soon as the running total exceeds `MAX_TOOL_COUNT` **without** buffering
   every page first (unlike `rmcp`'s own `list_all_tools`, which would hold
   an arbitrarily large response in memory before any bound is checked).
   Bounded overall by `config.discover_timeout()` →
   `Error::Timeout { operation: "list_all_tools for {id}", .. }`.
5. `extract_peer_meta` — pulls server name/version/capability flags from the
   handshake `InitializeResult` into a private `PeerMeta` struct
   (`server_name`, `server_version`, `has_resources`, `has_prompts`),
   replacing a positional `(String, String, bool, bool)` tuple whose two
   trailing `bool`s could previously be transposed without a type error
   (issue #207); falls back to `config.command`/`config.url()` and
   `"unknown"` version if the server sent no peer info. The tool list and
   `PeerMeta` are combined into a private `DiscoveryResult { tools, peer_meta
   }`, also replacing a positional tuple, and threaded from
   `discover_via_stdio_process`/`discover_via_stdio`/`discover_via_http` up
   through `discover_server`.
6. `build_server_info` → per-tool `build_tool_info`, enforcing
   `MAX_TOOL_NAME_LEN`/`MAX_TOOL_DESCRIPTION_LEN`/`MAX_SCHEMA_SIZE_BYTES` and
   the overall `MAX_TOOL_COUNT` — returns `Error::ResourceLimitExceeded` on
   any violation, naming the specific tool. Also enforces
   [`ToolName::new`]'s invariant on every tool's `name` — see the error table
   below.
7. Return `ServerInfo`; nothing is retained.

## 4. Response-Line Bounding (stdio)

`rmcp`'s default `(ChildStdout, ChildStdin)` transport reads lines via an
unbounded `BufReader::read_until`, bypassing `JsonRpcMessageCodec`'s own
`max_length` entirely. This crate replaces that with an explicit
`FramedRead` over `RecoveringCodec<RoleClient>` (`codec.rs`), capped at
`MAX_RESPONSE_LINE_SIZE` = 4 MiB (private constant, matches `mcp-server`'s
`MAX_REQUEST_LINE_SIZE` for consistency, not derivation — this bounds an
**untrusted server's** responses, that one bounds an already-trusted local
client's requests).

**One decoder for both directions (#814).** `RecoveringCodec<R: ServiceRole>`
and its item `DecodedFrame<R>` hold the blank-line peek and the mid-discard
state once. They are `#[doc(hidden)]` public items so `mcp-execution-server`
can use them; each side adds only its own policy (the server: admission
control; the client: ending the stream).

- A blank or whitespace-only line is skipped without a log entry.
- An oversized or unparsable line is dropped and logged at WARN, with the parser
  message sanitized. Free-form text a server prints on stdout is such a line.
- **A dropped line that was a reply ends discovery at once (#834).** An
  oversized line fails with `ResourceLimitExceeded` /
  `ResourceKind::ResponseLine`. A line that does not decode and has the shape of
  a JSON-RPC response (`"jsonrpc": "2.0"`, a number or string `id`, no `method`,
  a `result` or `error`) fails with `ConnectionFailed`, whose cause names the
  parser error (for example `recursion limit exceeded`). The shape is read
  without recursion, so depth does not hide it. Discovery has one request in
  flight, so no id matching is needed. The private `ReplyWatch` carries the
  reason from the stream to the failed request.
- A `Session` ends only on an oversized line (section 10): concurrent calls
  share its stream, so one undecodable reply does not end it. `Introspector::connect` reports such a line in the
  handshake with the same `ResourceLimitExceeded` as discovery.
- A genuine I/O error still ends the session immediately (not retried).
- `tokio_util`'s internal buffer grows by doubling, so peak buffer capacity
  during an oversized-line attack can reach ~4x `MAX_RESPONSE_LINE_SIZE`
  before rejection — still strictly bounded, just not 1:1 with the cap.

## 5. HTTP Response Limits

`connect_http_client` sets the three `StreamableHttpClientTransportConfig`
limits explicitly, each equal to `rmcp` 3.16's default, so an upstream change
cannot silently loosen them (#226, #390, #782):

| Setting | Value | Applies to |
|---|---|---|
| `max_json_response_size` | 16 MiB | a complete `application/json` reply, including a JSON-RPC error body |
| `max_error_response_size` | 64 KiB | the prefix read of a non-success response body; it reaches no error (#888) |
| `max_sse_event_size` | 16 MiB | one SSE event |

A reply over a limit fails the request with `ConnectionFailed`; this covers tool
results of a `Session` as well.

### Transport security

- The client is built by `build_http_client` (`http_client.rs`) and passed to
  `StreamableHttpClientTransport::with_client`. It reuses no idle connection and
  follows only same-origin 307 and 308 redirects, at most 10, which is what
  `rmcp`'s own default client does (#838).
- `KeyExchangePolicy::RequireHybrid` (#837) builds a TLS setup whose provider
  offers only `X25519MLKEM768`, `SECP256R1MLKEM768` and `SECP384R1MLKEM1024`,
  speaks TLS 1.3 only, verifies certificates with the platform verifier and
  refuses a plain `http://` request. A server without a hybrid group fails the
  handshake with `ConnectionFailed`; there is no second attempt. It covers the
  key exchange only: the certificate chain and the handshake signature stay
  classical.
- `KeyExchangePolicy::PreferHybrid` (default) takes the installed `rustls`
  provider, or `aws-lc-rs`, with TLS 1.2 and 1.3 and the platform verifier, and
  logs one WARN per connection client at the first handshake with a classical
  key exchange (#864, `http_client/key_exchange.rs`). The WARN names the server
  id and the group, or `TLS 1.2`, never a URL, header or certificate text. A
  TLS 1.3 group is read from the session store after the handshake is
  authenticated; TLS 1.2, which has no hybrid group, is noted when its
  handshake signature verifies. Groups and their order are not changed. Limits:
  the WARN comes after the handshake and does not hold back the request; the
  handshake with an `https://` proxy is observed too. A strict client has
  nothing to report.
- `rmcp` ends the error chain of a failed handshake, tool listing or tool call
  above the HTTP client's own causes, so the crate appends them, sanitized, with
  URL secrets redacted and capped, as one more source of the `ConnectionFailed`
  cause (#865). They name the certificate, TLS alert or socket failure.
- The HTTP client is `reqwest` over `rustls` with `aws-lc-rs`. The crate
  requires `rustls` 0.23.49 or later with `prefer-post-quantum`, so the first
  key share is `X25519MLKEM768` (#781); downstream users of the library get the
  same minimum. `tests/post_quantum_test.rs` checks the `ClientHello` on the
  wire, and `deny.toml` bans `ring` and older `rustls` (#806).
- When headers are configured for an `http://` URL whose host is not loopback,
  or that URL carries userinfo (which the client sends as `Authorization`),
  `connect_http_client` logs a WARN naming the server and the header names,
  never the values (#810). The connection is not refused.
- Neither the request URL nor what a server sends back may put a secret of the
  request into an error or the log (#888). `CheckedHttpClient` applies this to
  every request (`http_client/server_text.rs`):
  - `reqwest::Error` loses its URL, so neither `Display` nor `Debug` of a
    `ConnectionFailed` chain holds the path or query. The server id and the
    socket cause stay. The redirect debug line holds the status and hop count
    only.
  - A response body that `rmcp` would quote (a non-success status, or a reply
    that is no JSON-RPC message) is withheld whole. The status stays.
  - A JSON-RPC error, in a direct reply or an SSE event, keeps its code. Its
    message and data are withheld if either repeats part of the request: the
    URL's path, a path segment, the userinfo or the `Basic` credential made of
    it, the query, a query value or a key without one, or a value or token of a
    configured header. Path, segments, userinfo and query
    values are looked for as sent and percent-decoded. A non-success
    status with a JSON-RPC body cannot be told apart from another reply here,
    so it is treated the same way.
  - The values of `WWW-Authenticate` and `Content-Type` in an error are withheld
    under the same condition. A withheld `Bearer` challenge keeps its scheme,
    `error="insufficient_scope"` and a `scope` that repeats nothing and may be
    shown, because a server often names the request path in its metadata URL
    (#787).
  - The values of `WWW-Authenticate`, `Content-Type` and the required scope in
    an error are cut to 500 characters (`MAX_UNTRUSTED_FIELD_LEN`), so these
    values cannot flood a log (#909). The lines `rmcp` logs itself are limited by
    the log cap of the binaries, not here ([[../core/spec]]). A longer `Bearer` challenge is rebuilt like
    a withheld one, its kept `scope` cut to 500 characters, so the kind of
    refusal still reads back.
  - Limits: only whole parts are found, so with `/x-${TOKEN}/mcp` or a cookie
    header of several values a server repeating only the token is not detected;
    parts under 6 bytes are not looked for; a server that transforms what
    it repeats is not detected; tool results are data and are not examined;
    `rmcp` logs an unexpected `Content-Type` value before the crate sees it. The
    other way round, an ordinary part of 6 bytes or more, such as the path
    segment `github`, also hides every server message that contains it. The
    limit on whole parts covers the kept `scope`: one that repeats only a piece
    of a part, such as `sk-1:read` for the path segment `x-sk-1`, is kept.

### Sign-in required and insufficient scope (#787)

`rmcp` reports every 401 and 403 that carries `WWW-Authenticate` as an OAuth
refusal, so the crate reads the challenge itself (`http_client/challenge.rs`,
`http_client/sign_in.rs`):

| Refusal of the handshake, `tools/list` or `tools/call` | Error |
|---|---|
| 401 with a `Bearer` challenge | `SignInRequired { reason: NotSignedIn }` |
| 403 with a `Bearer` challenge whose `error` is `insufficient_scope` | `InsufficientScope`, with the `scope` when it may be shown |
| anything else | unchanged (`ConnectionFailed`) |

- The scheme and parameter names are matched without case, and a `Bearer`
  challenge is found after another one in the same header value.
- With an `Authorization` header from the user, or userinfo in the URL, the
  rejection stays the ordinary error. Any other header does not count.
- A `scope` may be shown when it was written without a backslash and holds
  only RFC 6749 scope characters and spaces. It is cut to 500 characters.
- The handshake covers `initialize` and `notifications/initialized`. `rmcp`
  reports a refusal of the second only as a closed channel, so
  `CheckedHttpClient` notes the refusal where the reply arrives. A request on an
  open connection is read from the error `rmcp` returns for it.
- `rmcp` hands on the first `WWW-Authenticate` line only, and only when it is
  ASCII (#904). When that line may hide a refusal (a 401 without a `Bearer`
  challenge, a 403 without a `Bearer` `insufficient_scope` one, or a value that
  is no ASCII text) and the message is `initialize`,
  `notifications/initialized` or `tools/list`, the message is sent once more
  with the same client, and every line of the answer is read on its own, as
  bytes. The first line that names a refusal for the status of that answer
  replaces the error. No other message is sent twice, `tools/call` above all,
  and nothing is when the user sends a credential.
- The resend and the deletion of a session it opened end within the smallest
  of 2 s, a quarter of the connect timeout and a quarter of the discover
  timeout; only the head of the answer is read. Otherwise the original error
  stays. A 2xx with `Mcp-Session-Id` to a message without a session has that
  session deleted. A refusal that arrives within that bound of the outer
  timeout can still end as `Timeout`.
- A refusal that only `tools/call` meets, with `Bearer` on a later or non-ASCII
  line, stays a `ConnectionFailed`.
- Apart from that resend the refused message is not sent again, and no further
  request is made.

### Sign-in storage (#897)

The module `sign_in_store` keeps the sign-in data of remote servers. It has no user-visible effect: no command calls it
yet, the adapters of the operating system stores are #898, and discovery and calls do not read it
([[../decisions/ADR-897-sign-in-storage]]). Everything is `#[doc(hidden)]`.

```rust
pub struct RecordKey;            // new(&Url): SHA-256 of the URL without fragment, and its origin; infallible
pub enum Slot { A, B }
pub struct PartIndex;            // FIRST, COUNT = 32, new(u8) -> Option<Self>, get()
pub struct SecretBytes;          // MAX_LEN = 65_503, new(Vec<u8>), expose(); redacted Debug, no Clone or PartialEq
pub trait SecretStore: Send + Sync { fn get(..); fn set(..); fn delete(..); } // blocking, by (key, slot, part)
pub struct SecretStoreError;     // new(cause)
pub struct MemorySecretStore;    // feature `test-fixtures`
pub struct SignInStore<S>;       // new(state_root, secrets), save, load, remove; with_lock_wait with `test-fixtures`
#[non_exhaustive] pub enum SignInStoreError { Busy, TooLarge { len, max }, Secret(SecretStoreError), ReadBackMismatch, UnsupportedIndex { version }, Index(io::Error) }
```

**Secret memory (#924).** `SecretBytes` zeroizes its buffer on drop. `load` collects the parts into a `SecretBytes`
preallocated for the count of parts times the part bound, so no reallocation leaves a copy behind, and a part longer
than the bound counts as missing. `MemorySecretStore` keeps `SecretBytes`. Not covered: the caller's own copy of the
payload and the internal state of SHA-256.

A `SecretStore` implementation must give back exactly the bytes of the last successful `set`, give `None` for an absent
part, succeed when it deletes an absent one, and put no secret into its errors. A part is at most 2048 bytes.

Files, below the state root the caller names (absolute; `new` touches no file): `<dir>` is `<state root>/sign-in` and
holds `<dir>/<hex>.json` (the index: `version` 1, `state`, `origin`) and `<dir>/<hex>.lock` (never deleted), both
`0600` on Unix. `<hex>` is the 64 hex digits of the key. The origin is scheme, host and port; the index never holds
userinfo, path or query. `RecordKey`'s `Debug` shows the origin and the digest only. The names are unsalted digests
([[../decisions/ADR-897-sign-in-storage]] section 6).

**Linked directories (#938).** Taking the lock creates the state root and `sign-in` through
`state_dir::ensure_private_dir_below_blocking`, both `0700` on Unix, so `save` and `remove` refuse a linked state root or
`sign-in` with `Index` and create nothing below it. The directories above the state root are not examined. Residual:
`load` reads the index without that check, unless the parts do not match the entry and it takes the lock.

| Operation | Preconditions | Postconditions | Undefined behaviour |
|---|---|---|---|
| `save` | none | `load` returns the same bytes. A payload above `MAX_LEN` gives `TooLarge` and nothing is called or written. An error leaves the previous secret loadable, or nothing when there was none. A failed directory sync or a failed delete of the old slot is a warning without key, origin or URL, and the save succeeds | see below |
| `load` | none | `None` without an entry, for `incomplete`, `unreadable`, or a file that is not an index; without an entry nothing is created and the store is not asked. Bytes whose digest does not match are never returned. A store error gives `Secret` and changes no entry | see below |
| `remove` | none | No part and no entry, the lock file stays; repeating it succeeds. It asks the store also without an entry. A store error gives `Secret` and keeps the entry | see below |

All three block, so async callers use `spawn_blocking`. A lock held elsewhere gives `Busy` after 15 s; `load` takes the
lock only when the parts do not match the entry, after reading them twice, and only then marks the entry `unreadable`.
An index of another version gives `UnsupportedIndex` and is left untouched. Undefined: a file system without working
advisory locks, and files edited by another program.

A save writes `incomplete` when there is no entry, clears the target slot (from `signed_in`: the other slot; else both,
into `A`), writes part 0 first, reads every part back, replaces the index, syncs the directory and clears the old slot.
After a process crash at any step `load` gives the old payload, the new one or `None`. After a power loss the same holds
on Unix, as far as the secret store is durable; on Windows the entry may become `unreadable`.
A killed write of the index may leave a `<hex>.json.*.tmp` file without a secret; the next `save` or `remove` of the
key deletes it.

### Closing an HTTP connection

- `discover_server` closes its client before it returns, and `Session::close`
  does the same (#907).
- A session is deleted on a best effort: `CheckedHttpClient::delete_session`
  gives the server 1 s, always returns `Ok`, and logs a failure or timeout at
  `debug` without the session id or URL. So `rmcp` has no failure to report,
  and a server expires the session on its own.
- Since the result is always `Ok`, `rmcp` logs `delete session success` with
  the unbounded `session_id` at `INFO`, also after a failed deletion. The
  binaries' log cap ([[../core/spec]]) hides it; a library consumer needs the
  directive `rmcp::transport::streamable_http_client=error` in its own filter.
- A connect that fails after the server assigned a session deletes that session
  (#926). `CheckedHttpClient` notes the URI, session id, authorization and
  headers when an `initialize` answer carries a session, in state shared by its
  clones; a later message of that session replaces the noted headers, so the
  negotiated `MCP-Protocol-Version` is included once known. On any error of the
  bounded connect, the note is taken and one `DELETE` is sent with the same
  bound and logging as above; `delete_session` takes a matching note, so a
  session is deleted at most once. A failed connect is at most that bound
  slower, and the error is unchanged. Best effort: an answer that arrives after
  the connect timed out can still leave a session on the server. Residual: the
  session of an `initialize` answer that does not decode, or that has another
  content type, is not noted and so not deleted; the server expires it.

### Replies that do not decode

`rmcp` skips an SSE event that does not decode, so a lost reply would only show as
a timeout. The client therefore replaces such an event with a JSON-RPC error
(code -32700, `the server's response could not be decoded: <sanitized reason>`)
when the event looks like a reply (#838): a top-level `result` or `error` and no
top-level `method`, read as far as the JSON goes, so a truncated reply counts and
a nested key does not. In the stream answering a POSTed request the error takes
that request's id, and an event whose readable id names another request is left
skipped, so that a later reply can still answer; an id that is absent, cut off
before it or not a request id does not count as another. A
numeric id cut in the middle of its digits reads as another request, which then waits for its timeout. On a standalone or
resumed stream the error takes the id of the event, and an event without one
stays skipped. Every other undecodable event is still skipped. A tool call then
returns `ToolCallOutcome::RpcError` and the session stays usable.

## 6. Error Conditions

| Condition | `Error` variant |
|---|---|
| `validate_server_config` fails | `SecurityViolation` / `ValidationError` (from `mcp-core`) |
| Process spawn fails (stdio) | `ConnectionFailed { server, source }` |
| Connect handshake exceeds `connect_timeout` | `Timeout { operation: "connect to {id}", duration_secs }` |
| `tools/list` exceeds `discover_timeout` | `Timeout { operation: "list_all_tools for {id}", duration_secs }` |
| A stdio line over the line cap | `ResourceLimitExceeded { resource: ResourceKind::ResponseLine { server_id }, .. }` |
| A stdio response that does not decode | `ConnectionFailed`, the cause naming the parser error |
| An HTTP or SSE reply over its limit | `ConnectionFailed` |
| An SSE reply that does not decode | `ConnectionFailed` in discovery, `ToolCallOutcome::RpcError` for a tool call |
| `RequireHybrid` and no hybrid group on the server | `ConnectionFailed` |
| A `Bearer` challenge, and no credential of the user's (#787) | `SignInRequired` or `InsufficientScope` |
| Accumulated tool count > `MAX_TOOL_COUNT` during paging | `ResourceLimitExceeded { resource: ResourceKind::ToolCount { server_id }, .. }` |
| Single tool's name/description/schema exceeds its bound | `ResourceLimitExceeded { resource: ResourceKind::ToolNameLength \| DescriptionLength { tool_name } \| InputSchemaSize { tool_name } \| OutputSchemaSize { tool_name }, .. }` |
| Tool name fails `ToolName::new`'s invariant (e.g. contains `/`, empty) | `ValidationError { field: "tool name", reason }` — hard-fails the *entire* `discover_server` call via `?`-propagation, exactly like an oversized name/description/schema above: a single malformed tool name is not skipped-with-a-warning while the rest of the server's tools are returned (#287) |
| HTTP header name/value invalid (introspection-time) | `ConnectionFailed` (header construction failure) |

## 7. Edge Cases & Notable Behaviors

- A server that sends no `peer_info` on handshake still produces a usable
  `ServerInfo` (fallback name from `config`, version `"unknown"`,
  capabilities all `false` except `supports_tools` which is derived from
  whether any tools were found).
- Two tools sharing an identical raw name are *not* deduplicated at this
  layer — collision handling (via `resolve_typescript_names`) is
  `mcp-codegen`'s responsibility.
- Dropping the `Introspector::discover_server` future (e.g. a caller racing
  it against its own cancellation via `tokio::select!`) still reliably
  kills the spawned stdio child and what it started, via the `Drop` of its
  `ProcessTree` — not via any code inside `discover_server` itself.
- `list_tools_bounded` bails out **as soon as** the page that first pushes
  the running total over `MAX_TOOL_COUNT` is fetched — at most one page's
  worth of tools beyond the limit is ever held in memory at once, not the
  server's entire (potentially huge) full response.
- `ServerInfo`/`ToolInfo` derive `Deserialize` and hold `ServerId`/`ToolName`
  fields directly. Both newtypes are constructible only through their
  fallible `new`, enforced even through their `#[serde(try_from = "String")]`-
  backed `Deserialize` impl (see [[../core/spec]]) — so deserializing a
  `ServerInfo`/`ToolInfo` from untrusted JSON with a hostile `id`/tool `name`
  (e.g. containing `..` or a path separator) now fails outright instead of
  silently producing an unvalidated value, closing a gap that predates this
  invariant.

### Relative program of a stdio server (#786)

`spawn_introspection_child`, the one place where discovery and sessions start a process, joins a relative `command`
that contains a path separator to an absolute `cwd` of the config, on every platform. Unix does so by itself; Windows
would look the program up from the caller's directory. The join is not made when the config is built, because
validation refuses metacharacters that a directory name may contain. A bare program name stays a `PATH` lookup, and a
relative `cwd` leaves the program as written.

### Skills listing (#784)

`discover_with_skills` lists, over the same connection and after the tools, the skills of a server that declares the
`io.modelcontextprotocol/skills` extension. `discover` and `discover_server` send no skills request. Only `name` and
`description` of the frontmatter are read; `skills/get` and `resources/read` are never sent and nothing is stored.

| Outcome | `ServerSkills` |
|---|---|
| Extension not declared (no request is sent) | `NotOffered` |
| Listing read | `Listed { skills, truncated }` |
| Error reply, malformed reply, dropped line or no reply within `discover_timeout` | `Unavailable { reason }`; the tools are still returned |

Bounds: 100 skills (`truncated` when the server offered more), name 64 and description 1024 characters, all text
through `sanitize_untrusted_text`. A page that repeats the previous cursor ends the listing, and at most 101 pages are
read. `reason` is one line of the error and its causes, URL secrets redacted and capped at
`MAX_UNTRUSTED_FIELD_LEN`; it may quote the server. A failure of the connection or of tool discovery stays an error.

### Process trees

Every stdio server is spawned as a `ProcessTree` (#853): on Unix in a process
group of its own, on Windows in a job object with kill-on-close. Killing or
dropping the tree signals the whole group, so what a wrapper script or `npx`
started ends too. On Unix a process-wide registry holds the group leaders that
have not been reaped; `kill_spawned_processes()` kills all of them and makes later
spawns fail, for a binary that is about to exit on a signal. It is a no-op on
Windows, where the job closes with the process. `ProcessTree` and
`kill_spawned_processes` are `#[doc(hidden)]`, shared with the CLI and the server
and outside the semver promise.

On Unix a server inherits standard error, unless that is a terminal with
`stty tostop` set: the server's first write from its background group would stop
it with `SIGTTOU` and the connect would time out. There it gets a pipe instead,
and a thread of the spawning process writes the bytes, unchanged, to a copy of
the standard error descriptor. The thread blocks `SIGTTOU`, because the spawner
can be in the background itself (under `run` the script holds the terminal), and
it is never joined, so output cannot hold up the exit. If forwarding cannot be
set up the server inherits standard error.

Limitations:

- A server's process group is not the foreground group of the terminal, so a
  server that prompts on the terminal (a password, a `sudo` question) no longer
  works: it is stopped or gets an error on read. A direct write to `/dev/tty`
  under `tostop` stops it too.
- With forwarding, the server's standard error is not a terminal.
- With forwarding, the lines a server writes just before a quick exit can be
  lost, including the reason for a failure.
- `tostop` is looked at once, when the server is spawned; setting it later has no
  effect.
- A descendant that left the group and still holds the pipe keeps the forwarding
  thread alive until the process exits.
- A descendant that starts its own session or process group is not killed on Unix.
- If the owning process is killed with `SIGKILL`, the group stays alive on Unix.
- `kill_spawned_processes` waits at most 200 ms for a spawn in flight. A child whose `exec` takes
  longer can outlive the exit; it then only sees its standard input close.

## 8. Cross-Crate Contracts

- **Consumes** `mcp-core`: `ServerConfig`, `ServerId`, `ToolName`,
  `Transport`, `validate_server_config`, `Error`/`Result`.
- **Produced for** `mcp-codegen`: `ServerInfo`/`ToolInfo` are the direct
  input to `PackageGenerator::generate`/`generate_with_categories` — see
  [[../codegen/spec#Input contract]]. `MAX_TOOL_COUNT`,
  `MAX_TOOL_NAME_LEN`, `MAX_TOOL_DESCRIPTION_LEN`, `MAX_SCHEMA_SIZE_BYTES`
  are referenced **by value** (not independently re-chosen) in
  `mcp-codegen`'s and `mcp-files`'s own derived resource bounds.

## 9. Annotation Capture (#568)

`ToolInfo.annotations: Option<mcp_execution_core::annotations::ToolAnnotations>` (serde
`default`, omitted when `None`) carries what the server advertised for a tool; the types are in
[[../core/spec#`annotations` module (`src/annotations.rs`, #568)]]. `build_tool_info` captures them
through a private `capture_annotations(title, wire_annotations)`:

- The title is `Tool.title`, falling back to `annotations.title`, and passes through
  `AnnotationTitle::new` (sanitized, capped at `MAX_UNTRUSTED_FIELD_LEN`); a title that sanitizes to
  nothing counts as absent.
- Each of `readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint` becomes a three-valued
  `Hint` (`From<Option<bool>>`); the SDK's documented defaults are never applied.
- The result is `None` when the server stated no hint and sent no usable title, so omitting
  `annotations` and sending an empty object capture identically; a title-only tool keeps its title
  with four `NotStated` hints.
- Contradictory hints (read-only with destructive) are stored as advertised.

| ID | Requirement | Status |
|---|---|---|
| FR-034.8 | A tool's title and its four hints are captured into `ToolInfo` | implemented |
| FR-034.9 | Each hint is a typed three-valued value; SDK defaults are not applied | implemented |
| FR-034.10 | A tool with no annotations and no title is recorded as absent | implemented |
| FR-034.11 | Values are recorded as advertised, not reinterpreted | implemented |
| FR-034.12 | The captured payload is bounded: the title is capped by the sanitizer and hints carry no text | implemented in part: the payload is not added to the per-tool size checks at introspection (`MAX_SCHEMA_SIZE_BYTES` and the description cap apply to the schemas and description only); the bound is the title cap |
| FR-034.13 | No code in this crate branches on an annotation; a missing annotation is never read as safe | implemented |

**Constraints.** Annotations are untrusted hints from a possibly hostile server; the rmcp SDK's own
documentation says clients should never make tool-use decisions from annotations received from
untrusted servers. Nothing in this crate relaxes a check because a hint is present or has a given
value. The sidecar field that persists the values is in
[[../core/spec#`metadata` module (`src/metadata.rs`)]].

Ask first: making any consumer read a hint for a decision (that belongs to the dry-run policy, #573).

## 10. `Session` and `discover` (as built)

- **One connect path.** `connect_and_list_tools` is split into `connect_bounded` (connect timeout and error mapping)
  and `list_discovery`. Stdio uses `stdio_halves` and `take_child_stdio`, HTTP uses `connect_http_client`;
  `spawn_introspection_child`, `connect_bounded`, `connect_http_client`, `stdio_halves` and `take_child_stdio` are
  `pub(crate)`. `discover` and `connect` both use them, so validation, timeouts and errors are identical.
- **`Introspector::discover`** returns `Discovery{info, hints}` (`ListingHints{ttl, cache_scope}`, most conservative
  across pages, absent when absent, never used to skip a request); `discover_server` is `discover().map(|d| d.info)`.
- **`Session`** (`session.rs`) holds the rmcp `RunningService` and the optional child's `ProcessTree` (its `Drop` is
  the backstop). `call_tool` runs `call_tool_once` under `tokio::time::timeout` and `classify` (the FR-030 extraction,
  structured first, content fallback). `close` waits `CLOSE_GRACE` 2 s for the protocol layer, which closes the
  child's stdin, then kills the child. `close_with_exit_grace(grace)` waits up to `grace` for the child to exit
  before killing it (#802; used by the CLI `helper` only). Dropping a `Session` kills the child at once.
- **Outcomes.** Timeout is `Error::Timeout{operation: "call <id>.<tool>"}` and leaves the session usable; a transport
  failure or an unsupported reply is `ConnectionFailed`; a JSON-RPC error is `ToolCallOutcome::RpcError{code}`, not
  `Err`. Server text is bounded with `sanitize_untrusted_text` at `MAX_UNTRUSTED_FIELD_LEN` (500) and a `truncated`
  flag.
- **Oversized stdio response line (wave 3).** A stdio response line over the bound ends the `Session` with a new
  `ResourceKind` variant, and the helper pool evicts that session, so the next call reconnects rather than reading a
  desynchronised stream. Architect ruling (D18): this applies to session streams only; the flag is raised, the pending
  call fails at once with `ResourceLimitExceeded` / `ResourceKind::ResponseLine`, the session is poisoned and the pool
  evicts it via `Arc::ptr_eq`. `actual` is set to the limit plus 1, a lower bound and not the observed size;
  `Session::is_poisoned` reports the state. Discovery fails the same way since #834 (section 4).
- **Limitation.** Multi-round-trip (MRTR) and task replies are `ConnectionFailed`: the client handler is `()` and
  cannot answer input requests (verified against rmcp 3.11.0).
- **Measured cost.** See [[../decisions/ADR-569-runtime-strategy-single-mcp-client]] section 5a for the per-call and cold
  figures.

## 11. Script-First Requirements

> [!success] Implemented
> The requirements below were implemented in the script-first pull request (#569 accepted, option B). Each **Why**
> paragraph describes the state before the change; the as-built sections above govern where they differ. Decisions
> that are still open are marked.

### keep the freshness hints of a tools listing (#580)

**Why.** The drift check (FR-045) compares a live listing with the recorded provenance and should
report how long the server says the listing stays fresh and who may cache it. The pinned SDK's
tools-listing result carries `ttl_ms: Option<u64>` and `cache_scope: Option<CacheScope>`
(`rmcp-3.10.0/src/model.rs:1894-1960`, the `paginated_result!` macro, instantiated for tools at
`model.rs:4398-4402`); both are optional because they are required only from protocol version
`2026-07-28`. This crate reads neither: `list_tools_bounded` extends a vector with each page's
tools and keeps only the next cursor (`crates/mcp-introspector/src/lib.rs:738-744`), and
`ServerInfo` has no field for them (`lib.rs:196-209`).

**Requirements.**

| ID | Requirement | Priority |
|---|---|---|
| FR-045.5 | WHEN a tools listing carries `ttl_ms` or `cache_scope` THE SYSTEM SHALL expose them as typed values on the discovery result, and WHEN absent THE SYSTEM SHALL expose them as absent | must |
| FR-045.6 | THE SYSTEM SHALL type `ttl_ms` as a duration and `cache_scope` as an enum, not as a number and a string | must |
| FR-045.7 | WHEN a listing spans several pages THE SYSTEM SHALL define which page's hints are exposed and SHALL document the rule | must |
| FR-045.8 | THE SYSTEM SHALL NOT use either hint to skip, shorten or cache a request; it only reports them | must |

**Constraints.** The hints are server-supplied and untrusted; they describe the server's claim, not
a guarantee. Exposing them changes public fields of `ServerInfo`, which derives `Deserialize` and
is constructed by struct literal in downstream crates, so the change is ask-first. Paging stays
bounded exactly as in [[#3. Discovery Flow (`discover_server`)]].

**Resolved and open decisions.**

- Resolved: the hints of the most conservative combination across pages are kept (smallest freshness, most restrictive cache scope, absent when absent) and are returned beside `ServerInfo` in `Discovery{info, hints}` (section 10).
- Ask first: changing any public field of `ServerInfo` or `ToolInfo`; adding a dependency.

**Depends on / blocks.** Landed in the script-first pull request; no blocker remains.

### a shared connect step for tool calls (#574)

**Why.** Today the client connects, lists tools and is dropped: `connect_and_list_tools` builds the
`RunningService`, pages the listing under the discover timeout and returns only the tool list and
peer metadata (`crates/mcp-introspector/src/lib.rs:1009-1050`); on the HTTP path the client is
dropped when it returns (`lib.rs:1137-1141`). No call-tool request is issued anywhere in the
Rust crates; calling a tool is done only by the generated TypeScript bridge. A one-shot call
command (FR-039) needs a live client. The quick way, a small separate client beside this crate,
would be a second connection path with its own validation, timeouts and bounds, which the
project avoids.

**Requirements.**

| ID | Requirement | Priority |
|---|---|---|
| FR-039.30 | THE SYSTEM SHALL provide one connect step, shared by tool listing and tool calling, covering config validation, transport selection (stdio, HTTP, SSE), the connect timeout, the bounded stdio response decoder, HTTP header handling and protocol negotiation | must |
| FR-039.31 | THE SYSTEM SHALL NOT introduce a second connection path, a lighter client or a second copy of the config validation for calling tools | must |
| FR-039.32 | WHEN the one-shot call connects THE SYSTEM SHALL run `validate_server_config` through the same code as discovery, so an unsafe config is rejected with the same classified error before any connection is made | must |
| FR-039.33 | THE SYSTEM SHALL leave `Introspector::discover_server`'s public behaviour, errors and tests unchanged; the shared step is extracted, not duplicated | must |
| FR-039.34 | WHEN the call ends, fails or times out THE SYSTEM SHALL terminate any server process it started | must |

**Constraints.** The call path itself, its output bounds and its exit codes are specified in the
[[../cli/spec]] (sections 16 to 19); this block owns only the shared connect
step. The HTTP response limits ([[#5. HTTP Response Limits]]) apply to the call path too. The `2024-11-05` handshake pin of the
generated bridge is not copied; negotiation follows the existing connect step and the
protocol-version decision record.

**Resolved and open decisions.**

- Resolved: `Introspector::connect` is public and returns a `Session` that the caller keeps across calls (`call_tool`, `close`); the shared connect step exists once (section 10).
- Ask first: new public API on this crate; moving the step into another crate; any change to timeouts, bounds or handshake behaviour; adding a dependency.

**Depends on / blocks.** Landed in the script-first pull request; no blocker remains.

## 12. 1.0 Public API Contract

> [!info] As built; the semver promise binds from the 1.0.0 tag
> Policy in [[../NFR-mcp-execution-2026-07-27#12. 1.0 Contract Requirements]] (`NFR-COM-030` to `NFR-COM-046`);
> decisions in [[../decisions/ADR-670-1-0-api-wire-release-contract]]. The listing describes the code after the
> API freeze (#673, #674 to #680) and the surface cut of #687 (`NFR-COM-031`: whatever is public at the tag is
> frozen).

| ID | Requirement | Priority |
|----|-------------|----------|
| FR-047.2 | THE SYSTEM SHALL expose from `mcp-execution-introspector` only the surface listed in this section, mark `#[non_exhaustive]` every enum and growable struct not listed as closed, and keep every foreign type of its public signatures on the list below | must |

### Public surface

| Item | Kind | Notes |
|------|------|-------|
| `Introspector` | entry point | `connect`, `discover`, `discover_server`, `discover_with_skills` |
| `SkillDiscovery`, `ServerSkills`, `SkillInfo` | skills listing | [[#Skills listing (#784)]]; `SkillInfo` has private fields |
| `ServerInfo`, `ToolInfo`, `ServerCapabilities`, `Discovery`, `ListingHints`, `CacheScope` | result types | Public fields, `#[non_exhaustive]`; built with `new` or `Default` |
| `Session`, `CallTimeout`, `ToolCall`, `ToolCallOutcome`, `ServerText` | call API | The one MCP client of the workspace ([[#10. `Session` and `discover` (as built)]]) |
| `MAX_TOOL_COUNT` (re-export), `MAX_TOOL_NAME_LEN`, `MAX_TOOL_DESCRIPTION_LEN`, `MAX_SERVER_NAME_LEN`, `MAX_SERVER_VERSION_LEN`, `MAX_SCHEMA_SIZE_BYTES` | bounds | Root of the CWE-400 bound cascade |

### Workspace-internal

The `test-fixtures` feature (server-side `rmcp` features for fixture servers) is not a public feature
(`NFR-COM-033`). `RecoveringCodec` and `DecodedFrame` are `#[doc(hidden)]`, shared with `mcp-server` only (#814), and
so are `ProcessTree` and `kill_spawned_processes`, shared with `mcp-cli` and `mcp-server` (#853), and the items of
[[#Sign-in storage (#897)]]; all are outside the semver promise.

### Foreign types (`NFR-COM-044`)

`serde_json::Value` in `ToolInfo::input_schema` and `output_schema`, and the `serde` implementations. The
`rmcp` client held by `Session` is a private field; the review of #678 confirms that no `rmcp` type is reachable
from a public signature.

### `#[non_exhaustive]` and closed sets (`NFR-COM-042`, `NFR-COM-043`)

`#[non_exhaustive]`: `CacheScope`, `ToolCallOutcome`, `ServerInfo`, `ToolInfo`, `ServerCapabilities`, `Discovery`,
`ListingHints`, `ToolCall`, `ServerText`, `SkillDiscovery`, `ServerSkills`. `ServerInfo`, `ToolInfo`, `Discovery`, `ToolCall` and `ServerText` have a
`new` constructor with the required fields (optional fields are `pub` and set afterwards); `ServerCapabilities`
implements `Default`.

`ResultSource` is **not** defined here: the one definition is `mcp_execution_core::helper_protocol::ResultSource`
(`NFR-COM-034`, #676), used by `ToolCall::result_source`; this crate does not re-export it. A `Transport` variant
this crate does not know (the enum is `#[non_exhaustive]`) is rejected with `Error::InvalidArgument`.

## 13. See Also

- [[../core/spec]] — `ServerConfig`/security validation this crate re-checks
- [[../codegen/spec]] — consumer of `ServerInfo`/`ToolInfo`
- [[../decisions/ADR-529-rmcp-3-5-latest-promotion-revisit]] — handshake
  protocol-version decision and revisit gate
- [[../server/spec#introspect_server]] — MCP-tool-level wrapper around this crate
- [[#11. Script-First Requirements]] — freshness hints, shared connect step; [[#10. `Session` and `discover` (as built)]] and [[#9. Annotation Capture (#568)]] — implemented
- [[../cli/spec]] — the tool-call path that reuses the shared connect step
- [[../NFR-mcp-execution-2026-07-27#12. 1.0 Contract Requirements]] — 1.0 API, wire-format, CLI and release contract
