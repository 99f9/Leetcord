<div align="center">

# Leetcord

Discord Project Phoenix client mod for Windows x64.

[![Release](https://img.shields.io/github/v/release/99f9/leetcord?style=flat-square&color=5865f2)](https://github.com/99f9/leetcord/releases/latest)
[![Platform](https://img.shields.io/badge/Windows-x64-1f2233?style=flat-square&logo=windows&logoColor=7aa2f7)](#)
[![Author](https://img.shields.io/badge/by-99f9-1f2233?style=flat-square&logo=github&logoColor=f7768e)](https://github.com/99f9)

Supports **Stable**, **Canary**, **PTB**, and **Legacy Beta**.

</div>

## Plugins

| Plugin | Description |
|---|---|
| **Phoenix Stereo** | 510 kbps stereo mic with DSP, stereo Mic Test, and stereo Voice Messages |
| **Stereo Screenshare Audio** | Up to 510 kbps fullband CELT stereo screenshare audio with gain, width, and presets |
| **Message Logger** | Keeps deleted and edited messages visible locally with edit diffs |
| **Fake Mute & Deafen** | Show as muted/deafened to others while still talking and hearing |
| **Follow User** | Auto-follow a user across voice channels |
| **Silent Typing** | Hide your typing indicator |
| **Silent Call** | Start DM/Group calls without ringing others |
| **No Telemetry** | Block Discord analytics, metrics, and Sentry |
| **Platform Spoofer** | Spoof your platform live (Web, Mobile, Console, VR) |
| **Proxy** | Route Discord traffic through an HTTP/HTTPS/SOCKS4/SOCKS5 proxy |
| **Custom DNS** | Resolve Discord DNS via DNS.SB, Quad9, Mullvad, Cloudflare, Google, or custom IP/DoH |

Custom native `.dll` plugins are supported via [`sdk/`](sdk/) and hot-reloaded from `%LOCALAPPDATA%\Leetcord\plugins\`.

## Install

1. Download and run **[LeetcordSetup.exe](https://github.com/99f9/leetcord/releases/latest)**.
2. Select your Discord Phoenix build(s) and click **Install**.
3. Open Discord and go to **Settings -> Leetcord**.

Re-run `LeetcordSetup.exe` anytime to update, change target builds, or uninstall.

## Build from Source

Requires [Rust](https://rustup.rs):

```powershell
git clone https://github.com/99f9/leetcord.git
cd leetcord
cargo build --release --workspace
.\target\release\LeetcordSetup.exe
```

<details>
<summary><strong>Stereo Mic Setup</strong> (Phoenix Stereo)</summary>

1. **Windows Sound** (`mmsys.cpl` -> Recording -> your mic -> Properties -> Advanced): set **2 channel, 48000 Hz** and disable **Audio Enhancements**.
2. **Discord -> Voice & Video**: set Input Profile to **Custom**, disable **Noise Suppression**, **Echo Cancellation**, **AGC**, and **Auto Input Sensitivity**, and enable **Bypass System Audio Input Processing**.

</details>

<details>
<summary><strong>CLI Flags</strong> (<code>leetcord.exe</code>)</summary>

`--watch`, `--channels <stable,canary,ptb,beta,all>`, `--stable-only`, `--all-channels`, `--console`, `--discord <path>`, `--verify [path]`, `--check-update`, `-V`

</details>

---

<div align="center">
Made by <a href="https://github.com/99f9"><strong>99f9</strong></a><br>
<sub>Vibe coded: yes</sub>
</div>
