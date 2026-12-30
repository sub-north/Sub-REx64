# Gate result unit-test fixture

Authentic recorded output of Zword's `windows-x64-pe-recompile-and-compare` gate on the synthetic C fixture exports (`zAdd`, `zMix`, `zSumTo`, `zLoop`, `zSwitch`, `zStore`), recorded 2026-12-17.

- Original file SHA-256 (both archived copies matched): `661516693673c30a03aca173c497c366881eb36ecb467a325e6f280560e4e595`
- Only change from the recorded file: five distinct local absolute path strings (`fixture_source`, `fixture_dll`, `binaries.*.path`) were replaced with relative paths so no personal user directory appears in the public repository. All SHA-256 digests, timings, ratios, behavior rows, measurements, and pass/fail flags are unchanged (verified by recursive JSON comparison).
- Purpose: hermetic input for `harness.rs` unit tests (gate parsing, selection matrix, and dashboard HTML rendering). It is not cited as a Sub-REx64 release benchmark.

`selection.json` and `selection_table.inc` are the corresponding recorded Python `subnano/select.py` outputs (path strings stripped of local user prefixes) used for the Rust-vs-Python selection parity unit test.
