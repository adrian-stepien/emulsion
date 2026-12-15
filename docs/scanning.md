# Scan a roll

[Framing](#filmstrip-and-focus) · [Exposure](#sampling-and-dual-exposure) · [Change ICE](#change-ice-after-scanning) · [Export TIFFs](#batch-tiff-export) · [Resume a queue](#interrupted-scans) · [Troubleshooting](#troubleshooting)

## First strip with an LS-5000 ED and SA-21

1. Start Emulsion. It connects automatically if it finds one scanner. If it finds several, select yours and click **Connect**.
2. Choose **New roll…**, pick a folder and select your film type. For **Negative** (C-41) or **Slide** (E-6), start with **4000 dpi**, **1×**, **DNG + TIFF**, **RGB + IR** and ICE **Normal**. Click **Start roll**.
3. Insert the strip and click **Find frames**. Tick the pictures you want. On a mostly blank strip, check for faint exposures the app may have skipped.
4. Click a picture to inspect it. Use the arrows below it to adjust framing. **Preview** is optional.
5. Check the count on the **Scan** button, then click it. For a test, use **Queue only frame N** first.
6. Once the scanner is idle, choose **Eject strip**. Keep the roll open, insert the next strip and click **Find frames**. File numbering continues automatically.

**Find frames** turns off automatic ejection on supported scanners. Check the status bar for the last reported setting.

### Reading the filmstrip

![Capture showing a saved harbour slide with Hybrid ICE and two queued frames](emulsion-filmstrip.png)

This example replays six archived scans. **Frame 3** has already been saved. The ticks on **2** and **6** put those frames in the queue. The next file will be `Frame_2.dng`.

## MA-21 and FH-3

The MA-21 takes one mounted slide or one frame positioned by hand in an FH-3.

Start the scanner with the FH-3 out. Once the light is steady, align a frame and insert the holder. Choose **Preview** or **Scan**. If you move the film inside the holder, click **Check frame** to clear the old preview and settings. Remove the holder by hand. [Nikon guide, pp. 50–51](https://www.nikscanners.com/telechargements/LS5000ED_50_En_Fr-Es.pdf#page=59)

## Scanner settings

Open **Scanner → Scanner settings…**. Emulsion remembers these options between sessions.

- **Find frames automatically** checks a strip feeder when the scanner is idle. Choose the film type first. If a strip is already loaded, Emulsion can find it on the first check. The MA-21 already detects a single frame.
- **Autofocus on insertion** uses the selected focus point on the first selected frame. It leaves **Manual** and **Hold** alone.
- **Preview on insertion** previews that frame once. Enable autofocus as well to focus during the preview. With autofocus off, the lens stays in place unless you set a manual position.

All three options start off. For a strip, enable automatic discovery first. You still start the final scan yourself.

### Preview settings

For a quick framing check, choose **RGB only**, **Hold** and **1×**. Your final scan can still use infrared, autofocus and multisampling. For a dust check, choose **RGB + IR · Normal ICE** or **Fine ICE**. The film type still determines whether ICE is available.

**Match capture** follows the capture channels. **Match** follows the capture focus mode when you click **Preview**. A manual lens position takes priority. Preview samples start at **1×**.

### Batch logs

Enable **Save a scan log in the roll folder** to get a new file for each scan queue, starting with `Scan log 1.txt`. It lists settings, elapsed times, saved filenames and any stops or failures. A log error leaves the scan running.

## Tested hardware

The scanner tests used a **Nikon Super Coolscan 5000 ED (LS-5000 ED)** on macOS.

| Adapter and film | Tested on the scanner |
| --- | --- |
| **SA-21** · 35 mm colour negatives and slide strips | Frame detection, autofocus, preview, 4000 dpi single-line and two-line scans, infrared, ICE and DNG + TIFF output. Slide tests also covered +2 EV dual exposure. |
| **MA-21 with FH-3** · 35 mm colour negative | The earlier nkscan desktop build detected the holder, previewed one frame and saved a 4000 dpi RGB + IR DNG and a Normal ICE TIFF. |

We haven’t tested a mounted slide inserted directly into the MA-21.

### Other Coolscan models

The LS-40, LS-50, LS-4000, LS-8000 and LS-9000 have offline tests only. Check one frame before scanning a roll.

If **Frame size…** appears, choose the size that matches the holder before clicking **Find frames**. For example, choose 6 × 6 for square medium-format frames. Run **Find frames** again after changing the size.

If the scanner requires software-controlled autofocus, use **Hold** or set the lens position manually.

## Roll setup

### Files and folders

Use one folder per roll. [DNG + TIFF](formats.md#choosing-a-capture-format) gives you a full master and an editing copy. **Subfolders** puts them in `DNG/` and `TIFF/`. **Roll folder** keeps them together. Changing the layout leaves existing files in place.

[View roll setup](emulsion-roll.png) · [TIFF only](emulsion-tiff-only.png)

### Numbering

Set the file prefix and **Number from** in **Save → Naming and gamma**. Leave the number blank for **Auto**. Hover over the next filename to check both paths.

If you already have `Frame_1.dng` and `Frame_3.dng`, **Auto** starts at 4. Enter `2` under **Number from** to fill the gap. Emulsion saves 2, skips 3 and continues at 4.

## Roll view

Choose **Roll view** beside the filmstrip to see every strip you’ve scanned or previewed. A mint dot marks frames with a detailed preview. Emulsion saves your changes as you work.

| Task | Control |
| --- | --- |
| Browse an older roll without changing where scans go | **Open roll…** |
| Continue scanning that roll | **Emulsion → Roll setup…** → select its folder → **Resume roll** |
| Change the current roll’s defaults | **Roll settings… → Save changes** |
| Edit a future scan | **Roll view** → select a frame → **Next capture** |
| Inspect a saved file | **Review scan** |

### Reinsert an earlier strip

Insert it in the same orientation, select the same film type and click **Find frames**. Emulsion compares the pictures and restores matching edits and queue selections. If two strips look alike, check the rows before choosing **Restore strip** or **Add as new strip**. Recheck framing after reinsertion.

### Move or back up a roll

Copy the entire folder. Include `.emulsion.json` for roll settings and `.emulsion-previews/` for thumbnails, previews, edits and queue selections. The previews are 8-bit display images. Keep the original DNGs for 16-bit exports.

## Capture settings

Set **Roll defaults** for the whole roll or **Frame N** for one picture. **Apply settings to queue** copies your choices to every ticked frame.

| Goal | Setting |
| --- | --- |
| Remove dust now | **Normal** or **Fine** turns on infrared. ICE affects the preview and TIFF. |
| Repair thin scratches | Choose [**Hybrid**](#normal-vs-hybrid) at **4000 dpi**. It turns on infrared. Switching to a lower resolution resets ICE to **Normal**. |
| Keep infrared for later | Save a DNG with **RGB + IR** and ICE **Off**. |
| Skip the infrared read | **RGB only**, or **TIFF only** with ICE **Off** |
| Keep exposure consistent across strips | **Lock exposure across roll** reuses the first capture’s exposure. Resuming a roll meters again. |

Choose **Negative** or **Slide**. The checkbox changes metering and turns off ICE for two film types.

- **Negative → Silver B&W** for traditional black and white film. For C-41 B&W such as [Ilford XP2 Super](https://www.ilfordphoto.com/amfile/file/download/file/1737/product/704/#page=1), leave **Silver B&W** unchecked to use ICE.
- **Slide → Kodachrome** for K-14 slides. Leave it unchecked for E-6.

ICE can mistake silver for dust or blur fine detail on Kodachrome. [Nikon Scan 4, p. 62](https://www.nikonusa.com/pdf/NS4_man.pdf#page=62)

### Preview and infrared

On the LS-5000 with an SA-21, **Find frames** reads the strip at 97 dpi. **Preview** reads one frame at 285 dpi. **Higher-resolution preview** can use 500 dpi on a full frame. With a crop or an oversized request, it falls back to 285 dpi. Check the actual resolution below the image.

**Preview IR** requests a new scan and may meter first. **Infrared** displays a channel you already captured.

With **Hybrid** selected, **Match capture** uses Normal for the low-resolution preview. Check **After ICE** on the completed scan to see the extra repairs. The TIFF includes them. The DNG remembers your choice and keeps the original RGB and infrared samples.

## Filmstrip and focus

The grey outline marks the full scan, including film edges. It only appears on screen.

- **Tap** an arrow to move about 41 optical pixels. Hold to repeat.
- **Option-click** on Mac or **Alt-click** elsewhere for one pixel. In **Pan**, click the large preview to use the same shortcuts with Left and Right.
- **Right-click → Reset position** restores the original framing. Click **Preview** again to check the adjustment.
- **Focus** lets you click a point and inspect it at full resolution. Choose **Use lens position** to keep that setting.

<details>
<summary>Fine adjustment and scan width</summary>

At 4000 dpi, a regular SA-21 position captures 5958 × 3946 pixels. Fine adjustment reserves 20 pixels on each side, giving 5918 × 3946 before any TIFF crop. Within that range the scan window moves while the feeder keeps the same sprocket-hole reference. Beyond it the feeder moves to another reference and can settle a few pixels away on return. A regular tap restores full width.

With two-line readout, the scanner reads adjacent columns in pairs. If a fine move starts halfway through a pair, Emulsion reads one extra column at each edge and discards both. The saved RGB and infrared samples stay on the same grid.

</details>

## Histogram

Open **Histogram** on a detailed LS-5000 preview or a DNG. It shows linear samples before ICE or inversion. For clipping, check the counts at **0** and **65,535**. The bars group nearby values together.

If the white count drops sharply when you switch from **Full frame** to **Centre 90%**, check the film border before adjusting exposure.

## Sampling and dual exposure

- **Multisampling** averages repeated readings of each line to reduce scanner noise. It takes longer and leaves film grain intact. Start at **1×**. Try **4×** if dense areas look noisy at 100%.
- **Two-line readout** is on by default for new rolls on the LS-5000 with the SA-21 at **4000 dpi** and **1×**. It works with slides and negatives, with or without infrared. Emulsion keeps this setting for fine moves when complete pairs fit inside the frame. Otherwise it uses a single line.

For repeat scans, use the same readout. Switching modes can shift the image by a fraction of a pixel, even with the same framing. To match an earlier single-line scan, uncheck **Two-line readout** in **Capture → Roll defaults** or on the frame.

The two CCD lines can read the same brightness slightly differently. When the scanner supplies valid response curves, Emulsion matches one line to the other before averaging samples. This reduces alternating light and dark lines. Single-line scans skip this correction.

### Independent RGB

Slides normally keep the scanner’s colour balance. **Independent RGB** meters each channel separately on the LS-5000. Try it if one channel reaches white while the others use little of the histogram. It can change the colour of sunsets, stage lighting and other strongly coloured scenes. Negatives already use separate channel metering.

This experimental setting starts off. It changes the scan itself. **Preview** still uses normal metering. The scan can take longer because Emulsion meters again and may need a fresh infrared reference. A locked or reused exposure takes priority.

Emulsion aims each channel at 95% of full scale and limits the extra exposure of a weak channel to one stop relative to the scanner’s neutral balance. It checks the exposure times reported by the scanner.

### Dual exposure

For slides with noisy shadows, choose **4000 dpi** and **1×** on the LS-5000. Select a mode in **Roll setup**, **Capture** or **Roll view → Next capture**. Clear **Dual exposure** for a single scan. **Preview** always uses one exposure.

| Mode | Second pass |
| --- | --- |
| **+2 EV** | Request four times the base RGB exposure. |
| **Adaptive** (experimental) | Choose +2 EV or +1 EV (twice the exposure). Skip the second pass if neither is useful. |

Adaptive makes the choice before starting a second scan. It samples the centre 90% of the base image, ignoring the film edges. At least 10% of the samples must have enough signal and room for the longer exposure. Each channel also needs a spread of usable tones. If enabled, the batch log records the choice.

Both passes use the same readout and focus. The second pass scans RGB only. Bright areas may look washed out while it runs. Emulsion keeps the first scan for highlights and any infrared.

Emulsion checks detail across both passes for shifts smaller than a pixel. If the measurements agree, it adjusts the longer RGB pass to match the first. If there’s too little detail for that refinement, it keeps the verified whole-pixel alignment. The base scan and infrared stay on their original pixel grid. This happens during capture. Reapplying ICE to an existing DNG uses the merge already in the file.

If the second pass fails the exposure, focus or alignment checks, Emulsion saves the base scan and reports the reason.

### Compare the two passes

Open a merged scan and click **Compare +1 EV** or **Compare +2 EV**. You can also try **Compare +2 EV** on the [sample DNG](Emulsion-Sample.dng?raw=1).

![Coastal slide with a pass map and three matching crops of the trees](emulsion-passes.png)

On this slide the **amber** sky comes from the base exposure. **Teal** marks shadows in the trees supplied by the +2 EV pass. **Violet** marks a blend of both exposures.

1. Click a shadow in either image. The three crops show the same spot in **Base**, **+2 EV** and **Merged**, before ICE. **Detail +3 EV** brightens only the crops on screen.
2. Choose **Split** and drag the divider across the shadow. Compare noise in the base scan on the left with the merge on the right.
3. Choose **Pass map** and hover over a violet pixel to see how much each exposure contributed.

A **Base only** warning on a frame means the second pass failed or the images didn’t align. Emulsion saved the first pass and stopped the queue. Inspect the scan before choosing **Queue rescan**. Amber pixels on the pass map are normal.

## Review saved scans

Choose **Review saved frame** after scanning or **Open scans…** to open files from disk. Use Left and Right to move between files at the same zoom. [SilverFast and VueScan imports](formats.md)

## Change ICE after scanning

Open the Emulsion or nkscan DNG with infrared. Zoom to **100%** on a speck near a fine edge. Choose a setting under **Preview ICE**, then switch between **Before ICE** and **After ICE**.

- Start with **Normal**. Use **Fine** for less sharpening around repairs.
- **Hybrid** looks for thin scratches left by Normal. It’s experimental and needs a 4000 dpi colour negative or E-6 slide with infrared.
- **[Repairs](emulsion-repairs.png)** shows stronger changes in pink. Mint marks where Hybrid differs from Normal. Turn the overlay off to judge the result.

If ICE changed the brightness of an older TIFF, reopen the original RGB + IR DNG and [export a fresh copy](#save-one-tiff). On the LS-5000, Emulsion checks E-6 infrared calibration against the final scan and uses the saved calibration for negatives. For other Coolscans, Emulsion uses the scanner model and the saved RGB and infrared samples to run ICE.

### Normal vs Hybrid

These crops come from two 16-bit TIFF exports of the same 4000 dpi slide, `Frame_30.dng`. Both use gamma 2.2. Each crop shows the same 200 × 92 pixels at 3× with no extra contrast.

![Normal leaves a faint horizontal line across the middle of the sky. Hybrid removes most of it.](emulsion-ice-sky.png)

**Sky.** Look halfway down the left crop for a faint horizontal line. Hybrid removes most of it. The two TIFFs differ at 840 of the 18,400 pixels here.

![Matching crops of the Ferris wheel showing the same cabins and cables](emulsion-ice-wheel.png)

**Fine detail.** Every 16-bit RGB sample in this Ferris wheel crop matches. Check wires, rigging and other thin lines in your own scans at **100%** before updating a TIFF.

### Save one TIFF

Previewing leaves your files alone. Choose **After ICE** for a cleaned copy or **Before ICE** for an uncorrected one.

| Action | Result |
| --- | --- |
| **Export TIFF… → Save a copy…** | Keeps the matching TIFF and saves another version in your chosen folder. |
| **Save TIFF…** | Creates a missing TIFF with the previewed correction. For RGB-only DNGs use **Save TIFF without ICE**. |
| **Update TIFF…** | **Replaces the matching TIFF**, including edits made elsewhere. Check the path before confirming. |

## Batch TIFF export

For [VueScan RGBI TIFFs](formats.md#vuescan-rgbi-tiff), choose **Export TIFF copies…**. For [SilverFast DNGs](formats.md#clean-a-folder-of-hdri-scans), choose **Export HDRi to TIFF…**.

### Emulsion and nkscan DNGs

1. Select several DNGs in **Open scans…**, or choose **Open roll… → Review scans**.
2. Open **Export TIFFs…** and set **Batch ICE** to **Normal**, **Fine** or **Hybrid**. This leaves **Preview ICE** unchanged.
3. Choose **Export TIFF copies to folder…** and pick a destination. Each file keeps its crop, gamma and polarity. Hybrid produces names like `Frame_30-ice-hybrid.tiff`.

![Batch ICE set to Hybrid for six Emulsion DNGs](emulsion-batch.png)

The batch skips existing TIFFs, RGB-only masters, silver B&W and Kodachrome. Hybrid also skips scans at other resolutions and reports the count. You can restart an interrupted export in the same folder.

### Missing TIFFs

Use **Emulsion → Roll summary… → Export missing TIFFs…** to fill gaps with each DNG’s saved settings. Existing TIFFs stay untouched. No film is needed.

## Interrupted scans

Check the saved count first. If the DNG exists, [finish the TIFF](#missing-tiffs) without rescanning.

For unfinished captures, resume the roll, load the same strip and click **Find frames**. Open **Interrupted queue…** or **Roll summary…**, confirm the strip and choose **Restore N remaining**. This replaces the queue and restores crops and focus points. Check the current framing before scanning.

## Troubleshooting

| Symptom | Check |
| --- | --- |
| Scanner missing | Close other scanner apps, choose **Refresh**, then check [USB access](building.md#troubleshooting). |
| Scan disabled | Tick a frame, choose a writable folder and check **Number from**. Hover over the button for the reason. |
| After ICE disabled | Open the original scan with infrared. Check the film type, ICE setting and [TIFF resolution](formats.md#vuescan-rgbi-tiff). Wait for [processing](emulsion-loading.png) to finish. |
| TIFF still shows the old correction | Changing the preview leaves existing TIFFs alone. [Save a copy or update the TIFF](#save-one-tiff). |
| A streak keeps appearing | Choose **Inspect streak** to zoom to 100%. Compare the same row on different pictures before cleaning the scanner. |

### Scanner information and calibration

**Scanner → Scanner Info…** shows the model, firmware, adapter and USB connection. **Scanner → Calibration…** reads the current shading corrections without moving film or changing the queue.

**Calibrate** requires an empty adapter and confirmation. **Difference** shows the change in correction values. To check actual image quality, use **Uniformity** with two single-exposure DNGs of the same blank film area. Lock exposure, keep the roll and connection open, and match the settings and orientation before and after calibration.

### Diagnostics

**Details…** shows the original error and scanner codes. Check it for personal paths before sharing. **Emulsion → Export diagnostics…** omits images, paths, serial numbers and raw errors.

## Desktop controls

Use **Command** in place of **Ctrl** on macOS.

| Shortcut | Action |
| --- | --- |
| Ctrl+O / Ctrl+Shift+O | Open scans / open a roll |
| Ctrl+I | Scan information |
| Ctrl+Shift+R | Roll summary |
| Ctrl+Shift+D | Toggle ICE repairs |
| Left / Right in review | Previous / next frame |
| Escape | Leave the current view |
