# Belvedere RP

**Pour jouer :** va dans [Releases](../../releases/latest), télécharge `Belvedere.exe` et lance-le. Il installe le jeu tout seul au premier démarrage, puis se met à jour à chaque nouvelle version.

Ce dépôt contient le code source (pour les développeurs). Le programme prêt à lancer se trouve uniquement dans les Releases.

---

# larp

[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue.svg)](LICENSE)

An open-source Xbox Series (GDK) compatibility and translation runtime for Windows x64, running user-supplied GDK titles natively on D3D12.

**This repository contains no game files, proprietary executables, assets, or SDK binaries.** You must supply your own legally obtained GDK title directory. This project is not affiliated with or endorsed by any console manufacturer, title developer, or publisher.

## Belvedere RP

Fork de larp avec un mode RP multijoueur (jusqu'à 4 joueurs) : serveur `apps/rp-server`, pseudos au-dessus des joueurs, chat en jeu, création de personnage.

- Télécharger : `Belvedere.exe` dans les [Releases](../../releases) (vérifiable avec `SHA256SUMS.txt`).
- Compiler : `cargo build --release -p larp -p rp-server`.
- Publier une release : `tools\belvedere-release.ps1 -Version vX.Y.Z -Notes "..."` (nécessite `gh auth login`).

Le launcher Belvedere est fourni en binaire dans les releases ; son code source n'est pas publié pour l'instant.

---

## Documentation

| Guide | What It Covers |
|---|---|
| **[Releases & Packaging](docs/releases.md)** | The universal Windows package, the v0.6.0 cache upgrade, SHA-256 verification |
| **[Setup, Quick Start & Save Migration](docs/setup-and-quickstart.md)** | Runtime folder structure, `nv-profile`, VRAM presets (`series-s` vs `series-x`), laptop iGPU selection, save transfers |
| **[Troubleshooting, Exit Codes & Crash Diagnostics](docs/troubleshooting-and-crashes.md)** | Fixes for `0x887A0005` / `-2005270523`, AMD driver faults, VRAM exhaustion, assertion exits, audio and Wine workarounds |
| **[Controls, Mouse & Keyboard, DualSense & Plugins](docs/controls-and-input.md)** | Raw Input mouse capture, default keyboard bindings, custom [`controls.example.ini`](docs/controls.example.ini), native DualSense USB/BT, `mods\` plugin loader |
| **[FAQ](docs/faq.md)** | Memory architecture, ray tracing and resolution defaults, 8 GB VRAM tuning, building from source |
| **[CLI & Environment Variables Reference](docs/environment-variables.md)** | Every `larp.exe` command and `LARP_*` environment switch |

---

## Quick Start

1. Extract the **v0.6.0 universal Windows x64 package** from [Releases](docs/releases.md) into a new folder.
2. Open `larp-launcher.exe`, select your Xbox Series (GDK) title folder and choose a hardware profile. `launcher.cmd` also supports setup and play.
3. The launcher selects `bin\larp-znver5.exe` on AMD Zen 5 or `bin\larp.exe` on other supported x86-64-v3 CPUs. For NVIDIA shader heap setup and dual-GPU systems, see the [quick-start guide](docs/setup-and-quickstart.md).
4. Wait for `cache-v06\` to warm on the first launch. **Performance → Memory mode** offers **Auto** and **Low RAM**. Press **F10** for the Quick Side Panel or **Shift+F10** for the Classic Menu.

If upgrading from v0.5.x, copy your data and configuration into the new folder and leave the old shader cache behind. See the [upgrade instructions](docs/releases.md#upgrading-from-v05x).

---

## Fast Self-Diagnosis

*(Full tables and diagnostics in **[docs/troubleshooting-and-crashes.md](docs/troubleshooting-and-crashes.md)**.)*

| Symptom / Error | Cause & Fix |
|---|---|
| **`exit -2005270523`** (`0x887A0005` Device Removed) | On NVIDIA, run `.\bin\larp.exe nv-profile --mb 2048` (or `1024`) from **Admin PowerShell**. On 8–12 GB cards, use `series-s.cmd` and set `stream_budget = 2500` in `options.ini`. |
| **`exit -1073741819`** (`0xC0000005` on AMD Radeon) | If the fault is in `amdxc64.dll` during shader compilation, update to the newest AMD driver/package and clear the active `cache-v06\` folder before relaunching. |
| **`exit -1073740791`** (`WaterTarget: no host copy`) | Wrong GPU or out of VRAM. Force `Larp\bin\larp.exe` to **High Performance** in Windows Graphics Settings, launch `series-s.cmd`, and set `stream_budget = 2000` in `options.ini`. |
| **`exit -2147483645`** (`0x80000003` title assertion) | Verify your title directory is complete and undamaged, and remove any unsupported `resolution = ...` override from `data\<title_id>\settings.ini`. |
| **`Error: no replacement shaders`** | Run `larp.exe` inside a complete `Larp\bin\` package alongside `shader-replace\`, `dlss\`, and `fsr\` via `series-s.cmd` / `series-x.cmd`. |
| **Input does not respond at startup** | Wait for the pipeline compilation bar to reach 100%. For DualSense controllers, close Steam Input and DS4Windows if they intercept HID access. |
| **Customizing controls or migrating saves** | Edit the bundled `bindings.ini` or use **F10 → Controls**. For saves, copy both `saves\` and `storage\` into `Larp\data\<title_id>\` ([guide](docs/setup-and-quickstart.md#4-migrating-saves-between-installations)). |

---

## Reporting Bugs (`larp zip-logs`)

Generate a sanitized log archive (your Windows username is automatically stripped):

```powershell
& "C:\path\to\Larp\bin\larp.exe" zip-logs
```

Attach `Larp\logs\larp-logs-*.zip` along with your GPU, driver version, CPU, RAM, OS/Proton version, and console profile (`series-s` / `series-x`).

---

## Core Features

- **GDK / Xbox Series Translation Runtime:** PE image loader, GDK HLE modules (`xgameruntime`, DirectStorage, XGameSave, audio/Opus/XMA2), D3D12X-to-D3D12 GPU translation, and RDNA-to-DXIL shader compiler with persistent adapter/driver-scoped PSO caches.
- **10-Language UI Localisation (`--lang` / `LARP_LANGUAGE` / `F10` Menu):** English, Deutsch, Français, Español, Polski, Português (Brasil), Русский, Türkçe, 简体中文, and 繁體中文.
- **Mouse & Keyboard + Live `F10 → Controls` Editor (`LARP_CONTROLS=auto|mnk|pad`):** Raw Input mouse capture, direct 1:1 mouse camera, mixed input by default, and custom `bindings.ini`.
- **Native DualSense / DualSense Edge / DualShock 4 HID** (USB & Bluetooth) with rumble, lightbar (`LARP_DS_LIGHTBAR`), adaptive triggers (`LARP_DS_TRIGGERS=1`), USB actuator and speaker audio, and live PlayStation / PC / Xbox prompts (`LARP_PROMPTS=auto|playstation|keys|xbox`).
- **Upscalers, Frame Generation & HDR:** DLSS, FSR, XeSS, DittoSR, MVFG, NVIDIA Streamline FG (`LARP_FG_BACKEND=streamline`), Reflex, Anti-Lag 2, HDR10 (`LARP_HDR=1`) with RenoDX tone-mapping conventions, and built-in RTX 40 3x–6x DLSS Multi Frame Generation unlock (#101).
- **Built-in Tools:** `larp nv-profile` (NVIDIA shader heap configuration), `larp zip-logs` (sanitized log packager), startup hardware/driver advisor, and a generic `mods\` `.dll`/`.asi` plugin loader.

---

## Building from Source

Requirements: Windows 10/11 x64 (or Linux cross-compile toolchain), Rust (`stable`), Visual Studio 2022 C++ Build Tools, and Windows 10/11 SDK (`dxc.exe`).

```powershell
$env:RUSTUP_TOOLCHAIN = 'stable'
cargo test --workspace
cargo build --release -p larp
# Copy target\release\larp.exe into your Larp\bin\ folder
```

See **[CONTRIBUTING.md](CONTRIBUTING.md)** for PR rules and CI checks.

---

## Attribution & License

Built upon upstream open-source Xbox Series / GDK compatibility-layer work and community contributions licensed under **GNU GPL v3.0 or later** (`GPL-3.0-or-later`). Third-party open-source libraries and redistributable SDKs used by builds (such as Microsoft D3D12 Agility SDK, SDL3, libdeflate, libopus, RenoDX, AMD FidelityFX SDK, and NVIDIA DLSS/Streamline) are documented in [`packaging/frontier-launcher/THIRD-PARTY.txt`](packaging/frontier-launcher/THIRD-PARTY.txt).

Licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE).
