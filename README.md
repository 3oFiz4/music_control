# music-control

A lightweight, low-memory native Windows 10 & 11 floating music control overlay written in Rust using pure Win32 GDI, Windows SMTC (`GlobalSystemMediaTransportControls`), and Core Audio APIs.

## Features

- **Ultra-low memory overhead**: Pure Win32 layered topmost popup window (`WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED`) with zero browser/Electron/GPU framework overhead and an event-driven message loop.
- **Global Hotkeys** (intercepted cleanly via `WH_KEYBOARD_LL`, supporting `Win+*` combos, standalone hardware media keys, and `Ctrl`/`Alt`/`Shift`/`Fn`, all configurable):
  | Action | Default Hotkey |
  | :--- | :--- |
  | Play / Pause toggle | `Win + P` |
  | Next track | `Win + .` |
  | Previous track | `Win + ,` |
  | Volume Up / Down | `Win + >` (`Win+Shift+.`) / `Win + <` (`Win+Shift+,`) |
  | Music Search | `Win + /` |
  | Show / Hide Overlay | `Win + Shift + M` |
- **Domain-Aware Music Search & Tab Replacement (`Win + /`)**:
  1. Detects whether background playback is on **YouTube Music** or **SoundCloud** (defaults to **YouTube Music** if nothing is playing).
  2. Transforms the top bar into a focused search bar with the detected domain's icon.
  3. Type any track description and press `Enter` to list matching tracks.
  4. Navigate with `UpArrow` / `DownArrow` and press `Enter` to dismiss the overlay, remove the currently playing music tab (via Windows UI Automation without disturbing other tabs), and open the newly selected track (`Escape` cancels).
- **Compact & Fully Configurable**: Defaults to a tight 300px-wide layout using **JetBrainsMono NF (10px)**; every color, font, size, anchor, offset, opacity, auto-hide timeout, and hotkey is configurable via TOML.

## Configuration

On first launch, `music-control` automatically generates a default config at:

```text
%APPDATA%\music-control\config.toml
```

You can also pass a custom path via CLI:

```powershell
music-control.exe --config path\to\config.toml
```

See [config.example.toml](config.example.toml) for all available options (`[colors]`, `[font]`, `[position]`, `[hotkeys]`, `[behavior]`).

## Building & Testing

```powershell
# Format check
cargo fmt --all -- --check

# Strict linter
cargo clippy --all-targets -- -D warnings

# Security & unit tests
cargo test

# Optimized release build
cargo build --release
```

## Security

- Strict HTTPS allowlist (`music.youtube.com`, `soundcloud.com`) enforced before launching any URL via `ShellExecuteW` (never invokes `cmd.exe` or PowerShell).
- Rejects protocol smuggling (`file://`, `javascript:`, `cmd:`, `ms-msdt:`), embedded credentials, raw path traversal (`..`), and control/whitespace characters.
- Bounded HTTP response reads (2 MiB cap), bounded config file reads (64 KiB cap), and clamped layout/font dimensions.
