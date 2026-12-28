# music_control


https://github.com/user-attachments/assets/51b24876-2cf4-4fe8-b7e0-7ceef42aed83


Native Windows 10/11 floating music control overlay written in Rust (Win32 GDI + SMTC + Core Audio + UI Automation).

## Hotkeys

| Action | Default |
| :--- | :--- |
| Play / Pause | `Win + P` |
| Next | `Win + .` |
| Previous | `Win + ,` |
| Volume Up / Down | `Win + >` / `Win + <` |
| Search (YouTube Music / SoundCloud) | `Win + /` |
| Toggle Overlay | `Win + Shift + M` |

## Search

1. Detects active playback domain (YouTube Music or SoundCloud; defaults to YouTube Music).
2. `Win + /` opens the search bar. Press `Enter` to list results.
3. Select with `Up` / `Down`, press `Enter` to close the currently playing music tab and open the selected track. `Esc` cancels.

## Configuration

Auto-generated at `.\config.toml` (or `--config <path>`). See [config.example.toml](config.example.toml) for colors, font (`JetBrainsMono NF`, `10px`), layout, positioning, opacity, and hotkeys.

## Build & Test

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```
