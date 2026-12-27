# Security Policy

## Supported Versions

| Version | Supported          |
| ------- | ------------------ |
| 0.13.x  | :white_check_mark: |
| 0.12.x  | :x:                |
| 0.11.x  | :x:                |
| 0.10.x  | :x:                |
| 0.9.x   | :x:                |
| 0.8.x   | :x:                |
| 0.7.x   | :x:                |
| 0.6.x   | :x:                |

Only the latest minor line receives security fixes. This table is updated as part of each release.

## Verifying Release Binaries

Release archives carry a build provenance attestation (releases after 0.13.0); the README shows how to verify it.

The attestation is signed through Sigstore with a classical ECDSA signature, which is not post-quantum secure. It shows where an archive was built as long as that signature scheme holds.

## MCP Registry Entry

The entry in the official MCP Registry is published by the release workflow. The registry authenticates the publisher with classical signatures only (RS256 and Ed25519), which are not post-quantum secure ([#886](https://github.com/bug-ops/mcp-execution/issues/886)). The entry names the crate to install; the crates themselves are published separately.

## Reporting a Vulnerability

https://github.com/bug-ops/mcp-execution/security/advisories/new
