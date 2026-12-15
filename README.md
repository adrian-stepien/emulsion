# Emulsion

[![Build on master](https://github.com/adrian-stepien/emulsion/actions/workflows/build.yml/badge.svg?branch=master)](https://github.com/adrian-stepien/emulsion/actions/workflows/build.yml?query=branch%3Amaster)
[![Draft release](https://github.com/adrian-stepien/emulsion/actions/workflows/release.yml/badge.svg)](https://github.com/adrian-stepien/emulsion/actions/workflows/release.yml)

<img align="right" width="96" src="desktop/assets/Emulsion.png" alt="Emulsion icon">

Emulsion is a desktop app for Nikon Coolscan film scanners. Save the original 16-bit scan with infrared to adjust dust removal later without rescanning.

## Try it without a scanner

Choose **Open sample scan** on the [welcome screen](docs/emulsion-welcome.png). Zoom to **100%** on the scratch above the mountains in the [sample DNG](docs/Emulsion-Sample.dng?raw=1). Switch between **Before ICE** and **After ICE**, then turn on [Repairs](docs/emulsion-repairs.png) to see which pixels changed.

## Build Emulsion

Open the latest successful [build of master](https://github.com/adrian-stepien/emulsion/actions/workflows/build.yml?query=branch%3Amaster) and [download the package for your system](docs/building.md#github-actions). The Mac DMG works on Apple Silicon and Intel.

[Install the build tools](docs/building.md#first-build), then run the command for your system from the repository root.

| System | Build | Output |
| --- | --- | --- |
| macOS | `./build.sh` | `dist/Emulsion.app` |
| Windows | `.\build.cmd` | `dist\emulsion.exe` |
| Linux | `./build.sh` | `dist/emulsion` |

## Credits and licences

[Emulsion](docs/emulsion-about.png) by Adrian Stepien is based on [nkscan 0.21.1](https://github.com/activexray/nkscan/tree/v0.21.1) ([`084fd96`](https://github.com/activexray/nkscan/commit/084fd9687219a6884344f35778ab72095a77b95e)) by Kira Shila and contributors.

The code is available under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE). Emulsion is independent of Nikon Corporation.
