<!-- What this changes and why. Link the issue it fixes, if any. -->

## How it was tested

<!-- Commands run, platforms, devices. -->

## Checklist

- [ ] `make check` passes (strict clippy, every test, the no-default-features build)
- [ ] `CHANGELOG.md` has an entry under `## [Unreleased]` for a user-visible change
- [ ] A change to `.github/size-baseline` or `.github/perf-baseline` is explained in the commit message
- [ ] A new dependency: its size and memory cost are measured, it sits behind an opt-in feature if it adds weight, and its license passes `cargo deny check` and `make licenses`
- [ ] Docs follow the code: `docs/` for behaviour, `docs/openapi.yaml` for the HTTP API, `PRIVACY.md` for what is stored or sent over the network
- [ ] TV app changes: `make tv-test` passes, and the change was tried on a device or emulator
