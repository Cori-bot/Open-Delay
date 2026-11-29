# Contributing

Issues, pull requests and forks are welcome. Contributions are accepted under the project [license](LICENSE), with no copyright transfer.

## Setup

Windows x64, Visual Studio C++ build tools, WebView2, Rust 1.93+, Node.js 24+, Python 3.13. Build steps are in the [README](README.md#build-from-source); [CLAUDE.md](CLAUDE.md) lists every check command and the repository layout.

## Before a pull request

Run what CI runs (`.github/workflows/checks.yml`):

```powershell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
npm --prefix ui run lint
npm --prefix ui test
npm --prefix ui run build
python -m unittest discover -s scripts -p "test_*.py"
```

Also run the plugin checks (`npm --prefix integrations/streamdeck test`) and the browser tests (`test:app`, `test:updates`, `test:overlay:live`) when you touch them.

- Describe the behavior before and after, with a scenario others can check.
- Add a test for any protocol, timeline, capacity or concurrency fix.
- For media changes, state codecs, GOP, delay and limits of your local test. Never use a real stream key or broadcast to a platform from an automated test.
- Never capture a user's screen in tests.

## Style

- Follow `cargo fmt` and the existing ESLint setup. Keep changes small and focused.
- UI strings are bilingual: use `t('fr', 'en')`.
- Stream keys must never be stored or logged. An error on one route must never be swallowed or silently affect another.
- A partially implemented codec must be refused or clearly flagged, never presented as protected.

## Licensing of contributions

Do not add code, images, logos, fonts or other assets that you have no right to distribute under this project's license, or that come from a work whose license conflicts with it (for example a license that does not allow the sale restriction). Check the license of every new dependency, and record any adapted third-party component in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

Do not commit local artifacts (`.local/`, media files, tokens, session data, signing keys).
