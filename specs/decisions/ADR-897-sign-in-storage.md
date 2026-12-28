---
aliases:
  - ADR-897
  - sign-in storage
tags:
  - sdd
  - decision
  - security
  - introspector
created: 2026-12-28
status: accepted
decided: 2026-12-28
related:
  - "[[../constitution]]"
  - "[[../introspector/spec]]"
  - "[[../core/spec]]"
---

# ADR-897: Storage of Sign-In Records

> [!important]
> Decision record for #897, a stage of #787 (OAuth sign-in for remote MCP servers).
>
> **Status: accepted.** The storage layer is in `mcp-introspector`, with no operating system store yet (#898) and no
> user-visible change.

## 1. Context

A sign-in leaves tokens that must survive the process (FR-006), be bound to the server URL they were issued for
(FR-007) and be shared safely by concurrent processes (NFR-REL-001). They must not sit in plaintext files, environment
variables or configuration. The secret stores of the operating systems limit the size of one item and offer no
transaction over several items.

## 2. Decision

- **Where.** `SignInStore<S: SecretStore>` in `mcp-introspector`, `#[doc(hidden)]`. The secret goes to `S`; only a
  non-secret index is a file. The adapters of the operating system stores are #898. Without a usable store sign-in is
  refused: there is no file fallback.
- **Key.** SHA-256 of the parsed URL without its fragment. A changed URL is another server.
- **Index.** Per key, `<dir>/<hex>.json` (`0600`, replaced by rename) and `<dir>/<hex>.lock` (`0600`, never deleted),
  where `<dir>` is `sign-in` below the state root; a linked state root or `sign-in` is refused before a change (#938).
  No file is shared by two servers. The index holds `version`, `state` (`incomplete`, `signed_in` with its slot,
  `unreadable`) and the origin (scheme, host, port), never userinfo, path or query, which can be secret. #900 can list
  signed-in servers from it. Two servers of one origin look alike there; a friendlier name would be a new field.
- **Slots and parts.** Two slots per key. A secret is split into at most 32 parts of at most 2048 bytes; part 0 holds
  the number of parts and the SHA-256 of the secret, is written first and deleted last.
- **Save** writes the slot the index does not name, reads it back, replaces the index, syncs the directory and only then
  deletes the old slot.
- **Lock.** Every change takes the key's lock and reads the entry again. The wait ends after 15 s with `Busy`. Reads
  take no lock unless the parts do not match the index. The operations take the held lock as a value, so #901 can renew
  a token under one lock.

The exact contracts are in [[../introspector/spec]].

## 3. Consequences

- After a crash of the process at any step, a read gives the old secret, the new one or "not signed in", never a mix.
- After a power loss the same holds on Unix, as far as the secret store itself is durable. Windows cannot sync a
  directory this way: the entry may become `Unreadable` and need a new sign-in.
- A failure after the switch keeps the old parts until the next save and is logged, not returned.
- A part removed by another program reads as "not signed in". Sign-out deletes every possible part of both slots, so it
  leaves no orphan.
- A file system without working advisory locks, or index files edited by another program, are not supported.
- An index of a newer version is neither read nor changed, so it cannot be signed out with an older binary.

## 4. Alternatives

- **One item per secret.** Simplest, but the item size limits of the stores are below the size of a set of tokens.
- **One slot, overwritten in place.** A crash between two parts leaves a mix that only a new sign-in repairs.
- **An encrypted file as a fallback.** Its key would need the same protection as the tokens.
- **One index file for all servers.** Every sign-in would contend for one lock and one file.

## 5. Post-Quantum Cryptography

This stage uses only SHA-256 and adds no gap. Residual risks of the whole sign-in feature:

- Token signatures are chosen by the authorization server and are generally classical.
- A peer without post-quantum TLS negotiates a classical key exchange (#864).
- The browser leg of the authorization flow is outside this project's control.
- The Linux Secret Service session uses a classical Diffie-Hellman exchange over the local session bus (#903).
- A script run by the user has the user's privileges and can read the credential store. Keeping secrets out of logs,
  output and script environments does not by itself stop hostile code.

Not a cryptographic risk, but accepted for #898: on macOS an item is readable by any program of the user, so that a new
build stays signed in.

## 6. Unsalted Record Names (#930)

The record key is an unsalted SHA-256 of the whole URL, so whoever sees a record name can test a guess of the URL
offline. **Accepted as a residual risk; no salt is added.**

- A test succeeds only for someone who can guess the whole URL, secret parts of its userinfo and query included. A short
  secret in an otherwise known URL is the case at risk.
- A salt would have to be stored beside the names it protects, so it does not help against a reader of the state
  directory, and losing it would orphan the secrets in the store of the operating system.
- **Binding for #898:** names and labels of items in an operating system store hold only the digest, the slot and the
  part, never the URL or the origin.
- The decision is cheap to reopen only until #900 ships: a salt added later orphans the existing records.
