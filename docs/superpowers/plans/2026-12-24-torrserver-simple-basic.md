# Simple TorrServer Basic login Implementation Plan

> Use test-driven development, verify before publication, and keep the work isolated from production.

**Goal:** One familiar endpoint + Basic credentials; secure streaming even when native players cannot pass Basic.

**Architecture:** The compatibility router automatically mints file-scoped expiring URLs; an optional Lampa bridge resolves them locally using the authenticated file listing, preserving the original preload and playback dispatch. Native REST authentication and scheduler remain unchanged.

**Tech Stack:** Rust Axum, existing authenticated signing/streaming, JavaScript and Node tests.

**Spec:** docs/superpowers/specs/2026-12-24-torrserver-simple-basic.md

## Review focus
- Credentialless file/hash/query swapping, incorrect Basic, unauthorized management, malformed and expired capability, HTTP and cross-site.
- Normal Basic streaming, optional prebuffer, seek/Range/HEAD, native signed/Bearer unaffected.
- Lampa filename escaping, base URL with or without prefix, settings changes, same host/different port or path, no token to an unrelated origin, normal TorrServer fallback.
- Use only a local synthetic fixture; no real media fetching.

## Steps
1. Add failing Rust handler/gate and local HTTP integration tests for exact-file Basic-issued relative link and error cases, then implement.
2. Add failing Node tests for the actual Lampa Torserver bridge contract, then implement the narrow client adapter; automatically consume links only at media dispatch, with no creds read/logged.
3. Document install at private proxy root/normal URL and source-level compatibility. Existing /torrserver mount stays canonical internally.
4. Run Node tests, HTTP Rust tests, format and Clippy on pinned CI toolchain, independently inspect diff and sign-off; publish only separate branch/PR.
