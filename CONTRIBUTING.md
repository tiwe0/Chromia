# Contributing to Chromia

Thanks for contributing to **Chromia**. This guide covers local setup, code
conventions, DCO sign-off, and verification gates. AI coding assistants should
also read [`AGENTS.md`](AGENTS.md) (mirrored by [`GEMINI.md`](GEMINI.md)).

## Code of Conduct & Scope

- This project follows the [Contributor Covenant Code of Conduct](CODE_OF_CONDUCT.md).
  Report violations privately via a GitHub Security Advisory on
  `tiwe0/Chromia` or by emailing **contact@ivory.cafe**.
- Before filing a feature request or PR, read [`SCOPE.md`](SCOPE.md). Per-vendor
  anti-bot bypass solvers are strictly out of scope for this repository.

## Getting Set Up

```bash
git clone https://github.com/tiwe0/Chromia
cd Chromia
cargo build --workspace
cargo test --workspace -- --test-threads=1 --skip connect_invalid_host
```

### Prerequisites

- **Rust 1.91+** (MSRV, **Rust 2024** edition).
- **C/C++ toolchain**: `clang` or `gcc`, `cmake`, and `libclang`/LLVM headers
  (required by `boring-sys2` / `bindgen`).
- **Linux**: `libfontconfig1-dev` and `libfreetype6-dev` (for `skia-safe`;
  macOS uses CoreText and Windows uses DirectWrite).
- **Optional (`--features webgl-render`)**: `OSMesa` (`libosmesa6-dev` on
  Debian/Ubuntu).
- **Disk & first build**: First build downloads a ~130 MB prebuilt V8 static
  library (cached for subsequent offline builds); allow ~15 GB for build
  artifacts.
- **Stack size & test threads**: `.cargo/config.toml` sets
  `RUST_MIN_STACK=67108864` (64 MiB) for V8. Because V8 isolates are
  per-thread, always run Cargo tests with `-- --test-threads=1`. Pass
  `--skip connect_invalid_host` when running in offline environments without
  DNS.

## Workspace Layout

The root Cargo workspace builds 3 crates; Python and Node.js bindings are
standalone workspaces excluded from root `cargo build --workspace`:

| Path | Package / Artifact | Role |
| --- | --- | --- |
| `crates/chromia` | `chromia` (`rlib`) | Core engine: DOM, HTML/CSS, Taffy layout, V8 158 native WebIDL, BoringSSL networking, stealth, multi-tab host, CDP. |
| `crates/chromia_manager` | `chromia-manager` | REST (`/api/v1`) + WebSocket (`/ws`) control plane + opt-in `--features debug` `/ui`. |
| `crates/chromia_mcp` | `chromia-mcp` | Stdio JSON-RPC 2.0 MCP server (16 tools). |
| `crates/chromia_py` + `python/` | `chromia` (PyO3 `abi3-py38`) | Standalone Python SDK workspace (`pip install chromia`). |
| `crates/chromia_node` + `node/` | `chromia-browser` (`napi-rs`) | Standalone Node.js / TypeScript SDK workspace (`npm install chromia-browser`). |

## Workflow & DCO Sign-Off

1. Branch off `main` using `feat/<topic>`, `fix/<topic>`, `docs/<topic>`, or
   `chore/<topic>`.
2. Use Conventional Commits (`feat:`, `fix:`, `docs:`, `chore:`, `refactor:`,
   `perf:`, `test:`, `build:`, `ci:`) and **sign off every commit with DCO**:
   ```bash
   git commit -s -m "fix(net): clarify proxy error redaction"
   ```
3. Run all applicable verification gates before opening a PR:

```bash
# Root workspace
cargo fmt --all -- --check
cargo clippy --all-targets --workspace -- -D warnings
cargo clippy --all-targets -p chromia -p chromia_manager --features chromia/debug,chromia_manager/debug -- -D warnings
cargo test --workspace -- --test-threads=1 --skip connect_invalid_host
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace
cargo deny check all
taplo fmt --check Cargo.toml crates/chromia_py/Cargo.toml crates/chromia_node/Cargo.toml pyproject.toml deny.toml

# Python SDK (standalone workspace)
python3 -B -m unittest -v python/tests/test_sugar.py
cargo clippy --manifest-path crates/chromia_py/Cargo.toml -- -D warnings

# Node.js SDK (standalone workspace)
node --test node/tests/sdk.test.mjs
cargo clippy --manifest-path crates/chromia_node/Cargo.toml -- -D warnings
```

> Prebuilt `v8 158.1.0` links directly into `-shared` `cdylib` artifacts
> (`chromia_py` / `chromia_node`) across macOS, Windows, and Linux
> `x86_64`/`aarch64` (glibc) without `V8_FROM_SOURCE=1`. On Linux, install
> `libfontconfig1-dev`, `libfreetype6-dev`, `cmake`, `clang`, and
> `libclang-dev` (plus `patchelf` when packaging wheels with `maturin`).

## Code Style & Modularity Rules

See [`AGENTS.md`](AGENTS.md) for the full contributor contract:
- **800-line hard cap per source/test file**: Split responsibilities cleanly
  into focused submodules instead of growing monoliths; never delete comments,
  docstrings, or formatting to dodge the limit.
- **Zero warnings**: `clippy -D warnings` and `rustdoc -D warnings` gate CI.
  `clippy::allow_attributes_without_reason = "deny"` is enforced workspace-wide
  — bare `#[allow(...)]` fails CI; remove dead code rather than suppressing it.
- **Zero JS polyfills under `crates/chromia/src/`**: WebIDL surfaces are
  implemented 100% natively in Rust/V8 with zero `globalThis` / `Symbol.for`
  stealth leakage.
- **No `unsafe` without a `// SAFETY:` invariant**, and never log captured
  payloads, cookies, or proxy credentials.
- **Dependency policy**: Third-party crates must pass `deny.toml` (permissive
  licenses only, no unknown advisories, `crates.io` sources only).

## Releasing (Maintainers)

Both PyPI (`chromia`, `.github/workflows/pypi.yml`) and npm (`chromia-browser`
+ 5 platform packages, `.github/workflows/npm.yml`) publish automatically via
GitHub Actions **OIDC Trusted Publishing** with provenance attestations, and
GitHub Releases ship 5-platform `chromia-manager` + `chromia-mcp` binaries
(`.github/workflows/release.yml`). Keep all version manifests synchronized (`Cargo.toml`, `pyproject.toml`,
`crates/chromia_py/Cargo.toml`, `python/chromia/__init__.py`,
`crates/chromia_node/Cargo.toml`, `crates/chromia_node/src/lib.rs`,
`node/index.cjs`, `node/package.json`, `node/npm/*/package.json`,
`docs/api/openapi.yaml`, `docs/api/ws-schema.json`, and `CHANGELOG.md`).

## License

By contributing, you agree that your contributions may be dual-licensed under
the **GNU Affero General Public License v3.0 or later (`AGPL-3.0-or-later`)**
([`LICENSE`](LICENSE)) and the **Commercial / OEM License**
([`COMMERCIAL_LICENSE.md`](COMMERCIAL_LICENSE.md)), matching the project
licensing model, unless explicitly stated otherwise in your PR. Upstream
`browser_oxide` MIT and Apache-2.0 notices are preserved verbatim in
[`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
