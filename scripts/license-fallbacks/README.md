# Supplemental upstream license texts

Some crates declare an SPDX license in Cargo but omit standalone license text files from their `.crate` archives.
They are bundled here so the third-party notices generator fails closed on any unverified dependency rather than shipping an incomplete notice file.
Same `name@version` key convention and structure as `sai2fast/zword` (`licenses/cargo/fallbacks.json`, Apache-2.0).

- For all entries except `mac@0.1.1`, files were downloaded unmodified from the upstream repository at the `.cargo_vcs_info.json` commit (except `seahash`, whose commit raw URL returned 404 on GitLab and whose file came from GitLab `master`; see `provenance_note`).
- Standard Apache-2.0 license appendix boilerplate (`Copyright [yyyy] [name of copyright owner]`) is part of the canonical Apache license text.
- `sources.json` records the exact SHA-256 and provenance note/source URL for every file in `fallbacks.json`.

| Package | Files | SHA-256(s) |
| --- | --- | --- |
| `accesskit@0.24.1` | `accesskit__0.24.1__LICENSE-MIT.txt`, `accesskit__0.24.1__LICENSE-APACHE.txt` | `23f18e03dc49df91...`, `62c7a1e35f564068...` |
| `accesskit@0.25.2` | `accesskit__0.25.2__LICENSE-MIT.txt`, `accesskit__0.25.2__LICENSE-APACHE.txt` | `23f18e03dc49df91...`, `62c7a1e35f564068...` |
| `accesskit_consumer@0.38.0` | `accesskit_consumer__0.38.0__LICENSE-MIT.txt`, `accesskit_consumer__0.38.0__LICENSE-APACHE.txt` | `23f18e03dc49df91...`, `62c7a1e35f564068...` |
| `accesskit_consumer@0.39.3` | `accesskit_consumer__0.39.3__LICENSE-MIT.txt`, `accesskit_consumer__0.39.3__LICENSE-APACHE.txt` | `23f18e03dc49df91...`, `62c7a1e35f564068...` |
| `accesskit_windows@0.34.0` | `accesskit_windows__0.34.0__LICENSE-MIT.txt`, `accesskit_windows__0.34.0__LICENSE-APACHE.txt` | `23f18e03dc49df91...`, `62c7a1e35f564068...` |
| `accesskit_windows@0.35.3` | `accesskit_windows__0.35.3__LICENSE-MIT.txt`, `accesskit_windows__0.35.3__LICENSE-APACHE.txt` | `23f18e03dc49df91...`, `62c7a1e35f564068...` |
| `gpui-kit@1.2.0` | `gpui-kit__1.2.0__LICENSE-APACHE.txt` | `d1b0449e5478c574...` |
| `lyon_geom@1.0.20` | `lyon_geom__1.0.20__LICENSE-MIT.txt`, `lyon_geom__1.0.20__LICENSE-APACHE.txt` | `80f275e90d799911...`, `216486f29671a426...` |
| `lyon_path@1.0.19` | `lyon_path__1.0.19__LICENSE-MIT.txt`, `lyon_path__1.0.19__LICENSE-APACHE.txt` | `80f275e90d799911...`, `216486f29671a426...` |
| `mac@0.1.1` | `mac__0.1.1__LICENSE-MIT.txt` | `e51bcf808c5b9a0f...` |
| `profiling-procmacros@1.0.18` | `profiling-procmacros__1.0.18__LICENSE-MIT.txt`, `profiling-procmacros__1.0.18__LICENSE-APACHE.txt` | `e64891b513617258...`, `6ee32466aaa72409...` |
| `profiling@1.0.18` | `profiling__1.0.18__LICENSE-MIT.txt`, `profiling__1.0.18__LICENSE-APACHE.txt` | `e64891b513617258...`, `6ee32466aaa72409...` |
| `rust-i18n-macro@4.2.4` | `rust-i18n-macro__4.2.4__LICENSE.txt` | `d6fde6c28ecbccfc...` |
| `rust-i18n-support@4.2.4` | `rust-i18n-support__4.2.4__LICENSE.txt` | `d6fde6c28ecbccfc...` |
| `rustpython-ast@0.4.0` | `rustpython-ast__0.4.0__LICENSE.txt` | `0dfeb72ba967794c...` |
| `rustpython-parser-core@0.4.0` | `rustpython-parser-core__0.4.0__LICENSE.txt` | `0dfeb72ba967794c...` |
| `rustpython-parser@0.4.0` | `rustpython-parser__0.4.0__LICENSE.txt` | `0dfeb72ba967794c...` |
| `seahash@4.1.0` | `seahash__4.1.0__LICENSE.txt` | `d81d3e7fa6757370...` |
| `svg_fmt@0.4.5` | `svg_fmt__0.4.5__LICENSE.txt` | `7e98bed7f100747a...` |
| `taffy@0.16.1` | `taffy__0.16.1__LICENSE.txt` | `f97daf1a0124413d...` |
| `tiktoken-rs@0.9.1` | `tiktoken-rs__0.9.1__LICENSE.txt` | `f7c6ddf9d84fd7b8...` |
| `tree-sitter-typescript@0.23.2` | `tree-sitter-typescript__0.23.2__LICENSE.txt` | `49bf33cf78ef5897...` |
| `unic-char-property@0.9.0` | `unic-char-property__0.9.0__LICENSE-MIT.txt`, `unic-char-property__0.9.0__LICENSE-APACHE.txt` | `23f18e03dc49df91...`, `a60eea8175145316...` |
| `unic-char-range@0.9.0` | `unic-char-range__0.9.0__LICENSE-MIT.txt`, `unic-char-range__0.9.0__LICENSE-APACHE.txt` | `23f18e03dc49df91...`, `a60eea8175145316...` |
| `unic-common@0.9.0` | `unic-common__0.9.0__LICENSE-MIT.txt`, `unic-common__0.9.0__LICENSE-APACHE.txt` | `23f18e03dc49df91...`, `a60eea8175145316...` |
| `unic-emoji-char@0.9.0` | `unic-emoji-char__0.9.0__LICENSE-MIT.txt`, `unic-emoji-char__0.9.0__LICENSE-APACHE.txt` | `23f18e03dc49df91...`, `a60eea8175145316...` |
| `unic-ucd-ident@0.9.0` | `unic-ucd-ident__0.9.0__LICENSE-MIT.txt`, `unic-ucd-ident__0.9.0__LICENSE-APACHE.txt` | `23f18e03dc49df91...`, `a60eea8175145316...` |
| `unic-ucd-version@0.9.0` | `unic-ucd-version__0.9.0__LICENSE-MIT.txt`, `unic-ucd-version__0.9.0__LICENSE-APACHE.txt` | `23f18e03dc49df91...`, `a60eea8175145316...` |

Full source URLs and complete SHA-256 hashes are in `sources.json`.
