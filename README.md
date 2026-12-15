# Emulsion

[![Build on master](https://github.com/adrian-stepien/emulsion/actions/workflows/build.yml/badge.svg?branch=master)](https://github.com/adrian-stepien/emulsion/actions/workflows/build.yml?query=branch%3Amaster)
[![Draft release](https://github.com/adrian-stepien/emulsion/actions/workflows/release.yml/badge.svg)](https://github.com/adrian-stepien/emulsion/actions/workflows/release.yml)

<img align="right" width="96" src="desktop/assets/Emulsion.png" alt="Emulsion icon">

Emulsion is a desktop app for Nikon Coolscan film scanners. Scan a roll, compare exposures and adjust dust removal later from a 16-bit DNG with infrared.

Tested on macOS with a **Nikon Super Coolscan 5000 ED (LS-5000 ED)** and the **SA-21** strip adapter. [Hardware tests and other Coolscan models](docs/scanning.md#tested-hardware)

[Features](#features-at-a-glance) · [Try the sample](#try-it-without-a-scanner) · [Build](#build-emulsion) · [Scanning guide](docs/scanning.md) · [File formats](docs/formats.md)

![A harbour slide in Capture with Hybrid ICE selected and six frames in the filmstrip](docs/emulsion-filmstrip.png)

*Six archived slides replayed in Capture. Frame 3 is saved. Frames 2 and 6 are queued at 4000 dpi.*

## Features at a glance

| Feature | In Emulsion |
| --- | --- |
| [Filmstrip and focus](docs/scanning.md#filmstrip-and-focus) | Detect frames, fine-tune their position one pixel at a time and pick a focus point. |
| [Scanner settings](docs/scanning.md#scanner-settings) | Find frames, focus or preview on insertion. Use a quick RGB preview and keep infrared for the final scan. Save a log for each batch. |
| [Roll view](docs/scanning.md#roll-view) | Browse previews across strips. Restore edits and [resume an interrupted queue](docs/scanning.md#interrupted-scans) after reopening the app. |
| [Dual exposure](docs/scanning.md#dual-exposure) | Choose +2 EV or let Adaptive select +1 EV, +2 EV or a single scan. Compare both passes on the LS-5000. |
| [Independent RGB](docs/scanning.md#independent-rgb) | Meter slide colours separately on the LS-5000. Independent RGB and Adaptive are experimental and off by default. |
| [Multisampling](docs/scanning.md#sampling-and-dual-exposure) | Average up to 16 readings per line to reduce scanner noise. |
| [Two-line readout](docs/scanning.md#sampling-and-dual-exposure) | Scan slides and negatives faster with the LS-5000 and SA-21 at 4000 dpi and 1×. Infrared is optional. |
| [Raw histogram](docs/scanning.md#histogram) | Check each RGB channel for clipping across the full frame or the centre 90%. |
| [Digital ICE](docs/scanning.md#change-ice-after-scanning) | Choose Normal, Fine or [Hybrid](docs/scanning.md#normal-vs-hybrid) in Capture, review or batch export. Hybrid adds experimental scratch repair at 4000 dpi. |
| [Positive preview](docs/formats.md#choosing-a-capture-format) | View a positive on screen. Keep the DNG and TIFF negative for Negative Lab Pro. |
| [16-bit output](docs/scanning.md#roll-setup) | Save DNG, TIFF or both. Choose RGB or RGB + IR for DNGs, set the next file number and split formats into folders. |
| [Batch TIFF export](docs/scanning.md#batch-tiff-export) | Choose ICE once for a folder of scans. Also works with [SilverFast HDRi DNGs](docs/formats.md#silverfast-hdri-dng) and [VueScan RGBI TIFFs](docs/formats.md#vuescan-rgbi-tiff). |
| [Scanner and calibration](docs/scanning.md#scanner-information-and-calibration) | Check the adapter and firmware, inspect CCD shading corrections and compare blank film scans for banding. |

## Scanned slides

| [Dual exposure](docs/scanning.md#compare-the-two-passes) | [ICE repairs](docs/scanning.md#change-ice-after-scanning) |
| --- | --- |
| [![A coastal slide with a pass map and matching shadow crops](docs/emulsion-passes.png)](docs/emulsion-passes.png) | [![The repair overlay on a harbour slide with a Ferris wheel](docs/emulsion-repairs.png)](docs/emulsion-repairs.png) |
| **Compare +2 EV** shows the base exposure, longer exposure and merge at the same point in the trees. | **After ICE → Repairs** marks Hybrid’s changes to Normal in mint. [Compare the sky and Ferris wheel at 3×](docs/scanning.md#normal-vs-hybrid). |

## Try it without a scanner

Choose **Open sample scan** on the [welcome screen](docs/emulsion-welcome.png) or open the [sample DNG](docs/Emulsion-Sample.dng?raw=1). This synthetic slide includes two exposures, infrared, dust and a scratch.

## Scan a roll

1. Choose [**New roll…**](docs/scanning.md#roll-setup), pick a folder and select your film type.
2. Insert the strip in the SA-21 and click **Find frames**.
3. Tick the frames you want. Use the arrows to centre each one, then click **Scan**.

For colour negatives and E-6 slides, start with **DNG + TIFF**, **RGB + IR** and **Normal** ICE. You’ll get the original scan and a cleaned TIFF. Negatives stay negative in both files.

[Mounted slides and FH-3](docs/scanning.md#ma-21-and-fh-3) · [Capture settings](docs/scanning.md#capture-settings) · [Troubleshooting](docs/scanning.md#troubleshooting)

## Work with existing scans

Drag files onto the window or choose **Open scans…**.

- Open a DNG with infrared from Emulsion, nkscan or [SilverFast HDRi](docs/formats.md#silverfast-hdri-dng) to remove dust and export a 16-bit TIFF.
- Clean [raw VueScan RGBI TIFFs](docs/formats.md#vuescan-rgbi-tiff) individually or in batches. Emulsion saves new copies and keeps the originals.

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
