# Open existing scans

Choose **Open scans…** or drag files onto Emulsion. You can leave the scanner disconnected.

| File | Digital ICE | TIFF export |
| --- | --- | --- |
| [Emulsion or nkscan DNG](#emulsion-and-nkscan-dng) with infrared | Normal, Fine or [Hybrid at 4000 dpi](scanning.md#normal-vs-hybrid) | Saved crop and gamma |
| Emulsion or nkscan RGB-only DNG | Off | Saved crop and gamma |
| [SilverFast 64-bit HDRi DNG](#silverfast-hdri-dng) | Normal, Fine or [Hybrid at 4000 dpi](scanning.md#normal-vs-hybrid) | Full frame, your choice of gamma |
| [VueScan 64-bit RGBI TIFF](#vuescan-rgbi-tiff) | Normal or Fine | New 16-bit copy |
| [16-bit RGB TIFF with separate infrared](#other-tiff-files) | Normal or Fine | New 16-bit copy |
| [Other TIFFs](#other-tiff-files) | No | No |

For imported scans, select **Negative** or **Slide**. **Silver B&W** and **Kodachrome** turn ICE off. Leave **Silver B&W** unchecked for [C-41 B&W film such as Ilford XP2 Super](scanning.md#capture-settings).

## Choosing a capture format

**DNG** keeps the full scan before cropping and dust removal. Coolscans record red, green and blue at every pixel. No demosaicing is needed. Emulsion stores linear 16-bit samples. A scanner that reads at 12 or 14 bits uses the full 16-bit range in the file, with the original precision.

- **RGB only** saves 48 bits per pixel and skips infrared.
- **RGB + IR** adds 16 bits of infrared for later dust removal. That gives you 64-bit RGBI, even with a single exposure.

**TIFF** saves 16-bit RGB with your crop, ICE and gamma applied. Choose **1.0 · Linear** to keep the linear response or **2.2** for lighter midtones. Emulsion’s TIFFs have no infrared channel.

For **Negative Lab Pro**, leave enough clear film at the edge for sampling. **Positive preview** only changes the display. Both files keep the negative.

## Emulsion and nkscan DNG

New DNGs identify the scanner so Emulsion can use the same ICE processing when you reopen them. For LS-40, LS-4000 and LS-8000 files, the colour matrix is a linear sRGB approximation for raw readers. It leaves the stored RGB samples untouched. Older files labelled LS-5000 still open as LS-5000 captures.

With [dual exposure](scanning.md#dual-exposure), the DNG contains one merged 16-bit RGB image and any infrared from the base scan. Emulsion records the base exposure times and the actual second-pass increase (+1 or +2 EV). The comparison views are 8-bit previews. You can change ICE later, but you cannot redo the merge from those previews. When Adaptive skips the second pass, the file is a normal single scan.

Open one DNG to [compare ICE settings](scanning.md#change-ice-after-scanning). For a whole roll, [choose Normal, Fine or Hybrid once](scanning.md#batch-tiff-export) and export the TIFFs to a new folder. Hybrid needs a 4000 dpi colour negative or E-6 slide with infrared.

## SilverFast HDRi DNG

Start with the original [64-bit colour HDRi](https://www.silverfast.com/about-silverfast-why-scanning-basics-of-scanning/why-silverfast/silverfast-feature-highlights/hdr-i-raw-data-format-nondestructive-image-archiving/) `.dng`. A 48-bit RGB scan lacks infrared.

### Clean one frame

1. Open the DNG. Select **Negative** for C-41 or **Slide** for E-6.
2. Choose **Normal**. Compare **Before ICE** and **After ICE** at **100%**. Try **Fine** for less sharpening. At 4000 dpi, try [**Hybrid**](scanning.md#normal-vs-hybrid) for thin scratches that Normal missed.
3. In **After ICE**, click **Repairs** to see stronger changes in pink and pixels where Hybrid differs from Normal in mint. Select **All changes** to include smaller corrections. The overlay only affects the preview.
4. Choose **Export HDRi to TIFF…** and set the gamma. For dust removal with linear output, use **1.0 · Linear**.
5. Click **Choose folder and export…** or **Export this scan…** if several files are open.

`Slide_01.dng` produces `Slide_01.tiff` at the original size, resolution and polarity. The DNG stays untouched.

### Clean a folder of HDRi scans

Open the DNGs together. Set the film type and ICE on the first scan, then open **Export HDRi to TIFF…**.

![HDRi export menu over a beach scene with one of six scans configured](emulsion-hdri-export.png)

For a roll of the same film, choose **Copy film type and ICE within this roll folder**. This fills in the five unassigned scans above. For mixed film types, use **Set film type for scan N…** instead.

Choose the gamma, click **Export 6 HDRi scans…** and pick a folder. Emulsion skips existing TIFFs, so use a new folder when comparing ICE settings. If you copy **Hybrid** to a mixed-resolution roll, Emulsion exports only the 4000 dpi scans and reports how many it skipped.

### HDRi import requirements

If a DNG fails to open, try the original SilverFast file. Emulsion needs the capture dpi (`Silverfast:ScanRes`), uncompressed 16-bit linear RGB and a matching infrared image. Both images must use TIFF strips. Camera raw files and VueScan DNGs are unsupported.

## VueScan RGBI TIFF

Use the original linear scan. An edited or already inverted TIFF can give poor results.

1. Open one or more TIFFs. Check **Scan resolution** against the original scan dpi. Click the number to correct it or **Set dpi** if it’s missing.
2. Choose the film type and **Normal** or **Fine**. Compare **Before ICE**, **After ICE** and **Infrared** at 100%.
3. Open **Export TIFF copies…** and choose the gamma. For a batch of the same film, click **Apply to remaining TIFFs in this folder**. This fills missing settings and keeps each file’s recorded dpi.
4. Choose a destination. Emulsion skips existing files. `Slide.tif` with Fine becomes `Slide-ice-fine.tiff`.

### Save a raw TIFF in VueScan

In [VueScan’s Output settings](https://www.hamrick.com/vuescan/html/vuesc33.htm), choose **TIFF** for **Raw file**, **64 bit RGBI** for **Raw file type** and **Scan** for **Raw output with**. Leave **Raw DNG format** and **Raw save film** off.

### Missing infrared

Check the original file. Emulsion looks for the VueScan software tag and four 16-bit channels. An editor may remove the tag or discard infrared. If you see **TIFF (IR unavailable)**, try uncompressed RGBI. The reader also supports LZW and Deflate strips.

## Other TIFF files

For [the same ICE controls](#vuescan-rgbi-tiff), pair a linear 16-bit RGB TIFF with an aligned 16-bit greyscale infrared scan. Put `Frame_1.tif` and `Frame_1_IR.tif` together and open `Frame_1.tif`. Use the same dimensions and extension.

![Infrared view of a paired TIFF scan from the harbour slide](emulsion-infrared.png)

Here the two TIFFs contain the RGB and infrared channels from the [Normal vs Hybrid example](scanning.md#normal-vs-hybrid). Open the original DNG to use Hybrid.

Emulsion also accepts a single matching 16-bit mask page. Use it only if it contains the original infrared scan. Ordinary RGB, greyscale and 8-bit TIFFs are view-only.
