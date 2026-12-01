# PDF vector export

Updated 2026-12-01 for physical trim size, crop marks, and SVG vector artwork.

## Print delivery

File › Save As and Save a Copy to PDF open **Save as PDF**. Choose ordinary PDF or
PDF/X-4:2008, document/RGB/CMYK/Grayscale process colors, destination ICC profile,
printer output-condition ICC profile, transparency, vector data, custom trim size in millimeters, crop marks, and optional raster PPI.
PDF is a delivery copy: keep the layered master as `.pcraft` or PSD.

Color conversion uses `craft-cms` on exported pixels and supported vector colors, without
changing the source document or its profile. Blank destination keeps the document profile
when retaining its mode, or uses the chosen mode's working profile when changing mode.
An untagged source uses its working profile and produces a warning. The printer's output
condition is separate from the process-color choice: PDF/X-4 may contain tagged RGB or gray
with a CMYK printer output intent. Use the actual printer's profile; the built-in coated
CMYK profile does not describe every press.

**Preserve transparency** leaves unpainted page areas clear and uses image soft masks and a
color-managed page transparency group for partial opacity. For artwork without a backdrop,
hide visible background layers and set each artboard background to **Transparent** before
exporting. White artwork and any background specified by the document are kept. Disabling
the option composites over white paper.

PhotoCraft opens unpainted PDF areas as transparent. In Photoshop, open the PDF as **Pages**
and choose **Media Box** to keep the page size. To check the result against a colored
backdrop, use **File > Place Embedded** on a document with a contrasting background.

Images are 8-bit and losslessly compressed. The exporter accepts 8/16/32-bit source documents.
Custom trim size fits the document or artboard proportionally and centers it on the finished
page. Crop marks add a margin outside the TrimBox. PDF export does not add bleed.
Optional PPI limits raster resolution at the exported size without upsampling. For a 70 × 35 mm
coupon, set Custom trim size to 70 and 35, enable Crop marks, and choose 300 PPI if the printer
requests it. Vector resolution is independent of PPI.

Supported solid and gradient shapes, open strokes, joined contours and text outlines remain vector even with an ICC
profile, interleaved with independent Normal-blend raster runs in their original paint order.
Ordinary unit-opacity pass-through groups and Normal groups containing only independent
Normal content preserve their children's vectors. Normal images, Smart Objects and individually
rasterized shapes/text do not block supported vectors beneath them when transparency and the
source color profile are retained. Groups used as clipping bases or containing clipped children
retain their compositing boundary. Text outlines use the editor’s installed and registered faces, document geometry, and nonzero
winding to preserve overlapping strokes within glyphs. They need no embedded font or
255-character selection font. Imported type with unavailable fonts uses the saved PSD pixels
when available. Unsupported styling, font permissions, masks/effects and group isolation can
still require rasterization, with a warning naming up to 32 affected layers. Only backdrop-dependent
operations force the prefix beneath them into the composite. When color-profile conversion would change transparent blending, that prefix is
composited in source space before conversion. With transparency disabled, the affected stack stays flattened over white and only
supported top vectors remain. Artboard pages keep their own background/clipping, labels and
supported mixed content.
Embedded SVG Smart Objects in an sRGB export keep supported affine transforms, paths,
padded linear and radial gradients with uniform stop opacity, and strokes. SVG filters,
masks, variable stop opacity, and other paints the PDF exporter cannot reproduce use the
existing preview with a warning. A PDF editor reconstructs objects from the PDF drawing
commands. The layered master remains the source for edits.

Full-resolution rasterization and sample conversion run in bounded row bands, using the
existing compositor's parallel work within each band. The automatic export budget follows
the shared available-RAM/commit policy instead of a fixed 2 GiB refusal: native automatic
admission currently caps at 8 GiB, with conservative unknown-memory and web fallbacks.
Encoded images and the finished PDF still need memory, so this is not unlimited or fully
streamed file output. Bicubic downsampling still needs a source-sized working surface.
The delivery-copy warning describes loss of editable PhotoCraft layers; it does not mean
that supported PDF vectors were flattened.

PDF/X-4 output includes a CMYK/Gray printer output intent, TrimBox, identification XMP,
matching Info metadata, dates and file identifiers. Profiles must be readable ICC v2/v4,
fit their process-color model, and use a class permitted for PDF colors. An output intent
must be a printer-class profile. Independent PDF/X preflight and a printer/RIP check are
still required before production; structural tests alone do not certify conformance.

Engine saves, action playback and MCP `save` share these parameters:

```json
{
  "pdfStandard": "x4-2008",
  "pdfColorMode": "cmyk",
  "pdfDestinationProfile": "working-cmyk",
  "pdfOutputProfile": "working-cmyk",
  "pdfTransparency": true,
  "pdfIncludeVectors": true,
  "pdfRasterPpi": 300,
  "pdfTrimMm": [70, 35],
  "pdfCropMarks": true
}
```

`pdfStandard` accepts `none`, `x4-2008` or `x4`; `pdfColorMode` accepts `document`, `rgb`,
`cmyk` or `gray`. `pdfRasterPpi` is 1–30000 or null (keep resolution). Interactive saves
accept profile identifiers or ICC file paths; restricted automation accepts identifiers
only. Use pdfTrimMm to set [width, height] in millimeters and pdfCropMarks to add marks outside the trim. A CLI can use these same parameters with `run --cmd file.saveACopy --params ...`.
Omitting every print option retains legacy scripted-save behavior. Existing `pdfSpotPlates`
continues to control spot plates. Multichannel documents retain their legacy plates-only
export; convert their mode before requesting PDF/X or process-color conversion.

