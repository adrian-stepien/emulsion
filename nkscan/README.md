# nkscan in Emulsion

Emulsion builds its scanner driver from this folder. It’s based on [nkscan 0.21.1](https://github.com/activexray/nkscan/tree/v0.21.1) by Kira Shila and contributors.

## Build the command-line tool

To include Emulsion’s changes, install the CLI from `nkscan/` in this checkout.

```sh
cargo install --path . --locked --features cli --bin nkscan
```

For the Python bindings, see [Build nkscan for Python](PYTHON.md).

The CLI writes untagged scanner RGB. For `--film mono`, it saves the green channel as a greyscale TIFF.

## Example

Scan 6×6 negatives on a Coolscan 9000 with two samples per line and infrared. Lock exposure across the roll and follow the prompts to change strips.

``` bash
nkscan scan --lock-ae --samples 2 --ir --format 66
```

![demo gif](docs/demo.gif)

### Convert DNG masters offline

```sh
nkscan convert-hdri "/path/to/roll" \
  --output-dir "/path/to/tiffs" \
  --film negative --ice normal --gamma 2.2
```

Pass one DNG or a folder of DNGs. The converter writes 16-bit RGB TIFFs
with the original filenames and capture resolution. It checks for existing
outputs before starting and stops at the first error.

For nkscan masters, omit `--film`, `--ice` and `--gamma` to use the saved
film type, calibration, ICE strength, TIFF crop and gamma. For SilverFast
HDRi files, supply `--film`. The converter estimates calibration from the
saved scan when ICE is enabled.

Use `--ice off --gamma 1` to preserve the original RGB samples within the
exported area. Both formats keep the original film polarity.

## Options

<details>
<summary><code>nkscan scan --help</code></summary>

```
Perform a scan. Defaults to batch scanning with sensible defaults

Usage: nkscan scan [OPTIONS] [DEVICE]

Arguments:
  [DEVICE]
          The scanner to connect to. Optional, will default to the first found

Options:
      --basename <BASENAME>
          Where to write, as a path prefix. Each frame becomes <basename>_<n>.tiff, and its infrared mask <basename>_<n>_IR.tiff
          
          [default: scan]

      --unlock-wb
          Autoexpose per channel, taking the film's own cast off. The default for color negative, where that cast is the orange mask

      --lock-wb
          Autoexpose the channels as one, keeping the film's cast and the factory balance. The default for slide, Kodachrome and black and white

      --lock-ae
          Autoexpose the first frame and reuse that exposure across all frames

      --dpi <DPI>
          Resolution. Defaults to scanner maximum

      --log <LOG>
          Log verbosity: trace, debug, info, warn, error, or off
          
          [default: info]

      --samples <SAMPLES>
          Number of samples. Defaults to 1
          
          [default: 1]

      --superfine
          Singleline CCD mode. Only supported on multiline CCD scanners

      --frames <FRAMES>
          Which frame(s) to scan, comma separated. Defaults to all detected. Naming any stops after one holder rather than batching

      --ir
          Include the IR pass

      --clean
          Remove dust and scratches using the infrared channel

      --ice-quality <ICE_QUALITY>
          Enable Digital ICE at the specified quality. --clean uses Normal by default
          [possible values: normal, fine]

      --analog-gain <ANALOG_GAIN>
          LS-5000 master Analog Gain in EV (-2 to +2)

      --red-gain <RED_GAIN>
          LS-5000 red Analog Gain in EV (-2 to +2)

      --green-gain <GREEN_GAIN>
          LS-5000 green Analog Gain in EV (-2 to +2)

      --blue-gain <BLUE_GAIN>
          LS-5000 blue Analog Gain in EV (-2 to +2)

      --no-eject
          Don't eject at the end of the strip

      --thumbnail
          Keep the framing thumbnail as <basename>_<n>_thumbnail.tiff, on units that support this

      --format <FORMAT>
          Film format. One of: 135, half, IX240, 16, 645, 66, 67, 68, 69, or a custom frame length in mm (LS-8000/9000 only, up to 83 mm). Defaults to what the holder reports (if any)

      --film <FILM>
          Film type for metering and infrared cleaning

          Possible values:
          - positive:   Slide film
          - negative:   Color negative
          - kodachrome: Kodachrome slide film
          - mono:       Black and white negative
          
          [default: negative]

      --rediscover
          Find the frames again, even if the film did not change since the last run

  -h, --help
          Print help (see a summary with '-h')
```

</details>

## Support

The tables show which combinations the [upstream nkscan project](https://github.com/activexray/nkscan/tree/v0.21.1) tested with the driver. Desktop support may differ.

- ✅ Tested with hardware
- ⚠️ Untested

### Medium Format Scanners

| Scanner \ Holder | 835M | 835S | 869S  | 869G  | 869GR  | 869M | 816 | 8G1 |
|------------------|:----:|:----:|:-----:|:-----:|:------:|:----:|:---:|:---:|
| Super Coolscan 9000 (LS-9000 ED)   | ⚠️  |  ✅   | ✅   | ⚠️   |  ⚠️   |  ⚠️ | ⚠️ |  ⚠️ |
| Super Coolscan 8000 (LS-8000 ED)   | ⚠️  |  ✅   | ✅   | ✅   |  ⚠️   |  ⚠️ | ⚠️ |  ⚠️ |

### 35mm Scanners

| Scanner \ Holder                    | SA-21  | IA-20/21  | MA-20/21   | SA-30  | SF-210/200  |
|-------------------------------------|:------:|:---------:|:----------:|:------:|:-----------:|
| Super Coolscan 5000 (LS-5000 ED)    |   ✅   |  ⚠️      |    ✅     |  ✅    |   ⚠️       |
| Super Coolscan 4000 (LS-4000 ED)    |   ✅   |  ⚠️      |    ⚠️     |  ✅    |   ⚠️       |
| Coolscan V (LS-50 ED)               |   ✅   |  ✅      |    ✅     |  ✅    |   ✅       |
| Coolscan IV (LS-40 ED)              |   ✅   |  ⚠️      |    ✅     |  ⚠️    |   ⚠️       |

### USB Scanner Drivers

The driver uses [nusb](https://github.com/kevinmehall/nusb). See its instructions for [WinUSB on Windows](https://docs.rs/nusb/latest/nusb/#windows) and [udev rules on Linux](https://docs.rs/nusb/latest/nusb/#linux).

### Browser

The library also builds for `wasm32-unknown-unknown` and drives USB scanners over [WebUSB](https://wicg.github.io/webusb/) in Chromium-based browsers.
Call `device::request` from a click to show the browser's device chooser.
On Windows, the scanner needs the WinUSB driver here too.
FireWire scanners do not work in a browser.

### FireWire Drivers

Linux uses [SCSI Generic](https://www.kernel.org/doc/html/latest/scsi/scsi-generic.html). For Apple Silicon Macs, see [ASFireWire](https://github.com/mrmidi/ASFireWire).

## Driver structure

- [Transport](src/transport) sends SCSI commands over USB or FireWire.
- [Protocol](src/protocol) encodes and decodes the [Nikon scanner commands](docs/README.md).
- [Session](src/session) tracks device state and issues commands.
- [Scan](src/scan) handles framing, metering, capture and image processing.

## License

Dual licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this work by you, as defined in the Apache-2.0 license, shall be dual licensed
as above, without any additional terms or conditions.

## Related Projects and References

- [coolscanpy](https://github.com/rohanpandula/coolscanpy/)
- [Coolscan RE](https://github.com/kevihiiin/Nikon-Coolscan-RE)
- [coolscan-mods](https://github.com/kosma/coolscan-mods)
- [sane-coolscan3](http://sane-project.org/man/sane-coolscan3.5.html)
- [openICE](https://github.com/a6o/openICE)
- [digital fauxice](https://github.com/rohanpandula/digital-fauxice)
- [ScanStudio](https://github.com/rohanpandula/ScanStudio)
