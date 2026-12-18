# rustyMTP

A fast, pure-Rust + [Rune](https://github.com/anomalyco/rune) (Taffy layout, Metal GPU rendering) alternative to [OpenMTP](https://github.com/ganeshrvel/openmtp), paired with a standalone, zero-C-dependency, WebUSB/WASM-compatible `rusty-mtp` protocol crate and a live browser edition.

**Live WebUSB / WASM Demo:** [https://www.decompile.tools/rustyMTP/](https://www.decompile.tools/rustyMTP/) ([Instant Mock Demo](https://www.decompile.tools/rustyMTP/?mock=1))  
*(Connect a real Android phone over WebUSB in Chrome/Edge/Brave/Opera, or try the built-in Mock Android device in any browser.)*

### Dark Mode
![rustyMTP Mock Android Connection (Dark Mode)](docs/screenshot-mock-dark.png)

### Light Mode
![rustyMTP Mock Android Connection (Light Mode)](docs/screenshot-mock-light.png)

## Highlights

### Native macOS Desktop Explorer (`rusty-mtp-app`)
- **Compact, Customizable Explorer:** Defaults to a crisp compact density (`12.5px` font, `14px` icons, `26px` rows) inside the unified **`⚙ Settings`** menu (`Cmd+,`), with live presets (`Ultra-Compact`, `Compact`, `Comfortable`, `Spacious`), independent font/icon sizing, vector folder icons, List & Grid views, and toggleable/resizable Finder-style columns (`Name`, `Size`, `Date Modified`, `Kind`).
- **Unified Settings & Update Checker:** Configure `Auto` Light/Dark/System theme, opt-in **`Show Mock Device option`** (off by default, or launch with `--mock`), and automatic startup GitHub Releases update checking directly from **`⚙ Settings`** or **`Check for Updates…`**.
- **Native macOS Craft:** Full macOS menu bar (`rustyMTP`, `File`, `Edit`, `View`, `Window`), standard shortcuts, right-click context menus on files/folders/empty pane space, and Finder drag-and-drop directly onto Device folders.
- **Places Sidebar & Ergonomic Navigation:** Collapsible `Places` sidebar (Mac shortcuts + Android `DCIM/Camera`, `Download`, `Pictures`, `Music`, `Documents`), full UTF-8 inline text editing (`Filter`, `Path Bar`, `New Folder`, `Rename` with `Cmd+A/C/X/V` & word jump/delete), middle-ellipsis truncation, and hover tooltips.
- **Reliable Transfers & Sync:** Transfer queue with Pause/Resume, per-row Retry / Retry Failed, progress/speed/ETA tracking, completion notifications, and `Rename` / `Overwrite` / `Skip` / `Skip if Same Size` conflict policies.
- **macOS Device Ergonomics:** Debounced USB hot-plug detection (`nusb::watch_devices()`), Android lock-screen detection (`Refresh Storages`), and a one-click **Stop `ptpcamerad` & Retry** recovery button when macOS claims the USB interface.

### Reusable Protocol Core (`rusty-mtp`) & WASM Browser App (`rusty-mtp-web`)
- **Pure-Rust MTP/PTP Stack:** Built on `nusb` (works natively and on `wasm32-unknown-unknown` via WebUSB) with zero C/libusb dependencies. See [crates/rusty-mtp/README.md](crates/rusty-mtp/README.md).
- **High-Throughput & Spec-Compliant Transfers:** 4-deep `256 KiB` pipelined USB Bulk IN/OUT transfers, real mid-transfer USB `CancelRequest` (`0x64`) + `GetDeviceStatus` (`0x67`), `>4 GiB` file support (`0xFFFF_FFFF` sentinel), and ZLP handling.
- **Fast Listings, Timestamps & Resume:** Streaming directory listings (`GetObjectPropList` fast path + 50-item batched `GetObjectHandles` fallback), `DateModified` preservation on upload and download, and resumable partial downloads via `GetPartialObject` / `GetPartialObject64` (`0x95C1`).
- **In-Browser WebUSB Explorer:** Static frontend under `web/` powered by `crates/rusty-mtp-web` compiled to WebAssembly, deployed automatically to GitHub Pages.

## Workspace Layout

- `crates/rusty-mtp` — Standalone, `std::fs`-free, WASM-ready MTP protocol + `nusb` + `MockTransport` crate
- `crates/rusty-mtp-app` — Native [Rune](https://github.com/anomalyco/rune) dual-pane desktop application (`rustymtp` binary)
- `crates/rusty-mtp-web` — `wasm-bindgen` WebUSB + Mock browser bindings crate
- `web/` — Zero-bundler static HTML/CSS/JS frontend for the WASM WebUSB explorer
- `packaging/macos/` — `Info.plist`, app icon, and `.app` bundle builder script
- `.github/workflows/pages.yml` — Automated GitHub Pages WASM build and deploy workflow
- `.github/workflows/release.yml` — Automated macOS `.dmg` / `.zip` GitHub Release build on version bump or `v*` tag

## Quick Start

### Download Prebuilt macOS App (GitHub Releases)

Grab the latest prebuilt Apple Silicon `.dmg` or `.zip` from [GitHub Releases](https://github.com/VorticonCmdr/rustyMTP/releases/latest), drag `rustyMTP.app` to `/Applications`, and clear macOS quarantine on first launch (ad-hoc signed):

```bash
xattr -dr com.apple.quarantine /Applications/rustyMTP.app
```

> **Automated Releases:** Bumping `version` under `[workspace.package]` in [Cargo.toml](Cargo.toml) on `main` (or pushing a `v*` tag) automatically builds, signs, packages, and publishes a new macOS release via [release.yml](.github/workflows/release.yml).

### 1. Run the Native Desktop App

```bash
# Connect your Android phone in "File Transfer / MTP" mode and run:
cargo run -p rusty-mtp-app

# Or launch with the built-in mock Android device (no hardware needed):
cargo run -p rusty-mtp-app -- --mock

# Mock mode in Device-Only view (hides local Mac panes/places):
cargo run -p rusty-mtp-app -- --mock --device-only

# Regenerate README mock screenshots (Dark & Light) via Rune headless snapshotting:
cargo run -p rusty-mtp-app --features devtools -- --snap docs/screenshot-mock-dark.png --scene mock-device --size 1280x780 --scale 2 --chrome
cargo run -p rusty-mtp-app --features devtools -- --snap docs/screenshot-mock-light.png --scene mock-device-light --size 1280x780 --scale 2 --chrome
```

### 2. Build & Install the macOS `.app` Bundle

```bash
./packaging/macos/bundle.sh
cp -R target/release/bundle/rustyMTP.app /Applications/

# If copying to another Mac via AirDrop/download, clear quarantine if prompted:
xattr -dr com.apple.quarantine /Applications/rustyMTP.app
```

### 3. Build & Preview the WASM WebUSB App Locally

Requires [`wasm-pack`](https://rustwasm.github.io/wasm-pack/installer/) and the `wasm32-unknown-unknown` Rust target (`rustup target add wasm32-unknown-unknown`):

```bash
wasm-pack build crates/rusty-mtp-web --target web --release --out-dir ../../web/pkg
python3 -m http.server -d web 8080
# Open http://localhost:8080 (WebUSB works on localhost and HTTPS)
```

### 4. Run CLI Smoke-Test Examples (`rusty-mtp`)

```bash
cargo run -p rusty-mtp --example ls
cargo run -p rusty-mtp --example pull -- DCIM/Camera/IMG_0001.jpg ./IMG_0001.jpg
cargo run -p rusty-mtp --example push -- ./photo.jpg Download

# Offline mock mode:
cargo run -p rusty-mtp --example ls --features mock -- --mock
```

## Keyboard Shortcuts (Desktop App)

| Shortcut | Action |
| --- | --- |
| `Tab` | Switch active pane |
| `Up` / `Down` / `Left` / `Right` | Move selection (`Left`/`Right` in Grid view; `Shift` extends selection) |
| `Enter` | Open folder / reveal local file / download device file |
| `Backspace` / `Cmd+Up` | Go to parent folder |
| `Cmd+[` / `Cmd+]` | Back / Forward |
| `F5` / `Cmd+Shift+C` | Transfer selected items to opposite pane |
| `Cmd+F` | Filter current pane |
| `Cmd+L` | Edit current path bar |
| `Cmd+N` | Create folder |
| `F2` | Rename selected item |
| `Cmd+Backspace` | Delete selected items |
| `Cmd+.` | Toggle hidden files |
| `Cmd+R` | Refresh active pane |
| `Cmd+B` | Toggle Places sidebar |
| `Cmd+=` / `Cmd+-` / `Cmd+0` | Zoom font & icons in / out / reset |

## macOS USB Troubleshooting (`ptpcamerad`)

macOS automatically launches `ptpcamerad` when an Android phone or camera connects, which can claim exclusive USB access and block MTP apps.

- **In `rustyMTP` Desktop:** Click the **Stop `ptpcamerad` & Retry** button directly in the device error banner.
- **In Terminal (or before connecting via WebUSB in Chrome):**
  ```bash
  killall ptpcamerad
  ```
  *(Quit **Image Capture**, **Photos**, and **Preview** first if macOS respawns it.)*

## Verification Commands

```bash
cargo test --workspace
cargo check -p rusty-mtp --target wasm32-unknown-unknown
cargo check -p rusty-mtp --no-default-features
cargo check -p rusty-mtp-web --target wasm32-unknown-unknown
```

## License

Dual-licensed under `MIT OR Apache-2.0`.
