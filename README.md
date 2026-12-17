<div align="center">

# Leetcord

Client mod for Discord Project Phoenix (Windows x64).

[![Status](https://img.shields.io/badge/status-in%20development-f59e0b?style=flat-square)](#)
[![Platform](https://img.shields.io/badge/Windows-x64-1f2233?style=flat-square&logo=windows&logoColor=7aa2f7)](#)
[![Author](https://img.shields.io/badge/by-99f9-1f2233?style=flat-square&logo=github&logoColor=f7768e)](https://github.com/99f9)

</div>

> Still in development — no public release yet.

Adds a **Leetcord** tab directly inside Discord Phoenix's User Settings at runtime (no files patched on disk).

Tested on Discord Phoenix `2.0.35785.0` (Stable), `2.0.36292.0` (Canary), and Beta `0.1.0.2208` ([sunbird.tools](https://sunbird.tools)).

## Plugins

| Plugin | Status | Description |
|---|---|---|
| **Phoenix Stereo** | Working | 510 kbps stereo mic with full DSP suite, true stereo Mic Test, and stereo Ogg/Opus Voice Messages |
| **Message Logger** | Working | Keeps deleted and edited messages visible locally |
| **Fake Mute & Deafen** | Working | Appear muted/deafened while still talking and hearing |
| **Follow User** | Working | Auto-follow a selected user across voice channels |
| **Silent Typing** | Working | Hide your typing indicator |
| **Silent Call** | Working | Start calls without ringing other participants |
| **No Telemetry** | Working | Block Discord analytics, metrics, and Sentry |
| **Platform Spoofer** | Working | Spoof your platform live (Web, Mobile, Console, VR) |
| **Proxy** | Working | Route all Discord traffic through an HTTP/HTTPS/SOCKS4/SOCKS5 proxy |

Also supports custom native `.dll` plugins (`sdk/`, zero dependencies) with shadow-copy hot-reload in `%LOCALAPPDATA%\Leetcord\plugins\`.

## Install

**From Releases**: download **`LeetcordSetup.exe`** from [Releases](https://github.com/99f9/leetcord/releases/latest) and run it.

The installer automatically downloads the latest `leetcord.exe` and `leetcord_hook.dll` from the latest GitHub Release, installs them to `%LOCALAPPDATA%\Leetcord`, registers silent auto-start with Windows, and starts the background watcher. Re-run `LeetcordSetup.exe` anytime to **Install**, **Update**, change target Discord Phoenix builds, or **Remove**.

Open Discord Phoenix and go to **Settings -> Leetcord**.

**From source** (requires [Rust](https://rustup.rs)):

```powershell
git clone https://github.com/99f9/leetcord.git
cd leetcord
cargo build --release --workspace
.\target\release\LeetcordSetup.exe
```

<details>
<summary><strong>Stereo Mic Setup</strong> (for Phoenix Stereo)</summary>

1. **Windows Sound Settings** (`mmsys.cpl` -> Recording -> your mic -> Properties -> Advanced): set **2 channel, 48000 Hz** and turn off **Audio Enhancements**.
2. **Discord Settings -> Voice & Video**: set Input Profile to **Custom**, disable **Noise Suppression**, **Echo Cancellation**, **AGC**, and **Auto Input Sensitivity**, and enable **Bypass System Audio Input Processing**.

</details>

<details>
<summary><strong>CLI & Manual Build</strong></summary>

```powershell
cargo build --release --workspace
```

Flags for `leetcord.exe`: `--watch` (auto-attach saved/selected builds), `--channels <list>` (`stable,canary,ptb,beta,all`), `--stable-only`, `--all-channels`, `--console` (show logs), `--discord <path>`, `--verify [path]`, `--check-update`, `-V`.

</details>

---

<div align="center">
Made by <a href="https://github.com/99f9"><strong>99f9</strong></a><br>
<sub>Vibe coded: yes</sub>
</div>
