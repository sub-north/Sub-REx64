# Windows x64 PE synthetic gate fixture

`fixture.c` is byte-identical to `benchmarks/windows-x64-pe/fixture.c` from the upstream Zword repository ([sai2fast/zword](https://github.com/sai2fast/zword), Apache License 2.0), also used by Zword-based SubNano gate harnesses.

- SHA-256 of `fixture.c`: `64d7445fe49e1a76f471b5934777979ec6f3ded63ec1261b4a4fc29b72992350`
- Contains six synthetic math/loop/switch/store exports (`zAdd`, `zMix`, `zSumTo`, `zLoop`, `zSwitch`, `zStore`) and no game code.
- Used by `sub-nano-rust pe fixture-check` and the `pe_tools` live MSVC unit test.
