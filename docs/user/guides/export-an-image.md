---
title: Export an image
description: Export a PNG, JPG, WebP, TIFF or TGA from PhotoCraft with a preview, a size estimate and a scale.
order: 50
verified: 0.8.2
---

Choose **File › Export › Export As…**, set the format, and click **Export**. The dialog shows a preview and an estimate of the file size before you save. Your layered document is not changed.

## Export with settings

1. Choose **File › Export › Export As…**.
2. Under **File Settings**, pick a **Format**: **PNG**, **JPG**, **WebP**, **TIFF** or **TGA**.
3. Set the options for that format:
   - **JPG** and lossy **WebP** have a **Quality** slider from 1 to 100.
   - **WebP** also has a **Lossless** checkbox.
   - **TGA** has **Resolution**: **Auto**, **24 bits/pixel** or **32 bits/pixel**.
   - **Transparency** keeps transparent areas. JPG has no transparency, so this checkbox is not shown for JPG and the image is flattened.
   - **Metadata** is **None** or **All**.
4. Under **Image Size**, set **Scale** in percent. The size in pixels shows below it.
5. Check the preview on the right. The line under it shows the format and the estimated file size.
6. Click **Export**, then choose a name and a place for the file.

PhotoCraft shows "Exported" with the file path and size in the status bar when it is done.

## Export in one step

**File › Export › Quick Export as PNG** exports without asking about settings. It uses the format, quality, metadata and location you set in **File › Export › Export Preferences…**.

## Export layers

Choose **Layer › Export As…** (or **Layer › Quick Export as PNG**) to export only the active layer.

With several layers or artboards selected in the **Layers** panel, both commands export each one as its own file. You choose a name and place once. The first file gets that name, and the others get the same name with a number and the layer name added.

## Prepare a transparent PNG for DTF

1. In the desktop app, choose **File › Export › DTF Print Ready…**.
2. Set the print width, height, and PPI. **Standard DTF** starts at 300 PPI and uses 0.50 mm for the minimum detail, stroke, and gap. Use your print provider's values when available.
3. Choose **Analyze** after changing print settings. Review the effective raster resolution, transparency, and artwork margins. Select a finding to zoom to it. Thin strokes, narrow gaps, holes, and detached fragments are candidates for review.
4. Use **Fit** or **100%** to look at the artwork on the transparency checkerboard or on a garment color. Open **Export Options** if the provider requests trimmed margins, transparent padding, or a mirrored image. Trim and padding change the final dimensions at the same scale.
5. Choose **Export…** and pick a PNG destination. PhotoCraft verifies the RGBA pixels, sRGB profile, and print resolution before publishing the file. The preview background is for inspection only.

Use **Save Custom Preset** to keep your settings for the next job. To calibrate a preset, export a small test design with labeled widths around your minimum stroke, dot sizes, gaps, and opacity values. Ask your provider to print it on the same materials and with the same settings as the production job. Use the smallest features that consistently transfer intact to set your thresholds.

## Keep your layers

Exporting makes a flat copy. To keep the layers, use **File › Save As…** with **PSD Document** or **PhotoCraft**; see [Open and save files](open-and-save-files.md).
