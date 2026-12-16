# Build Emulsion

## First build

Install [Rust with rustup](https://doc.rust-lang.org/book/ch01-01-installation.html), Git with SHA-256 support and the tools for your system.

| System | Requirements |
| --- | --- |
| macOS | Xcode Command Line Tools. Run `xcode-select --install`. |
| Windows | Rust’s MSVC toolchain and Visual Studio Build Tools with **Desktop development with C++** and a Windows SDK. |
| Linux | Bash, a C compiler and a linker (`sudo apt install build-essential` on Debian or Ubuntu). The app needs OpenGL and X11 or Wayland. |

Open a new terminal and get the source.

```sh
git clone https://github.com/adrian-stepien/emulsion.git
cd emulsion
```

Run the build command for your system. The first build downloads the [Rust toolchain](../rust-toolchain.toml) and dependencies.

| System | Build | Run |
| --- | --- | --- |
| macOS | `./build.sh` | `open dist/Emulsion.app` |
| Windows | `.\build.cmd` | `.\dist\emulsion.exe` |
| Linux | `./build.sh` | `./dist/emulsion` |

The scripts build for your current OS and CPU. Quit any copy running from `dist/` before rebuilding. The [macOS build](../scripts/package-macos.sh) uses an ad hoc signature for local use. It skips Developer ID signing and notarisation.

Open **About Emulsion → Third-party licences** to read the notices offline. The macOS bundle also keeps a copy in Resources. On Linux and Windows, include `dist/THIRD-PARTY-NOTICES.txt` alongside the executable when sharing a build.

## GitHub Actions

[Build](https://github.com/adrian-stepien/emulsion/actions/workflows/build.yml) runs on pushes to `master` and when you open, reopen or update a pull request. Pushing to a feature branch with an open PR triggers just the PR build. To test a branch before opening a PR, choose **Run workflow** and select the branch.

On pushes to `master` and pull requests, Apple Silicon runners build both Mac executables in parallel, cross-compiling the Intel version. Offline tests run on Apple Silicon, Windows x64 and Linux x64 with optimisation disabled for the test binaries.

Manual runs and version tags also test on an Intel Mac and run fully optimised tests on all four platforms. The packaged apps always use the release build. Tests that move film stay local.

Download a package and `SHA256SUMS` from **Artifacts** on the run page. GitHub keeps them for seven days.

| Platform | Package |
| --- | --- |
| macOS (Apple Silicon and Intel) | `Emulsion-macOS-universal.dmg` |
| Windows x64 | `Emulsion-Windows-x64.zip` |
| Linux x64 | `Emulsion-Linux-x64.tar.gz` |

Every run checks both Mac architectures and combines them into one universal app.

On macOS, run `shasum -a 256 Emulsion-macOS-universal.dmg`. On Linux use `sha256sum`, or use `Get-FileHash` in PowerShell on Windows. Compare the result with the matching line in `SHA256SUMS`.

### Draft a release

Push a tag such as `v0.1` or `v0.1.1` to rebuild that commit on all four platforms. A tag like `v0.2-beta.1` marks the draft as a pre-release.

**About Emulsion** shows the tag without the leading `v`, followed by the short commit ID. The Mac bundle uses the numeric part of the same version. Branch and local builds use the nearest reachable version tag. With no tags, the app uses the Cargo version and omits a zero patch number.

Once all checks pass, [Draft release](https://github.com/adrian-stepien/emulsion/actions/workflows/release.yml) attaches the three packages, checksums and generated notes to a GitHub draft. Review the notes and download the packages before choosing **Publish release**. The workflow leaves publication to you.

## Troubleshooting

| Problem | Fix |
| --- | --- |
| Missing `cargo` or `rustc` | Reopen your terminal and run `rustup show` in the project folder. |
| Missing `link.exe` on Windows | Check the C++ tools and SDK in Visual Studio Installer. |
| Permission denied on `./build.sh` | Run `chmod +x build.sh scripts/package-macos.sh`. |
| Linux folder picker won’t open | Check the [XDG desktop portal and file chooser](https://docs.rs/rfd/latest/rfd/). |
| Scanner missing | Close other scanner apps and click **Refresh**. Check [WinUSB](https://docs.rs/nusb/latest/nusb/#windows) on Windows or [USB permissions and udev rules](https://docs.rs/nusb/latest/nusb/#linux) on Linux. |

For scanner errors, see [Diagnostics](scanning.md#diagnostics).

## Development

Open the [sample scan](Emulsion-Sample.dng) without connecting to a scanner.

```sh
cargo run --locked --manifest-path desktop/Cargo.toml -- docs/Emulsion-Sample.dng
```

Run the desktop and scanner library tests from the repository root.

```sh
cargo test --locked --release --manifest-path desktop/Cargo.toml
cargo test --locked --release --manifest-path nkscan/Cargo.toml --features tiff-output --lib
```

After changing desktop dependencies or Cargo features, run `python3 scripts/notices.py` with Python 3.9 or newer. Run `python3 scripts/notices.py --check` to verify the [licence notices](../desktop/THIRD-PARTY-NOTICES.txt) before a release. Building the app requires no Python installation.

### SA-21 positioning tests

These tests move the film and scan at 4000 dpi. Close Emulsion and load a strip with a detailed image. Run one test at a time.

```sh
NKSCAN_TEST_FILM=slide cargo test --locked --release --manifest-path nkscan/Cargo.toml --test hardware sa21_ -- --ignored --test-threads=1 --nocapture
```

Use `NKSCAN_TEST_FILM=negative` for colour negatives. The default is slide. Each test picks a frame near the middle with enough travel for its moves. Add `NKSCAN_TEST_FRAME=2` before `cargo` to test frame 2 specifically. If that frame lacks room, the test stops. The single-line test needs a measured position on each side.

[Sample generator](../desktop/examples/sample.rs) · [nkscan CLI](../nkscan/README.md) · [Python](../nkscan/PYTHON.md)