The adapter reuses the pinned `craft-pdf` raster/vector writer and COS object API. It adds
no local PDF serializer or fork of the shared library.

## Legacy scripted-save behavior

The following limits describe saves with no explicit print-delivery parameters.

The visible text is glyph outlines, not embedded original font programs. The selection plane uses an embedded empty Type 3 font with a ToUnicode map (including UTF-16 surrogate pairs); its character procedures draw nothing. Each shaped cluster owns a selection span, and that span reaches the next shaped cluster, so paragraph breaks and other whitespace omitted by shaping are preserved; layers with omitted non-whitespace source text stay rasterized; selection of one cluster still does not replace it with the whole layer and a ligature remains a single cluster. Source font OS/2 permissions must allow outline embedding and subsetting; restricted, bitmap-only, no-subsetting, malformed or missing permissions keep text in the raster backdrop.

The page retains its raster image beneath supported topmost vectors. Effects (including drop shadows), non-Normal blending, reduced opacity/fill, masks, clipping and advanced blending remain in that composite. Embedded ICC profiles also keep the whole document rasterized; the image retains its ICCBased colour space. This change does not emit colour-managed vector operators. A layer whose text matrix products overflow is treated as unsupported rather than emitting non-finite operators.

The selection font is built only from the visible top layers that are actually exported as vectors: hidden layers and text below an unsupported or blocking layer contribute no codes. The font supports at most 255 distinct characters; a text layer that would exceed that stops vector export there, and it and everything below it stay in the raster composite instead of partially hiding their sources. Original font embedding, larger repertoires, PDF import and vector layers below an unsupported visible layer remain open.

Regression coverage includes extraction by lopdf from a PDF containing Unicode text over a synthetic photo, paragraph breaks surviving extraction, a hidden or blocked layer with more than 255 distinct characters not disabling top-layer vectors, and raster fallback for font permission flags, shadows, blending, opacity and ICC profiles. Font restriction fixtures mutate the bundled font in memory; no fonts are added to the repository.

The `measure_features_impl` hunk noted in the review belongs to a separate measurement optimization already included in this PR: geometry-only measurements skip the grayscale composite. It is unrelated to PDF export and is already documented under “Also in this PR” in the PR description.


## Open documents and artboards (2026-11-17)

Save as PDF now lists all open documents in tab order, with only the initiating document
selected. Select All / Deselect All, A–Z / Z–A, drag handles and keyboard-accessible Move Up /
Move Down controls change the selection or document order. Sorting never changes selection.
The dialog shows selected document, page and file counts. Unsaved edits are included; PDF
export does not rename the source tabs, bind them to PDF paths or mark their masters saved.

**All in one PDF** appends the selected documents in the displayed order. Ordinary documents
produce one page, while each document's artboards remain a consecutive page group in their
existing order. Each page keeps its physical dimensions and its own process-color ICC profile;
PDF/X-4 uses one shared printer output intent.

**Separate PDFs** asks for one output folder. Ordinary documents produce `<document>.pdf`.
Each document containing artboards offers its own choice: all artboards in one PDF (the
default), or one PDF per artboard named `<artboard>.pdf`. Document sorting does not reorder
artboards. Empty artboards are not pages. Illegal filename characters are sanitized, long
names are bounded, and collisions within the selection or with existing entries get `-2`,
`-3`, etc. Review filenames shows the exact output paths before writing. Changing the
selection, order, destination or PDF options invalidates that review. If a reviewed path is
occupied meanwhile, export refuses it instead of overwriting it. Combined PDF replacement
continues to use the existing Save As confirmation.

Native exports use the existing background-job machinery and memory admission. Separate
files are encoded/written sequentially, so they do not all accumulate as encoded PDFs in RAM.
Cancellation is available before the first file is published; once writing starts the job
commits and finishes or reports an error. Completed files remain on a later failure, and the
error names the failed document/artboard and completed paths. Combined PDFs still retain their
pages in memory and can exceed the available-memory budget.

The shared engine command is `file.export.documentsToPdf`. For example:

```json
{
  "documents": [
    {"document": 12},
    {"document": 7, "artboards": "separate"}
  ],
  "mode": "separate",
  "dir": "pdf-output",
  "pdfStandard": "none",
  "pdfTransparency": true,
  "pdfIncludeVectors": true
}
```

IDs identify open documents; array order defines page groups. `artboards` defaults to
`combined` and is used only in separate mode. `mode: "combined"` takes a `.pdf` `path`
instead of `dir`. The existing seven print PDF parameters and `pdfSpotPlates` apply to every
selected document. Optional `names` supplies the exact reviewed filenames in separate mode;
unsafe names and collisions are refused. The result contains `files`, `pages`, and `warnings`.
The command works through the CLI and direct MCP/control execution, using the configured write
capability for automation. It does not grant ambient file access to nested recorded actions.
Automation profile parameters and working settings cannot introduce local ICC file paths.

The browser uses separate downloads in place of a native output folder. Combined output
uses the first selected document's title and XMP metadata; metadata from other documents is
not merged into it.
