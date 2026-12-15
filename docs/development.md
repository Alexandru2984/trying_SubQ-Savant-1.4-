# Development, build and testing

## Toolchain

`rust-toolchain.toml` pins **Rust 1.100.0**, the same toolchain upstream GPUI 0.3.0 uses in its
own `rust-toolchain.toml`. rustup installs it automatically for this project without changing
the global default toolchain. `Cargo.toml` declares the same effective MSRV (`rust-version =
"1.100"`): although HardwareScope's own code could compile on older compilers, the GPUI 0.3.0
dependency requires the toolchain upstream builds with, so advertising an older MSRV would be
inaccurate.

Do not use `RUSTC_BOOTSTRAP` or inject unstable feature attributes. GPUI 0.3.0 compiles normally
on the pinned stable toolchain.

```bash
rustup show            # shows the active toolchain for this directory
rustc --version        # expect 1.100.0
```

## Native dependencies (Ubuntu/Debian)

```bash
sudo apt install build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-dev \
  libxcb1-dev libwayland-dev libvulkan-dev libfontconfig-dev libssl-dev cmake
```

GPUI renders through the GPU at runtime; a working Vulkan driver is required to open a window.
X11 and Wayland are both supported by GPUI's default features.

## Commands

```bash
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked --release
```

On constrained machines limit parallelism:

```bash
CARGO_BUILD_JOBS=4 cargo build
```

## Testing strategy

| Layer | Approach |
| --- | --- |
| Parsers | Pure functions fed synthetic `/proc`, `/sys` text and temporary sysfs fixtures |
| Calculations | Delta-based CPU, disk, network, memory, battery and RAPL tests including resets and wraparound |
| Collectors | Fixture directories via `tempfile`, including malformed values, negative temperatures and permission-shaped errors |
| Storage | In-memory and temporary SQLite databases; migration, retention, cascade deletion, interrupted recovery, corrupt-file rejection |
| Reports | HTML escaping, CSV formula injection, path/identifier redaction, JSON validity |
| Benchmarks | Millisecond-scale bounded runs, cancellation and file-cleanup assertions |
| Alerts | Hysteresis, minimum duration, cooldown, low-battery direction |
| UI state | Navigation, search, filtering, favorites, hiding, sorting, persisted preferences |
| Localization | EN/RO key parity, non-empty values, diacritics |

Rules:

- Tests never require root, a GPU vendor, a physical NVMe or the developer's desktop.
- Fixture hardware is never reported as independently verified physical hardware.
- Assertions are never weakened to make a test pass; a failing assertion indicates a defect or
  an incorrect expectation that must be explained.
- Benchmarks in tests run for milliseconds, never full-load stress.
- No test reads personal files or touches the real application profile.

## GPUI interaction tests

`gpui` is also a dev-dependency with the official `test-support` feature. Tests in
`src/app.rs` (`#[cfg(test)] mod gpui_tests`) use `#[gpui::test]`, `TestAppContext`,
`add_window_view`, debug selectors, simulated clicks and simulated text input. They assert the
resulting application state (navigation, theme/language, search filtering, favorites, sensor
groups, dashboard layout, GPU selection, benchmark configuration, alert creation, directory
chooser responses and profile-ownership write refusal).

They never touch the real profile: the test constructor uses no sampling engine, no storage
and a temporary settings path, and `profile_owned` is false so persistence is refused.

```bash
cargo test --bin hardwarescope
```

## What is not automated

- GPUI pixel-level visual quality and layout aesthetics. The application is launched for
  startup smoke verification and inspected manually; interaction semantics are tested, pixels
  are not.
- Behavior of hardware that is not present on the development machine. Vendor collectors are
  verified with fixtures and reported as unverified on real hardware.
- Graphical startup in CI, which has no display server. CI runs the headless collector smoke
  test instead and documents this limitation.

## Continuous integration

`.github/workflows/ci.yml` runs on pushes and pull requests to `main` on Ubuntu:

1. Install native GPUI build dependencies.
2. Use `rust-toolchain.toml` through rustup.
3. `cargo fmt --all -- --check`
4. `cargo check --locked --all-targets`
5. `cargo clippy --locked --all-targets -- -D warnings`
6. `cargo test --locked`
7. `cargo run --locked -- collectors` (headless collector smoke test)
8. `cargo build --locked --release`

No `continue-on-error`, no hidden skips and no privileged hardware access.

## Style and dependencies

- `cargo fmt` governs formatting; clippy warnings are errors.
- English comments, identifiers, documentation and commit messages.
- Add a dependency only when it replaces substantial, risky or non-trivial code.
- Keep `Cargo.lock` committed for reproducible application builds.
- Any `unsafe` block must be narrowly justified; the only one in the project is the
  `sysconf(_SC_PAGESIZE)` call used for page-counter conversion.

## Accessibility review (0.5.0)

Reviewed in code and with automated checks:

- Navigation entries and chips expose an accesskit `Button` role and an accessible
  label; the search field has a visible accent focus border.
- WCAG AA contrast for primary, muted, accent and danger text on the background
  and surfaces is asserted for both themes in a unit test.
- Charts expose axis labels, a multi-series value tooltip and explicit gaps
  instead of relying on color.
- Severity is shown as text as well as color.

Implemented since: keyboard traversal with activation for navigation, action/primary
buttons and filter chips (`focusable` + `tab_stop`, Enter/Space reuse the click
callback); a reusable `TextInput` with Unicode, selection, Home/End and app-scoped
clipboard; and GPUI `EntityInputHandler` with UTF-16 ranges, real shaped-line text
bounds, focus registration, composition marking, commit and cancel.

Not verified: screen-reader output and behavior with a real IME engine, and no
accessibility-standard conformance is claimed.

Concrete limitations:

- Accesskit roles and labels are attached to navigation, chips and primary controls, but the
  GPUI test platform exposes no screen-reader bridge that a test could assert against, and
  driving Orca against the personal desktop would be desktop automation, which is prohibited.
- IME composition, commit and cancel are exercised through `EntityInputHandler` with simulated
  calls; no real input-method engine is available in the test environment.
