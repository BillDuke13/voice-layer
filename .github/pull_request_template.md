<!-- Keep the summary concise; put deep rationale in commits or docs. -->

## Summary

<!-- One or two sentences describing the user-visible change. -->

## Changes

-

## Verification

Run the authoritative verification chain locally with Rust 1.100+ and pnpm 12+ / Node.js 22+. Check each item or explain any skip.

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `cargo run -p voicelayerd -- --export-openapi /tmp/voicelayerd.v1.yaml && diff -u openapi/voicelayerd.v1.yaml /tmp/voicelayerd.v1.yaml`
- [ ] `pnpm --dir apps/desktop typecheck && pnpm --dir apps/desktop test && pnpm --dir apps/desktop build`
- [ ] `shellcheck scripts/*.sh`
- [ ] Manual check of the affected runtime path

## Linked issue

<!-- e.g. Closes #123 -->

## Breaking changes

<!-- Public API, CLI flags, config schema, or OpenAPI changes and migration steps. -->

## Risks and follow-ups

<!-- Platform-specific behavior, known gaps, or follow-up work. -->
