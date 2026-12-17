# rustyMTP

A fast, native Rust + [GPUI](https://gpui.rs) (Taffy layout, Metal GPU rendering) alternative to [OpenMTP](https://github.com/ganeshrvel/openmtp), paired with a standalone, zero-C-dependency, WebUSB/WASM-compatible `rusty-mtp` protocol crate.

## Highlights

- **Compact & Flexible File Explorer:** Starts compact (`12.5px` font, `14px` list icons, `26px` row height) instead of oversized rows and icons. Live controls for density presets (`Ultra-Compact`, `Compact`, `Comfortable`, `Spacious`), independent font/icon sizing, toggleable & resizable columns (`Size`, `Modified`, `Kind`), List/Grid views, and Dark/Light themes — persisted to `~/Library/Application Support/rustymtp/config.toml` on macOS.
- **Native GPUI Dual-Pane UI:** Resizable split divider, single/dual-pane layout, swap panes, storage switcher (Internal / SD Card), instant directory caching, inline folder creation/rename/delete, and virtualized `uniform_list` scrolling.
- **Bidirectional Transfers & Queue:** Drag-and-drop or `F5` / `Cmd+Shift+C` between Mac and Device, recursive folder transfers, `>4 GiB` file support, progress/speed/ETA tracking, cancellation, and `Rename` / `Overwrite` / `Skip` conflict handling.
- **Reusable `rusty-mtp` Crate:** Pure-Rust MTP/PTP implementation built on `nusb` (works natively and on `wasm32-unknown-unknown` via WebUSB). See [crates/rusty-mtp/README.md](crates/rusty-mtp/README.md).

## Workspace Layout

- `crates/rusty-mtp` — standalone, WASM-ready MTP protocol + `nusb` + `MockTransport` crate
- `crates/rusty-mtp-app` — pure-GPUI desktop application (`rustymtp` binary)
- `packaging/macos` — `Info.plist` and macOS `.app` bundle builder

## Quick Start

### Run the Desktop App

```bash
# Connect your Android phone in "File Transfer / MTP" mode and run:
cargo run -p rusty-mtp-app

# Or launch with the built-in mock Android device (no hardware needed):
cargo run -p rusty-mtp-app -- --mock
```

### Build a macOS `.app` Bundle

```bash
./packaging/macos/bundle.sh
```

### Run CLI Smoke-Test Examples (`rusty-mtp`)

```bash
cargo run -p rusty-mtp --example ls
cargo run -p rusty-mtp --example pull -- DCIM/Camera/IMG_0001.jpg ./IMG_0001.jpg
cargo run -p rusty-mtp --example push -- ./photo.jpg Download

# Offline mock mode:
cargo run -p rusty-mtp --example ls --features mock -- --mock
```

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Tab` | Switch active pane |
| `Up` / `Down` | Move selection (`Shift` extends selection) |
| `Enter` | Open folder / reveal local file / copy device file |
| `Backspace` / `Cmd+Up` | Go to parent folder |
| `Cmd+[` / `Cmd+]` | Back / Forward |
| `F5` / `Cmd+Shift+C` | Transfer selected items to opposite pane |
| `Cmd+F` | Filter current pane |
| `Cmd+L` | Edit local path |
| `Cmd+N` | Create folder |
| `F2` | Rename selected item |
| `Cmd+Backspace` | Delete selected items |
| `Cmd+.` | Toggle hidden files |
| `Cmd+R` | Refresh active pane |
| `Cmd+=` / `Cmd+-` / `Cmd+0` | Zoom font & icons in / out / reset |

## macOS USB Troubleshooting (`ptpcamerad`)

macOS automatically launches `ptpcamerad` when an Android phone or camera connects, which can claim exclusive USB access and block MTP apps. If `rustyMTP` reports the USB interface is busy:

1. Quit **Image Capture**, **Photos**, and **Preview**.
2. Run `killall ptpcamerad` (or `sudo killall ptpcamerad`) in Terminal and click **Retry**.
