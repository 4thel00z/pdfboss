//! Text extraction for pdfboss: font loading, encodings, ToUnicode CMaps,
//! and positional text spans.

mod cmap;
mod decorations;
mod extract;
mod font;
mod sfnt;

use pdfboss_core::{
    block_on, AsyncObjectSource, Document, Error, Immediate, OcState, Page, Result, StructureTree,
};

pub use extract::{ExtractReport, FontCache, SkipCause, SkippedText, SkippedTextKind};
pub use font::{CidFontDescriptor, CidPanose};
pub use pdfboss_core::{
    AttributeObject, LanguageTag, MarkedContentId, Point, Rect, StandardKind, StandardOwner,
    StandardType, StructureElement,
};

/// The order a page's text is read in. Every extraction entry point takes
/// one; [`ReadingOrder::Content`] is the default.
///
/// Covers ISO 32000-1 §14.8.2.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ReadingOrder {
    /// The content stream's order: what the producer wrote, which in a
    /// typeset document is the order it meant, each column whole before
    /// the next. Layout corrects the streams that write across two columns
    /// row by row and takes over on a page not written in any order.
    #[default]
    Content,
    /// The structure tree's order (ISO 32000-1 §14.7) on a tagged page: the
    /// reading order the author declared, `/MarkInfo` notwithstanding. A
    /// page the tree does not reach reads in content order.
    StructureTree,
    /// Position on the page: lines top to bottom, spans left to right, a
    /// page with a clear gutter column by column. Interleaves the columns
    /// of a two-column page the gutter search does not find; opt in only.
    Geometric,
}

impl ReadingOrder {
    /// Every order, in the order they are documented.
    pub const ALL: [ReadingOrder; 3] = [
        ReadingOrder::Content,
        ReadingOrder::StructureTree,
        ReadingOrder::Geometric,
    ];

    /// The order's name, `content`, `structure-tree` or `geometric`: what
    /// [`FromStr`](std::str::FromStr) accepts and [`Display`](std::fmt::Display) prints.
    pub fn as_str(self) -> &'static str {
        match self {
            ReadingOrder::Content => "content",
            ReadingOrder::StructureTree => "structure-tree",
            ReadingOrder::Geometric => "geometric",
        }
    }
}

impl std::fmt::Display for ReadingOrder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for ReadingOrder {
    type Err = Error;

    fn from_str(s: &str) -> Result<ReadingOrder> {
        ReadingOrder::ALL
            .into_iter()
            .find(|order| order.as_str() == s)
            .ok_or_else(|| {
                Error::Other(format!(
                    "unknown reading order {s:?}: expected 'content', 'structure-tree' or 'geometric'"
                ))
            })
    }
}

/// Whether a span with this text keeps [`TextSpan::glyph_x`]: true when the
/// text has a character at U+0300 or above. Combining marks start at
/// U+0300, so text below that point has no mark to place by glyph.
pub fn keeps_glyph_x(text: &str) -> bool {
    !text.is_ascii() && text.chars().any(|c| c >= '\u{0300}')
}

/// The document's structure tree, loaded only when `order` reads by it:
/// `None` under content and geometric order, and for a document without
/// a tree. A caller walking a whole document loads it once here and passes
/// it to every page's `_with` twin, so the tree's parent entries are read
/// once and the walk caches carry from page to page.
pub fn structure_for(doc: &Document, order: ReadingOrder) -> Option<StructureTree> {
    match order {
        ReadingOrder::StructureTree => doc.structure_tree(),
        _ => None,
    }
}

/// A font's width as its FontDescriptor `/FontStretch` states it (ISO
/// 32000-1 Table 122): the nine names of the table, narrowest first.
///
/// Covers ISO 32000-1 §9.8.1 and §14.8.2.4.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FontStretch {
    UltraCondensed,
    ExtraCondensed,
    Condensed,
    SemiCondensed,
    Normal,
    SemiExpanded,
    Expanded,
    ExtraExpanded,
    UltraExpanded,
}

impl FontStretch {
    /// Every stretch, narrowest first.
    pub const ALL: [FontStretch; 9] = [
        FontStretch::UltraCondensed,
        FontStretch::ExtraCondensed,
        FontStretch::Condensed,
        FontStretch::SemiCondensed,
        FontStretch::Normal,
        FontStretch::SemiExpanded,
        FontStretch::Expanded,
        FontStretch::ExtraExpanded,
        FontStretch::UltraExpanded,
    ];

    /// The stretch a `/FontStretch` name of Table 122 stands for; `None`
    /// for a name outside the table.
    pub fn from_name(name: &str) -> Option<FontStretch> {
        FontStretch::ALL
            .into_iter()
            .find(|stretch| stretch.name() == name)
    }

    /// The name Table 122 gives the stretch, as a descriptor writes it.
    pub fn name(self) -> &'static str {
        match self {
            FontStretch::UltraCondensed => "UltraCondensed",
            FontStretch::ExtraCondensed => "ExtraCondensed",
            FontStretch::Condensed => "Condensed",
            FontStretch::SemiCondensed => "SemiCondensed",
            FontStretch::Normal => "Normal",
            FontStretch::SemiExpanded => "SemiExpanded",
            FontStretch::Expanded => "Expanded",
            FontStretch::ExtraExpanded => "ExtraExpanded",
            FontStretch::UltraExpanded => "UltraExpanded",
        }
    }

    /// The stretch in lower case with hyphens, as CSS `font-stretch`
    /// spells it: `"ultra-condensed"` to `"ultra-expanded"`.
    pub fn as_str(self) -> &'static str {
        match self {
            FontStretch::UltraCondensed => "ultra-condensed",
            FontStretch::ExtraCondensed => "extra-condensed",
            FontStretch::Condensed => "condensed",
            FontStretch::SemiCondensed => "semi-condensed",
            FontStretch::Normal => "normal",
            FontStretch::SemiExpanded => "semi-expanded",
            FontStretch::Expanded => "expanded",
            FontStretch::ExtraExpanded => "extra-expanded",
            FontStretch::UltraExpanded => "ultra-expanded",
        }
    }
}

impl std::fmt::Display for FontStretch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The class of an artifact marked-content sequence (ISO 32000-1 Table
/// 330, `/Type`): what a producer says a piece of content is there for.
///
/// Covers ISO 32000-1 §14.8.2.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    /// Running heads, folios, watermarks: `/Pagination`.
    Pagination,
    /// Cosmetic typography such as footnote rules: `/Layout`.
    Layout,
    /// Production aids such as cut marks and colour bars: `/Page`.
    Page,
    /// A background under the real content: `/Background`.
    Background,
    /// An `/Artifact` sequence without a `/Type`, or with one outside the
    /// table.
    Unspecified,
}

/// An `/Artifact` marked-content sequence a span was shown inside: content
/// the producer marked as not part of the author's text.
///
/// Covers ISO 32000-1 §14.8.2.2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub kind: ArtifactKind,
    /// `/Subtype` of a pagination artifact: `Header`, `Footer`, `Watermark`
    /// or a producer's own name.
    pub subtype: Option<String>,
}

/// Where a span's marked-content sequence sits in the document's structure
/// tree (ISO 32000-1 §14.7): the standard type of the element holding it
/// and the standard-typed elements from the root down to it.
///
/// Covers ISO 32000-1 §14.8.4.
#[derive(Debug, Clone, PartialEq)]
pub struct Structure {
    /// The holding element's type after the role map, when it is one of the
    /// standard types.
    pub standard_type: Option<StandardType>,
    /// The standard-typed elements enclosing the sequence, the outermost
    /// first and the holding element itself last when it is standard.
    pub path: Vec<StructureElement>,
    /// The attribute objects of the holding element and its ancestors
    /// (ISO 32000-1 §14.7.5), the outermost element's first; for one
    /// element, class objects before direct ones, so a later object
    /// overrides an earlier one.
    pub attributes: Vec<AttributeObject>,
}

/// A positioned run of extracted text.
#[derive(Debug, Clone, PartialEq)]
pub struct TextSpan {
    /// The decoded text, in drawing order: right-to-left text comes out
    /// leftmost glyph first, except when `logical` is set, in which case
    /// the text is already in reading order. `pdfboss-output` puts each
    /// line in reading order when it assembles the line.
    pub text: String,
    /// `text` is already in reading order: it came from a `/ReversedChars`
    /// sequence (ISO 32000-1 §14.8.2.3.3) or an `/ActualText` replacement
    /// (§14.9.4), so line assembly keeps its characters as they are.
    pub logical: bool,
    /// Device-space x coordinate of the span origin.
    pub x: f32,
    /// Device-space y coordinate of the span baseline.
    pub y: f32,
    /// Device-space x after the last glyph's advance.
    pub end_x: f32,
    /// Device-space y after the last glyph's advance: `y` for upright
    /// text, the far end of the run for text drawn turned a quarter.
    pub end_y: f32,
    /// The page `/Rotate` value under which the span reads upright: the
    /// direction of its baseline snapped to the nearest quarter turn and
    /// read clockwise, so text running bottom to top is 90 and upside-down
    /// text 180. Layout groups a page's spans by it, and `bbox` holds the
    /// turned run for every value.
    pub rotate: i32,
    /// Device-space x where each character's glyph starts, one entry per
    /// character of `text` and in the same order: a code that decodes to
    /// several characters repeats its glyph's x, and a `/ReversedChars`
    /// span lists them reversed with its text. An `/ActualText`
    /// replacement has no glyphs of its own, so each of its characters
    /// takes the span origin `x`. Empty when the text has no character at
    /// U+0300 or above ([`keeps_glyph_x`]): Latin text needs no glyph
    /// positions, and leaving them out keeps such spans as small as before.
    pub glyph_x: Box<[f32]>,
    /// Effective font size.
    pub size: f32,
    /// Font resource name.
    pub font: String,
    /// The font's `/BaseFont` name verbatim — subset prefix included —
    /// falling back to the FontDescriptor's `/FontName`; empty when the
    /// file names the font nowhere (a missing font resource included).
    pub font_name: String,
    /// 0-based index of the page the span came from.
    pub page: usize,
    /// Device-space box: origin to advance horizontally, the font's
    /// `/Descent`..`/Ascent` (per-mille of the effective size) vertically,
    /// with the `/FontBBox` extent standing in for whichever of the two the
    /// descriptor leaves out or states as zero. A font-wide box, not the
    /// glyphs' own: it contains the ink the font program declares, and can
    /// stand well clear of it. Exact for horizontal text turned a whole
    /// quarter (see `rotate`), an approximation at other angles; vertical
    /// writing takes the advance as its vertical extent and half the size
    /// to each side of the baseline.
    pub bbox: Rect,
    /// Height of the box above the baseline, in device units: `bbox.y1 - y`
    /// when `rotate` is 0, measured along the glyphs' up direction
    /// otherwise. For horizontal text the font's `/Ascent` (else the `/FontBBox` top,
    /// else `/CapHeight`, else 800 per mille) scaled by the effective size;
    /// for vertical writing the advance's extent above the origin.
    pub ascent: f32,
    /// Depth of the box below the baseline, in device units, zero or
    /// negative: `bbox.y0 - y` when `rotate` is 0, measured along the
    /// glyphs' up direction otherwise. For horizontal text the font's `/Descent`
    /// (else the `/FontBBox` bottom, else -200 per mille) scaled by the
    /// effective size; for vertical writing the advance's extent below the
    /// origin.
    pub descent: f32,
    /// Whether the font that produced this span is bold: FontDescriptor
    /// `/FontWeight` >= 600, `/Flags` ForceBold, or a `/StemV` in bold
    /// stem-width territory, else a `Bold` substring
    /// in `/BaseFont` (ISO 32000-1 Table 123).
    pub bold: bool,
    /// Whether the font that produced this span is italic: FontDescriptor
    /// `/Flags` Italic or a nonzero `/ItalicAngle`, else an `Italic` or
    /// `Oblique` substring in `/BaseFont` (ISO 32000-1 Table 123).
    pub italic: bool,
    /// FontDescriptor `/Flags` FixedPitch (ISO 32000-1 Table 123 bit 1).
    pub monospace: bool,
    /// FontDescriptor `/Flags` Serif (ISO 32000-1 Table 123 bit 2).
    pub serif: bool,
    /// The font's family as the FontDescriptor `/FontFamily` states it
    /// (ISO 32000-1 Table 122, the font characteristics of §14.8.2.4.3):
    /// a byte string, read as a text string; empty when the descriptor
    /// states none.
    pub font_family: String,
    /// The font's width as the FontDescriptor `/FontStretch` states it
    /// (ISO 32000-1 Table 122); `None` when the descriptor states none or
    /// a name outside the table.
    pub font_stretch: Option<FontStretch>,
    /// The font's weight as the FontDescriptor `/FontWeight` states it
    /// (ISO 32000-1 Table 122, 100 to 900); `None` when the descriptor
    /// states none. [`TextSpan::bold`] is the reading of it, with the
    /// flags, the stem width and the name as further evidence.
    pub font_weight: Option<f32>,
    /// The text rise (`Ts`) the span was shown under, in unscaled text
    /// space: positive above the baseline — a superscript/subscript
    /// signal. The origin already includes the shift.
    pub rise: f32,
    /// Writing mode 1: the text advances downward and `bbox` takes the
    /// advance as its vertical extent.
    pub vertical: bool,
    /// Shown under render mode 3 or 7 (ISO 32000-1 Table 106), which paint
    /// nothing — the shape of an OCR text layer under a scanned image.
    pub invisible: bool,
    /// The fill color the span was shown with, as RGB in `[0, 1]`. Device
    /// gray/RGB/CMYK convert exactly; other spaces' components are read by
    /// count (1 gray, 3 RGB, 4 CMYK) without running the space's
    /// transform. `None` for pattern fills, which have no single color.
    pub color: Option<(f32, f32, f32)>,
    /// A drawn ruling sits just below the baseline (from 0.3 of the size
    /// below it, or a tenth of the size under the box bottom when the font's
    /// descent reaches deeper, to 0.05 of the size above it), covers most of
    /// the span, and stops within an em of the text it covers on both ends,
    /// or an `/Underline` or `/Squiggly` annotation covers the span. PDF has
    /// no underline attribute: the drawn case is read from the page's
    /// geometry, and a cell border that ends where the cell's text ends can
    /// read as one. A mark over one word of a span that is a whole line
    /// covers too little of it to count.
    pub underline: bool,
    /// A drawn ruling crosses the x-height band (0.15 to 0.6 of the size
    /// above the baseline) under the same coverage rules as `underline`, or
    /// a `/StrikeOut` annotation covers the span.
    pub strikethrough: bool,
    /// A filled rectangle about a line tall lies behind the span: painted
    /// before it, colored (white and gray bands are backgrounds), lighter
    /// than its text, covering most of it, and stopping within an em of the
    /// text it covers on both ends. Paragraph shading and cell backgrounds
    /// run to their box edges rather than the text's and do not count,
    /// though a shaded cell whose text fills it can read as one. A
    /// `/Highlight` annotation covering the span sets it too.
    pub highlight: bool,
    /// The highlight's color as RGB in `[0, 1]`: the rectangle's fill color,
    /// read the way `color` is, or the annotation's `/C`. `None` when
    /// `highlight` is false, and for an annotation without a color.
    pub highlight_color: Option<(f32, f32, f32)>,
    /// The innermost `/Artifact` marked-content sequence the span was shown
    /// inside (ISO 32000-1 §14.8.2.2): a running head, a page number, a
    /// footnote rule. `None` for real content.
    pub artifact: Option<Artifact>,
    /// The span's place in the structure tree under
    /// [`ReadingOrder::StructureTree`]: the element holding its
    /// marked-content sequence and the standard-typed elements above it
    /// (ISO 32000-1 §14.8.4). `None` under the other orders, and for
    /// content the tree does not reach.
    pub structure: Option<Structure>,
    /// The alternate description that applies to the span (ISO 32000-1
    /// §14.9.3): the `/Alt` of the innermost marked-content sequence it was
    /// shown inside that has one, else, under
    /// [`ReadingOrder::StructureTree`], the `/Alt` of the nearest structure
    /// element above it. A description, not a replacement: `text` stays
    /// what was shown.
    pub alt: Option<String>,
    /// The `/Lang` of the innermost marked-content sequence declaring one
    /// (ISO 32000-1 §14.9.2.3). Under [`ReadingOrder::StructureTree`], failing
    /// that, the nearest structure element's, then the catalog default; an
    /// explicit empty string stops the search. The other orders do not read
    /// the structure tree, so `None` there leaves the language undecided:
    /// see `Document::language` for the default.
    pub lang: Option<String>,
    /// The expansion of the abbreviation or acronym the span shows (ISO
    /// 32000-1 §14.9.5): the `/E` of the innermost marked-content sequence
    /// it was shown inside that has one, else, under
    /// [`ReadingOrder::StructureTree`], the `/E` of the nearest structure
    /// element above it. Like `alt`, a description: `text` stays what was
    /// shown.
    pub expansion: Option<String>,
}

/// An axis-aligned line segment a page draws, in the same y-up user space as
/// `TextSpan`: a table border, a separator, an underline.
///
/// Endpoints are normalized (`start.x <= end.x`, `start.y <= end.y`) and
/// exactly axis-aligned: the near-constant coordinate is snapped to its
/// midpoint over the segment.
#[derive(Debug, Clone, PartialEq)]
pub struct Ruling {
    pub start: Point,
    pub end: Point,
    /// Stroke width in device space. Zero does not say how the ruling was
    /// drawn: a hairline stroke (`0 w`) and a thin filled rectangle's
    /// centerline both carry 0.0.
    pub width: f32,
}

/// One image a page draws, where it is drawn: image space's unit square
/// mapped through the CTM in force at its `Do` (or `BI`), as an
/// axis-aligned device-space box, with the native size and stencil flag its
/// dictionary states. Recorded without decoding a pixel — placement, not
/// content; `pdfboss_render::extract_page_images` has the pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedImage {
    /// 0-based index of the page the image is drawn on.
    pub page: usize,
    /// Device-space box `(x0, y0, x1, y1)`, y-up and normalized: the box
    /// around the image's four corners under the CTM, so a rotated image
    /// reports the box around its rotated outline. The same space as the
    /// page's media box (unrotated user space). Unclipped: an image the
    /// content places partly off the page reports the box the content gave
    /// it; intersecting with the page's boxes is the caller's decision.
    pub bbox: Rect,
    /// Native pixel width (`/Width`); 0 when the dictionary states none.
    pub width: u32,
    /// Native pixel height (`/Height`); 0 when the dictionary states none.
    pub height: u32,
    /// `/ImageMask true`: a 1-bit stencil that paints the fill color and
    /// carries no pixels of its own, which `extract_page_images` skips.
    pub stencil: bool,
    /// Drawn by an inline `BI … ID … EI` sequence rather than a `Do`.
    pub inline: bool,
}

/// Every image the page draws, where it draws it, in drawing order: image
/// XObjects reached through the page and every form it invokes, and inline
/// images. Images in optional-content layers the document's default
/// configuration turns off are excluded and counted in the report's
/// `hidden`, like text. Lenient like [`extract_spans`]: content that will
/// not read contributes nothing.
pub fn placed_images(doc: &Document, page: &Page) -> Result<Vec<PlacedImage>> {
    let oc = doc.oc_state();
    let (images, _) = block_on(extract::page_images_with(
        Immediate(doc),
        page,
        None,
        oc.as_ref(),
    ));
    Ok(images)
}

/// [`placed_images`] against any object source, `oc` gating hidden layers
/// as in [`extract_spans_with`], signed the same way for the same reasons.
pub async fn placed_images_with<S: AsyncObjectSource>(
    src: S,
    page: &Page,
    oc: Option<&OcState>,
) -> Result<Vec<PlacedImage>> {
    let (images, _) = extract::page_images_with(src, page, None, oc).await;
    Ok(images)
}

/// [`placed_images`] with the report of what could not be read, sharing
/// `fonts` across pages: the walk executes the page's text to keep its
/// state exact, so a caller placing the images of every page loads each
/// font once.
pub fn placed_images_reporting_cached(
    doc: &Document,
    page: &Page,
    fonts: &FontCache,
) -> Result<(Vec<PlacedImage>, ExtractReport)> {
    let oc = doc.oc_state();
    Ok(block_on(extract::page_images_with(
        Immediate(doc),
        page,
        Some(fonts),
        oc.as_ref(),
    )))
}

/// Extracts the page's raw text spans (position, size and font per span) in
/// the given [`ReadingOrder`]: as the content stream emits them for
/// [`ReadingOrder::Content`] and [`ReadingOrder::Geometric`] (position
/// sorting is the layout stage's work), by the structure tree for
/// [`ReadingOrder::StructureTree`] on a tagged page.
///
/// Lenient the way rendering is: content that will not fetch, decode, or
/// parse yields no spans rather than an error, so one unreadable stream
/// never costs a caller the rest of the document. Use
/// [`extract_spans_reporting`] to see what (if anything) was left out.
///
/// Content in optional-content layers the document's default configuration
/// turns off (ISO 32000-1 §8.11) is excluded, counted in
/// [`ExtractReport::hidden`]. The document-level entry points here read
/// that configuration themselves; the source-generic `_with` twins take it
/// as their `oc` parameter (`None` extracts every layer).
pub fn extract_spans(doc: &Document, page: &Page, order: ReadingOrder) -> Result<Vec<TextSpan>> {
    let oc = doc.oc_state();
    let structure = structure_for(doc, order);
    let (spans, _, _) = block_on(extract::page_spans_and_rulings_with(
        Immediate(doc),
        page,
        None,
        oc.as_ref(),
        structure.as_ref(),
        order,
    ));
    Ok(spans)
}

/// [`extract_spans`] against any object source, awaiting whatever I/O the
/// source needs to read the page.
///
/// This is the shared implementation [`extract_spans`] drives over
/// [`Immediate`] on the calling thread. `oc` is the document's
/// optional-content visibility — `Document::oc_state` sync, the async
/// document's `oc_state()` over a range-fetching source — and gates hidden
/// layers exactly as the document-level entry does; `None` extracts every
/// layer. `structure` is the document's structure tree
/// (`Document::structure_tree`, or the async document's
/// `structure_tree()`), read only under [`ReadingOrder::StructureTree`];
/// `None` there reads every page in content order.
///
/// The source is taken by value and the page by reference. That combination is
/// what a consumer needs to spawn the result: the future is `Send` over a source
/// that is `Send + Sync`, and `'static` as long as the borrow of `page` is
/// created inside the consumer's own `async move` block, which owns the page.
/// See `pdfboss_core::source`'s "Signing a shared algorithm".
pub async fn extract_spans_with<S: AsyncObjectSource>(
    src: S,
    page: &Page,
    oc: Option<&OcState>,
    structure: Option<&StructureTree>,
    order: ReadingOrder,
) -> Result<Vec<TextSpan>> {
    let (spans, _, _) =
        extract::page_spans_and_rulings_with(src, page, None, oc, structure, order).await;
    Ok(spans)
}

/// [`extract_spans`] with the report of what could not be read: an
/// [`ExtractReport`] whose entries name each skipped stream and why —
/// unsupported filters (the passthrough image codecs included), undecodable
/// bytes, unparseable content, missing resources, exhausted form limits.
/// An empty span list with an empty report really is an empty page.
pub fn extract_spans_reporting(
    doc: &Document,
    page: &Page,
    order: ReadingOrder,
) -> Result<(Vec<TextSpan>, ExtractReport)> {
    let oc = doc.oc_state();
    let structure = structure_for(doc, order);
    let (spans, _, report) = block_on(extract::page_spans_and_rulings_with(
        Immediate(doc),
        page,
        None,
        oc.as_ref(),
        structure.as_ref(),
        order,
    ));
    Ok((spans, report))
}

/// [`extract_spans_reporting`] against any object source. Signed like
/// [`extract_spans_with`], for the same reasons — `oc` gating included.
pub async fn extract_spans_reporting_with<S: AsyncObjectSource>(
    src: S,
    page: &Page,
    oc: Option<&OcState>,
    structure: Option<&StructureTree>,
    order: ReadingOrder,
) -> Result<(Vec<TextSpan>, ExtractReport)> {
    let (spans, _, report) =
        extract::page_spans_and_rulings_with(src, page, None, oc, structure, order).await;
    Ok((spans, report))
}

/// [`extract_spans_reporting`] with fonts cached across calls: a caller
/// walking a whole document passes one [`FontCache`] to every page, and each
/// font dictionary — descriptor, widths, encoding, ToUnicode and font-program
/// parsing included — loads once for the document instead of once per page.
/// The cache is `Send + Sync`, so a parallel page walk may share it.
///
/// The result is identical to calling [`extract_spans_reporting`] per page:
/// the cache is keyed by each font dictionary's object reference, never by
/// its resource name, and a reference resolves to the same dictionary on
/// every page of a document.
///
/// The optional-content state and the structure tree load per call. A
/// whole-document walk loads them once ([`Document::oc_state`],
/// [`structure_for`]) and passes them to
/// [`extract_spans_reporting_cached_with`] over
/// [`pdfboss_core::Immediate`] instead.
pub fn extract_spans_reporting_cached(
    doc: &Document,
    page: &Page,
    fonts: &FontCache,
    order: ReadingOrder,
) -> Result<(Vec<TextSpan>, ExtractReport)> {
    let oc = doc.oc_state();
    let structure = structure_for(doc, order);
    let (spans, _, report) = block_on(extract::page_spans_and_rulings_with(
        Immediate(doc),
        page,
        Some(fonts),
        oc.as_ref(),
        structure.as_ref(),
        order,
    ));
    Ok((spans, report))
}

/// [`extract_spans_reporting_cached`] against any object source. Signed like
/// [`extract_spans_with`], for the same reasons — `oc` gating included.
pub async fn extract_spans_reporting_cached_with<S: AsyncObjectSource>(
    src: S,
    page: &Page,
    fonts: &FontCache,
    oc: Option<&OcState>,
    structure: Option<&StructureTree>,
    order: ReadingOrder,
) -> Result<(Vec<TextSpan>, ExtractReport)> {
    let (spans, _, report) =
        extract::page_spans_and_rulings_with(src, page, Some(fonts), oc, structure, order).await;
    Ok((spans, report))
}

/// [`extract_spans_reporting`] plus the page's rulings: every axis-aligned
/// segment the content strokes, and the centerline of every thin filled
/// rectangle, in the same y-up user space as the spans. See [`Ruling`] for
/// the normalization the returned segments carry.
pub fn extract_spans_and_rulings_reporting(
    doc: &Document,
    page: &Page,
    order: ReadingOrder,
) -> Result<(Vec<TextSpan>, Vec<Ruling>, ExtractReport)> {
    let oc = doc.oc_state();
    let structure = structure_for(doc, order);
    let (spans, rulings, report) = block_on(extract::page_spans_and_rulings_with(
        Immediate(doc),
        page,
        None,
        oc.as_ref(),
        structure.as_ref(),
        order,
    ));
    Ok((spans, rulings, report))
}

/// [`extract_spans_and_rulings_reporting`] against any object source. Signed
/// like [`extract_spans_with`], for the same reasons — `oc` gating included.
pub async fn extract_spans_and_rulings_reporting_with<S: AsyncObjectSource>(
    src: S,
    page: &Page,
    oc: Option<&OcState>,
    structure: Option<&StructureTree>,
    order: ReadingOrder,
) -> Result<(Vec<TextSpan>, Vec<Ruling>, ExtractReport)> {
    let (spans, rulings, report) =
        extract::page_spans_and_rulings_with(src, page, None, oc, structure, order).await;
    Ok((spans, rulings, report))
}

/// [`extract_spans_and_rulings_reporting`] with fonts cached across calls —
/// the rulings twin of [`extract_spans_reporting_cached`], for a caller
/// walking a whole document page by page. Spans, rulings, and report are
/// identical to the uncached call's, for the same reason: the cache is keyed
/// by each font dictionary's object reference, never by its resource name,
/// and rulings never touch fonts at all. The optional-content state and the
/// structure tree load per call here too; a whole-document walk passes
/// them to [`extract_spans_and_rulings_reporting_cached_with`].
pub fn extract_spans_and_rulings_reporting_cached(
    doc: &Document,
    page: &Page,
    fonts: &FontCache,
    order: ReadingOrder,
) -> Result<(Vec<TextSpan>, Vec<Ruling>, ExtractReport)> {
    let oc = doc.oc_state();
    let structure = structure_for(doc, order);
    let (spans, rulings, report) = block_on(extract::page_spans_and_rulings_with(
        Immediate(doc),
        page,
        Some(fonts),
        oc.as_ref(),
        structure.as_ref(),
        order,
    ));
    Ok((spans, rulings, report))
}

/// [`extract_spans_and_rulings_reporting_cached`] against any object source.
/// Signed like [`extract_spans_with`], for the same reasons — `oc` gating
/// included.
pub async fn extract_spans_and_rulings_reporting_cached_with<S: AsyncObjectSource>(
    src: S,
    page: &Page,
    fonts: &FontCache,
    oc: Option<&OcState>,
    structure: Option<&StructureTree>,
    order: ReadingOrder,
) -> Result<(Vec<TextSpan>, Vec<Ruling>, ExtractReport)> {
    let (spans, rulings, report) =
        extract::page_spans_and_rulings_with(src, page, Some(fonts), oc, structure, order).await;
    Ok((spans, rulings, report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfboss_core::{resolve_with, BoxFuture, ObjRef, Object, Stream};
    use pdfboss_testkit::{simple_doc, PdfBuilder};
    use std::future::Future;

    /// A form's `/Matrix` translates the CTM under which its content runs
    /// (ISO 32000-1 §8.10.2): the nested span's baseline lands at the
    /// page-space position the outer text's `Td` moved to, offset by the
    /// form's own translation, not at the form's local coordinates.
    #[test]
    fn form_matrix_translates_the_nested_span() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> /XObject << /Fx 6 0 R >> >> \
             /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (out) Tj ET /Fx Do");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding >>",
        );
        // No own /Resources: falls back to the page's, so /F1 resolves.
        b.stream(
            6,
            "/Type /XObject /Subtype /Form /BBox [0 0 612 792] \
             /Matrix [1 0 0 1 0 -20]",
            b"BT /F1 12 Tf 72 720 Td (in) Tj ET",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans.len(), 2);
        assert!((spans[1].y - 700.0).abs() < 1e-3); // form matrix applied
    }

    // Covers ISO 32000-1 §9.2.2.
    #[test]
    fn extract_spans_sane_positions() {
        let doc = Document::load(simple_doc("Hi")).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans.len(), 1);
        let s = &spans[0];
        assert_eq!(s.text, "Hi");
        assert!((s.x - 72.0).abs() < 1e-3);
        assert!((s.y - 720.0).abs() < 1e-3);
        assert!((s.size - 12.0).abs() < 1e-3);
        assert_eq!(s.font, "F1");
    }

    /// The combined entry point carries the spans, the drawn rulings, and
    /// the completeness report through in one call.
    #[test]
    fn extract_spans_and_rulings_reports_both() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td (Hi) Tj ET 72 700 m 272 700 l S",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let (spans, rulings, report) =
            extract_spans_and_rulings_reporting(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].text, "Hi");
        assert_eq!(rulings.len(), 1);
        assert!((rulings[0].start.y - 700.0).abs() < 1e-3);
        assert!(report.is_complete());
    }

    /// A table border drawn as a thin filled bar with beveled (mitered)
    /// ends: two axis-aligned long edges, two slanted short ones. The bar's
    /// box is thin, so it reads as a ruling along its centerline exactly
    /// like a rectangular one.
    #[test]
    fn beveled_filled_bar_reads_as_a_ruling() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "70.87 594.07 m 541.13 594.07 l 540.38 593.32 l 71.62 593.32 l h f",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let (_, rulings, _) =
            extract_spans_and_rulings_reporting(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(rulings.len(), 1, "the beveled bar is one ruling");
        assert!((rulings[0].start.y - 593.7).abs() < 0.5);
        assert!((rulings[0].end.x - rulings[0].start.x - 470.0).abs() < 2.0);
    }

    #[test]
    fn extract_spans_ordering_multi_line() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td (top) Tj 0 -40 Td (bottom) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans.len(), 2);
        assert!(spans[0].y > spans[1].y);
        assert_eq!(spans[0].text, "top");
        assert_eq!(spans[1].text, "bottom");
        assert!(spans.iter().all(|s| s.size > 0.0 && s.x >= 0.0));
    }

    /// `font_name` carries the file's `/BaseFont` verbatim — subset prefix
    /// included — while `font` stays the resource name.
    #[test]
    fn span_font_name_is_the_base_font_verbatim() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (x) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+Times-Roman \
             /Encoding /WinAnsiEncoding >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans[0].font_name, "ABCDEF+Times-Roman");
        assert_eq!(spans[0].font, "F1");
    }

    /// A font dictionary with no `/BaseFont` falls back to the descriptor's
    /// `/FontName`; a missing or unloadable font resource yields an empty
    /// name.
    #[test]
    fn span_font_name_falls_back_to_descriptor_font_name() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R /F2 7 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (a) Tj /F2 12 Tf (b) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /Encoding /WinAnsiEncoding \
             /FontDescriptor 6 0 R >>",
        );
        b.object(6, "<< /Type /FontDescriptor /FontName /Nameless-Face >>");
        b.object(
            7,
            "<< /Type /Font /Subtype /Type1 /Encoding /WinAnsiEncoding >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans[0].font_name, "Nameless-Face");
        assert_eq!(spans[1].font_name, "");
    }

    /// Every span names the 0-based page it came from.
    #[test]
    fn span_carries_its_page_index() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 7 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (one) Tj ET");
        b.object(
            5,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 7 0 R >> >> /Contents 6 0 R >>",
        );
        b.stream(6, "", b"BT /F1 12 Tf 72 720 Td (two) Tj ET");
        b.object(
            7,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        for index in 0..2 {
            let page = doc.page(index).unwrap();
            let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
            assert_eq!(spans[0].page, index, "page {index}");
        }
    }

    /// The bbox spans origin to advance horizontally and the descriptor's
    /// `/Descent`..`/Ascent` vertically, both scaled by the effective size.
    // Covers ISO 32000-1 §9.8.1.
    #[test]
    fn span_bbox_uses_descriptor_metrics() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (Hi) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            "<< /Type /FontDescriptor /FontName /Helvetica \
             /Ascent 718 /Descent -207 >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        let s = &spans[0];
        assert!((s.bbox.x0 - s.x).abs() < 1e-3);
        assert!((s.bbox.x1 - s.end_x).abs() < 1e-3);
        assert!((s.bbox.y0 - (720.0 - 0.207 * 12.0)).abs() < 1e-3);
        assert!((s.bbox.y1 - (720.0 + 0.718 * 12.0)).abs() < 1e-3);
    }

    /// Without a descriptor the vertical extent falls back to 0.8 em above
    /// and 0.2 em below the baseline.
    #[test]
    fn span_bbox_defaults_to_em_fractions() {
        let doc = Document::load(simple_doc("Hi")).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        let s = &spans[0];
        assert!((s.bbox.y0 - (720.0 - 0.2 * 12.0)).abs() < 1e-3);
        assert!((s.bbox.y1 - (720.0 + 0.8 * 12.0)).abs() < 1e-3);
    }

    /// A descriptor stating `/CapHeight` but no `/Ascent` uses it for the
    /// upper edge.
    // Covers ISO 32000-1 §9.8.1.
    #[test]
    fn span_bbox_falls_back_to_cap_height() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (Hi) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            "<< /Type /FontDescriptor /FontName /Helvetica /CapHeight 700 >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!((spans[0].bbox.y1 - (720.0 + 0.7 * 12.0)).abs() < 1e-3);
        assert!((spans[0].bbox.y0 - (720.0 - 0.2 * 12.0)).abs() < 1e-3);
    }

    /// One page showing `Hi` in a 12 pt font whose descriptor is `descriptor`.
    fn span_with_descriptor(descriptor: &str) -> TextSpan {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (Hi) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            &format!("<< /Type /FontDescriptor /FontName /Helvetica {descriptor} >>"),
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        extract_spans(&doc, &page, ReadingOrder::Content)
            .unwrap()
            .remove(0)
    }

    /// A descriptor whose `/Ascent` and `/Descent` are zero (the math
    /// extension fonts of tectonic documents state exactly that) takes the
    /// vertical extent of its `/FontBBox`, the box every glyph fits in
    /// (ISO 32000-1 Table 122): a display integral whose ink hangs 2.2 em
    /// below the baseline is inside the span box instead of far above it.
    // Covers ISO 32000-1 §9.8.1.
    #[test]
    fn span_bbox_falls_back_to_font_bbox_when_ascent_and_descent_are_zero() {
        let s = span_with_descriptor(
            "/CapHeight 0 /Ascent 0 /Descent 0 /FontBBox [-24 -2960 1454 772]",
        );
        assert!(
            (s.bbox.y0 - (720.0 - 2.96 * 12.0)).abs() < 1e-3,
            "{}",
            s.bbox.y0
        );
        assert!(
            (s.bbox.y1 - (720.0 + 0.772 * 12.0)).abs() < 1e-3,
            "{}",
            s.bbox.y1
        );
    }

    /// `/FontBBox` outranks `/CapHeight` as the upper-edge fallback: the
    /// box top covers ascenders, the cap height does not.
    // Covers ISO 32000-1 §9.8.1.
    #[test]
    fn span_bbox_prefers_font_bbox_over_cap_height() {
        let s = span_with_descriptor("/CapHeight 700 /FontBBox [0 -250 1000 900]");
        assert!(
            (s.bbox.y1 - (720.0 + 0.9 * 12.0)).abs() < 1e-3,
            "{}",
            s.bbox.y1
        );
        assert!(
            (s.bbox.y0 - (720.0 - 0.25 * 12.0)).abs() < 1e-3,
            "{}",
            s.bbox.y0
        );
    }

    /// Stated `/Ascent` and `/Descent` still win over a (typically wider)
    /// `/FontBBox`.
    // Covers ISO 32000-1 §9.8.1.
    #[test]
    fn span_bbox_keeps_stated_ascent_and_descent_over_font_bbox() {
        let s = span_with_descriptor("/Ascent 718 /Descent -207 /FontBBox [-166 -225 1000 931]");
        assert!(
            (s.bbox.y1 - (720.0 + 0.718 * 12.0)).abs() < 1e-3,
            "{}",
            s.bbox.y1
        );
        assert!(
            (s.bbox.y0 - (720.0 - 0.207 * 12.0)).abs() < 1e-3,
            "{}",
            s.bbox.y0
        );
    }

    /// A degenerate `/FontBBox` (all zeros, a common producer placeholder)
    /// says nothing and leaves the em-fraction defaults in place.
    // Covers ISO 32000-1 §9.8.1.
    #[test]
    fn span_bbox_ignores_a_degenerate_font_bbox() {
        let s = span_with_descriptor("/FontBBox [0 0 0 0]");
        assert!(
            (s.bbox.y1 - (720.0 + 0.8 * 12.0)).abs() < 1e-3,
            "{}",
            s.bbox.y1
        );
        assert!(
            (s.bbox.y0 - (720.0 - 0.2 * 12.0)).abs() < 1e-3,
            "{}",
            s.bbox.y0
        );
    }

    /// A Type 3 font's descriptor values are in its own `/FontMatrix` glyph
    /// space, which this crate does not read, so its `/FontBBox` is no
    /// evidence: the em-fraction defaults stay.
    // Covers ISO 32000-1 §9.8.1.
    #[test]
    fn span_bbox_ignores_the_font_bbox_of_a_type3_font() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (H) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] \
             /FontMatrix [1 0 0 1 0 0] /CharProcs << /box 7 0 R >> \
             /Encoding << /Type /Encoding /Differences [72 /box] >> \
             /FirstChar 72 /LastChar 72 /Widths [1] /Resources << >> \
             /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            "<< /Type /FontDescriptor /FontName /Boxes /Flags 4 /FontBBox [0 0 1 1] \
             /ItalicAngle 0 /Ascent 0 /Descent 0 /CapHeight 0 /StemV 0 >>",
        );
        b.stream(7, "", b"1 0 d0 0 0 1 1 re f");
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let s = extract_spans(&doc, &page, ReadingOrder::Content)
            .unwrap()
            .remove(0);
        assert!(
            (s.bbox.y1 - (720.0 + 0.8 * 12.0)).abs() < 1e-3,
            "{}",
            s.bbox.y1
        );
        assert!(
            (s.bbox.y0 - (720.0 - 0.2 * 12.0)).abs() < 1e-3,
            "{}",
            s.bbox.y0
        );
    }

    /// Table 123 bit 1 (FixedPitch) surfaces as `monospace`.
    // Covers ISO 32000-1 §9.8.2.
    #[test]
    fn fixed_pitch_flag_marks_monospace() {
        let spans = flag_spans(1);
        assert!(spans[0].monospace);
        assert!(!spans[0].serif);
    }

    /// Table 123 bit 2 (Serif) surfaces as `serif`.
    // Covers ISO 32000-1 §14.8.2.4.3 and §9.8.2.
    #[test]
    fn serif_flag_marks_serif() {
        let spans = flag_spans(2);
        assert!(spans[0].serif);
        assert!(!spans[0].monospace);
    }

    /// One page shown with a font whose descriptor states `/Flags flags`.
    fn flag_spans(flags: u32) -> Vec<TextSpan> {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (x) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Custom \
             /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            &format!("<< /Type /FontDescriptor /FontName /Custom /Flags {flags} >>"),
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        extract_spans(&doc, &page, ReadingOrder::Content).unwrap()
    }

    /// The span records the text rise (`Ts`) it was shown under.
    // Covers ISO 32000-1 §9.3.7.
    #[test]
    fn span_carries_text_rise() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td (flat) Tj 5 Ts (up) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans[0].rise, 0.0);
        assert_eq!(spans[1].rise, 5.0);
    }

    /// A writing-mode-1 (`Identity-V`) font marks its spans vertical.
    // Covers ISO 32000-1 §9.7.6.1.
    #[test]
    fn span_marks_vertical_writing() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td <0001> Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /Identity-V \
             /DescendantFonts [6 0 R] /ToUnicode 7 0 R >>",
        );
        b.object(
            6,
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /X /DW 600 >>",
        );
        b.stream(
            7,
            "",
            b"1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
              1 beginbfchar <0001> <0041> endbfchar",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans[0].vertical);
    }

    /// Render modes 3 and 7 paint nothing (ISO 32000-1 Table 106) — the
    /// shape of an OCR text layer — and mark the span invisible; a later
    /// `Tr` back to a painting mode clears the mark.
    // Covers ISO 32000-1 §9.3.6.
    #[test]
    fn invisible_render_modes_mark_the_span() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td (seen) Tj 3 Tr (ocr) Tj 7 Tr (clip) Tj 0 Tr (back) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        let invisible: Vec<bool> = spans.iter().map(|s| s.invisible).collect();
        assert_eq!(invisible, [false, true, true, false]);
    }

    /// The fill color defaults to black (ISO 32000-1 §8.6.8).
    #[test]
    fn span_color_defaults_to_black() {
        let doc = Document::load(simple_doc("Hi")).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans[0].color, Some((0.0, 0.0, 0.0)));
    }

    /// `rg`, `g` and `k` set the span color, CMYK and gray converted to RGB.
    #[test]
    fn device_fill_colors_set_the_span_color() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td 1 0 0 rg (red) Tj 0.5 g (gray) Tj \
             1 0 0 0 k (cyan) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans[0].color, Some((1.0, 0.0, 0.0)));
        assert_eq!(spans[1].color, Some((0.5, 0.5, 0.5)));
        assert_eq!(spans[2].color, Some((0.0, 1.0, 1.0)));
    }

    /// `sc`/`scn` components are read by count — 1 gray, 3 RGB, 4 CMYK —
    /// whatever the named space, the same approximation every extractor
    /// makes without running the space's transform.
    #[test]
    fn sc_components_set_the_span_color_by_count() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td /DeviceRGB cs 0 1 0 sc (green) Tj \
             0.25 sc (dark) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans[0].color, Some((0.0, 1.0, 0.0)));
        assert_eq!(spans[1].color, Some((0.25, 0.25, 0.25)));
    }

    /// A pattern fill has no single color: the span says so with `None`
    /// rather than guessing.
    #[test]
    fn pattern_fill_leaves_color_unknown() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td /Pattern cs /P1 scn (patterned) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans[0].color, None);
    }

    /// A ruling drawn just below the baseline, covering the span, reads as
    /// an underline.
    #[test]
    fn an_underline_ruling_marks_the_span() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td (Hello) Tj ET 72 718.5 m 105 718.5 l S",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans[0].underline);
        assert!(!spans[0].strikethrough);
    }

    /// A ruling crossing the x-height band reads as a strikethrough.
    #[test]
    fn a_strikethrough_ruling_marks_the_span() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td (Hello) Tj ET 72 723.6 m 105 723.6 l S",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans[0].strikethrough);
        assert!(!spans[0].underline);
    }

    /// A ruling far from the baseline — a table border, a separator —
    /// decorates nothing.
    #[test]
    fn a_distant_ruling_marks_nothing() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td (Hello) Tj ET 72 700 m 105 700 l S",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(!spans[0].underline);
        assert!(!spans[0].strikethrough);
    }

    /// A ruling at underline height that barely overlaps the span — a
    /// neighbour's underline continuing past a word boundary does not
    /// count; the mark needs most of the span covered.
    #[test]
    fn an_underline_needs_most_of_the_span_covered() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td (Hello) Tj ET 100 718.5 m 130 718.5 l S",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(!spans[0].underline);
    }

    /// A ruling that runs far past the text it sits under is a border or a
    /// separator whatever its height: the flag needs the ruling to stop
    /// within an em of the text on both ends.
    #[test]
    fn a_ruling_running_past_the_text_is_not_an_underline() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td (Hello) Tj ET 60 718.5 m 300 718.5 l S",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(!spans[0].underline);
        assert!(!spans[0].strikethrough);
    }

    /// One border under two cells' text covers both spans, but the gap
    /// between them is wider than an em, so the covered text is two runs
    /// and the border fits neither.
    #[test]
    fn a_border_under_two_cells_is_not_an_underline() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td (Hello) Tj 128 0 Td (World) Tj ET 72 718.5 m 230 718.5 l S",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans.len(), 2);
        assert!(spans.iter().all(|s| !s.underline));
    }

    /// The box metrics are the box's offsets from the baseline, so
    /// `y + descent` and `y + ascent` are the box's bottom and top: the
    /// FontDescriptor's `/Descent` and `/Ascent` scaled by the size.
    // Covers ISO 32000-1 §9.8.1.
    #[test]
    fn ascent_and_descent_are_the_box_offsets_from_the_baseline() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (Hello) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Custom-Face \
             /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            "<< /Type /FontDescriptor /FontName /Custom-Face /Flags 32 \
             /Ascent 718 /Descent -207 >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        let s = &spans[0];
        assert!((s.ascent - 12.0 * 0.718).abs() < 1e-3);
        assert!((s.descent + 12.0 * 0.207).abs() < 1e-3);
        assert!((s.y + s.ascent - s.bbox.y1).abs() < 1e-4);
        assert!((s.y + s.descent - s.bbox.y0).abs() < 1e-4);
    }

    /// A filled rectangle about a line tall, painted before the text,
    /// lighter than it and stopping where the text does is a highlight; the
    /// span carries its color.
    #[test]
    fn a_fill_behind_the_text_is_a_highlight() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "1 1 0 rg 70 717 32 13 re f 0 g BT /F1 12 Tf 72 720 Td (Hello) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans[0].highlight);
        assert_eq!(spans[0].highlight_color, Some((1.0, 1.0, 0.0)));
        assert!(!spans[0].underline);
        assert!(!spans[0].strikethrough);
    }

    /// Shading that runs to the margin is a paragraph or cell background:
    /// a highlight stops within an em of the text on both ends.
    #[test]
    fn shading_running_past_the_text_is_not_a_highlight() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "1 1 0 rg 60 717 480 13 re f 0 g BT /F1 12 Tf 72 720 Td (Hello) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(!spans[0].highlight);
        assert_eq!(spans[0].highlight_color, None);
    }

    /// Bands that tile one shaded area are judged together: when one line's
    /// text happens to fill its band but the next line's does not, the area
    /// is shading and neither line is highlighted.
    #[test]
    fn a_shaded_area_is_not_a_highlight_when_one_of_its_lines_overhangs() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "1 1 0 rg 70 717 40 13 re f 70 704 40 13 re f 0 g \
             BT /F1 12 Tf 72 720 Td (Hello) Tj 0 -13 Td (Hi) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans.len(), 2);
        assert!(spans.iter().all(|s| !s.highlight));
    }

    /// A marker over two lines comes as one band per line, each ending
    /// where its line's text does: different extents, so each band is
    /// judged alone and both lines are highlighted.
    #[test]
    fn a_marker_over_two_lines_highlights_both() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "1 1 0 rg 70 717 32 13 re f 70 704 16 13 re f 0 g \
             BT /F1 12 Tf 72 720 Td (Hello) Tj 0 -13 Td (Hi) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans.len(), 2);
        assert!(spans.iter().all(|s| s.highlight));
    }

    /// A white box behind text is a knockout or a cell fill: a marker has
    /// a hue.
    #[test]
    fn a_white_band_behind_the_text_is_not_a_highlight() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "1 g 70 717 32 13 re f 0 g BT /F1 12 Tf 72 720 Td (Hello) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(!spans[0].highlight);
    }

    /// A dark banner behind light text is a design element: a marker is
    /// lighter than the ink over it.
    #[test]
    fn a_dark_banner_behind_light_text_is_not_a_highlight() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "0 0 0.5 rg 70 717 32 13 re f 1 g BT /F1 12 Tf 72 720 Td (Hello) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(!spans[0].highlight);
    }

    /// A fill painted after the text covers it rather than lying behind it.
    #[test]
    fn a_fill_painted_over_the_text_is_not_a_highlight() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "BT /F1 12 Tf 72 720 Td (Hello) Tj ET 1 1 0 rg 70 717 32 13 re f",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(!spans[0].highlight);
    }

    /// A panel much taller than the line is a box around the text rather
    /// than a marker over it.
    #[test]
    fn a_panel_taller_than_a_line_is_not_a_highlight() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "1 1 0 rg 70 700 32 100 re f 0 g BT /F1 12 Tf 72 720 Td (Hello) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(!spans[0].highlight);
    }

    /// A thin filled bar is a ruling, never a band: it underlines the text
    /// and cannot also highlight it.
    #[test]
    fn a_thin_filled_bar_underlines_and_never_highlights() {
        let doc = Document::load(pdfboss_testkit::doc_with_graphics(
            "0 g 72 718 30 0.8 re f BT /F1 12 Tf 72 720 Td (Hello) Tj ET",
        ))
        .unwrap();
        let page = doc.page(0).unwrap();
        let (spans, rulings, _) =
            extract_spans_and_rulings_reporting(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(rulings.len(), 1);
        assert!(spans[0].underline);
        assert!(!spans[0].highlight);
    }

    /// One page showing `content` with Helvetica as `/F1`, carrying one
    /// annotation per entry of `annots` (each an annotation dictionary
    /// body) in its `/Annots`.
    fn annotated_doc(content: &[u8], annots: &[&str]) -> Document {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        let refs: Vec<String> = (0..annots.len())
            .map(|i| format!("{} 0 R", 6 + i))
            .collect();
        b.object(
            3,
            &format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
                 /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R \
                 /Annots [{}] >>",
                refs.join(" ")
            ),
        );
        b.stream(4, "", content);
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding >>",
        );
        for (i, annot) in annots.iter().enumerate() {
            b.object(6 + i as u32, annot);
        }
        Document::load(b.build(1)).unwrap()
    }

    const HELLO: &[u8] = b"BT /F1 12 Tf 72 720 Td (Hello) Tj ET";

    /// A `/Highlight` annotation whose quadrilateral covers the span sets
    /// the flag and hands over its `/C` color.
    // Covers ISO 32000-1 §12.5.6.10.
    #[test]
    fn a_highlight_annotation_marks_the_span() {
        let doc = annotated_doc(
            HELLO,
            &[
                "<< /Type /Annot /Subtype /Highlight /Rect [70 716 102 731] /C [1 1 0] \
               /QuadPoints [70 731 102 731 70 716 102 716] >>",
            ],
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans[0].highlight);
        assert_eq!(spans[0].highlight_color, Some((1.0, 1.0, 0.0)));
        assert!(!spans[0].underline);
        assert!(!spans[0].strikethrough);
    }

    // Covers ISO 32000-1 §12.5.6.10.
    #[test]
    fn a_strikeout_annotation_marks_the_span() {
        let doc = annotated_doc(
            HELLO,
            &[
                "<< /Type /Annot /Subtype /StrikeOut /Rect [70 716 102 731] /C [1 0 0] \
               /QuadPoints [70 731 102 731 70 716 102 716] >>",
            ],
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans[0].strikethrough);
        assert!(!spans[0].underline);
        assert!(!spans[0].highlight);
    }

    // Covers ISO 32000-1 §12.5.6.10.
    #[test]
    fn an_underline_annotation_marks_the_span() {
        let doc = annotated_doc(
            HELLO,
            &[
                "<< /Type /Annot /Subtype /Underline /Rect [70 716 102 731] \
               /QuadPoints [70 731 102 731 70 716 102 716] >>",
            ],
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans[0].underline);
        assert!(!spans[0].strikethrough);
    }

    /// A squiggly underline is an underline.
    // Covers ISO 32000-1 §12.5.6.10.
    #[test]
    fn a_squiggly_annotation_reads_as_an_underline() {
        let doc = annotated_doc(
            HELLO,
            &["<< /Type /Annot /Subtype /Squiggly /Rect [70 716 102 731] \
               /QuadPoints [70 731 102 731 70 716 102 716] >>"],
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans[0].underline);
    }

    /// The vertex order of a quadrilateral does not matter: its box does.
    // Covers ISO 32000-1 §12.5.6.10.
    #[test]
    fn a_quadrilateral_marks_by_its_extent_whatever_its_vertex_order() {
        let doc = annotated_doc(
            HELLO,
            &[
                "<< /Type /Annot /Subtype /Highlight /Rect [70 716 102 731] \
               /QuadPoints [70 716 102 716 102 731 70 731] >>",
            ],
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans[0].highlight);
        assert_eq!(spans[0].highlight_color, None);
    }

    /// Without `/QuadPoints` the annotation's `/Rect` is the marked area.
    // Covers ISO 32000-1 §12.5.6.10.
    #[test]
    fn a_markup_annotation_without_quadpoints_marks_its_rect() {
        let doc = annotated_doc(
            HELLO,
            &["<< /Type /Annot /Subtype /Underline /Rect [102 731 70 716] >>"],
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans[0].underline);
    }

    /// A quadrilateral covering little of the span does not mark it: the
    /// same coverage rule drawn decorations follow.
    // Covers ISO 32000-1 §12.5.6.10.
    #[test]
    fn a_quadrilateral_covering_little_of_the_span_marks_nothing() {
        let doc = annotated_doc(
            HELLO,
            &["<< /Type /Annot /Subtype /Highlight /Rect [70 716 80 731] \
               /QuadPoints [70 731 80 731 70 716 80 716] >>"],
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(!spans[0].highlight);
    }

    /// A markup annotation flagged Hidden is not shown and marks nothing.
    // Covers ISO 32000-1 §12.5.3.
    #[test]
    fn a_hidden_markup_annotation_marks_nothing() {
        let doc = annotated_doc(
            HELLO,
            &[
                "<< /Type /Annot /Subtype /StrikeOut /F 2 /Rect [70 716 102 731] \
               /QuadPoints [70 731 102 731 70 716 102 716] >>",
            ],
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(!spans[0].strikethrough);
    }

    /// Only the text markup subtypes decorate: a link over the span is not
    /// an underline.
    // Covers ISO 32000-1 §12.5.6.5.
    #[test]
    fn a_link_annotation_marks_nothing() {
        let doc = annotated_doc(
            HELLO,
            &[
                "<< /Type /Annot /Subtype /Link /Rect [70 716 102 731] /Border [0 0 0] \
               /A << /S /URI /URI (https://example.com) >> >>",
            ],
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(!spans[0].underline);
        assert!(!spans[0].highlight);
    }

    /// The number of maximal runs of consecutive spans, in content order,
    /// on one baseline that carry `flag`.
    fn decorated_runs(spans: &[TextSpan], flag: impl Fn(&TextSpan) -> bool) -> usize {
        let mut runs = 0;
        let mut baseline: Option<f32> = None;
        for span in spans {
            if !flag(span) {
                baseline = None;
                continue;
            }
            if baseline.is_none_or(|y| (y - span.y).abs() > 0.01) {
                runs += 1;
            }
            baseline = Some(span.y);
        }
        runs
    }

    /// The decorations real pages carry, checked against their renders:
    /// underlined phrases and links, rule text struck through, marker
    /// highlights over words and over two full lines, and an OCR text layer
    /// with nothing drawn. Runs when `PDFBOSS_TEXT_REAL_DIR` names a
    /// directory holding the files; the pale row shading, cell borders and
    /// table background on the fourth page must not count.
    #[test]
    fn real_pages_carry_the_decorations_their_renders_show() {
        let Some(dir) = std::env::var_os("PDFBOSS_TEXT_REAL_DIR") else {
            eprintln!("PDFBOSS_TEXT_REAL_DIR unset; skipping");
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let first_page = |name: &str| {
            let doc = Document::open(dir.join(name)).unwrap();
            let page = doc.page(0).unwrap();
            extract_spans_and_rulings_reporting(&doc, &page, ReadingOrder::Content).unwrap()
        };
        let runs = |name: &str| {
            let (spans, _, report) = first_page(name);
            assert!(report.is_complete(), "{name}: {report:?}");
            (
                decorated_runs(&spans, |s| s.underline),
                decorated_runs(&spans, |s| s.strikethrough),
                decorated_runs(&spans, |s| s.highlight),
            )
        };
        assert_eq!(runs("text_simple__agent.pdf"), (1, 0, 0));
        assert_eq!(runs("text_simple__noa.pdf"), (4, 0, 0));
        assert_eq!(runs("text_simple__climbing.pdf"), (0, 2, 0));
        assert_eq!(runs("text_simple__marknotTable.pdf"), (10, 0, 12));
        let (spans, _, report) = first_page("text_ocr__abstract.pdf");
        assert!(report.is_complete());
        assert!(!spans.is_empty());
        assert!(spans.iter().all(|s| s.invisible));
        assert!(spans
            .iter()
            .all(|s| !s.underline && !s.strikethrough && !s.highlight));
    }

    /// The source-generic entry points take the optional-content state a
    /// document-owning caller can read (`Document::oc_state`, or the async
    /// document's `oc_state()`), so a hidden layer is excluded over any
    /// One page whose content stream is `content`, with Helvetica as `/F1`
    /// and `properties` as the page's `/Properties` resource dictionary.
    fn marked_doc(content: &[u8], properties: &str) -> Document {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            &format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
                 /Resources << /Font << /F1 5 0 R >> /Properties << {properties} >> >> \
                 /Contents 4 0 R >>"
            ),
        );
        b.stream(4, "", content);
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding >>",
        );
        Document::load(b.build(1)).unwrap()
    }

    /// Each character's glyph start moves by the advance of the glyphs
    /// before it, `Tc` and `Tz` included; the two characters an underscore
    /// ligature decodes to share their glyph's start; the last start plus
    /// the last advance is `end_x`.
    // Covers ISO 32000-1 §9.4.4.
    #[test]
    fn glyph_x_holds_one_start_per_character() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 10 Tf 2 Tc 50 Tz 72 720 Td (HAi\\225) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding \
             << /BaseEncoding /WinAnsiEncoding /Differences [65 /f_i] >> >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let span = extract_spans(&doc, &page, ReadingOrder::Content)
            .unwrap()
            .remove(0);
        assert_eq!(span.text, "Hfii\u{2022}");
        let glyph_x = &span.glyph_x;
        assert_eq!(glyph_x.len(), 5);
        assert!((glyph_x[0] - 72.0).abs() < 1e-3);
        assert!((glyph_x[1] - (72.0 + (7.22 + 2.0) * 0.5)).abs() < 1e-3);
        assert_eq!(glyph_x[1], glyph_x[2]);
        assert!(glyph_x[3] > glyph_x[2]);
        assert!((glyph_x[4] - glyph_x[3] - (2.22 + 2.0) * 0.5).abs() < 1e-3);
    }

    /// A span whose text has no character at U+0300 or above, umlauts and
    /// Latin Extended-A included, keeps no glyph starts.
    #[test]
    fn glyph_x_is_empty_below_u0300() {
        assert!(!keeps_glyph_x("Hello"));
        assert!(!keeps_glyph_x("Gr\u{FC}\u{DF}e \u{17D}"));
        assert!(keeps_glyph_x("\u{2022}"));
        assert!(keeps_glyph_x("a\u{301}"));
        assert!(keeps_glyph_x("\u{627}"));
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 10 Tf 72 720 Td (Gr\\374\\337e) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let span = extract_spans(&doc, &page, ReadingOrder::Content)
            .unwrap()
            .remove(0);
        assert_eq!(span.text, "Gr\u{FC}\u{DF}e");
        assert!(span.glyph_x.is_empty());
    }

    /// A span inside an `/Artifact` sequence carries the sequence's class
    /// and subtype; a generic `BMC` artifact has neither; real content has
    /// no artifact at all.
    // Covers ISO 32000-1 §14.8.2.2.
    #[test]
    fn artifact_marks_reach_the_spans() {
        let doc = marked_doc(
            b"BT /F1 10 Tf 72 770 Td /Artifact << /Type /Pagination /Subtype /Header >> BDC \
              (ACME) Tj EMC /Artifact BMC (rule) Tj EMC /Artifact /Bg BDC (wm) Tj EMC \
              0 -50 Td (body) Tj ET",
            "/Bg << /Type /Background >>",
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        let got: Vec<(&str, Option<&Artifact>)> = spans
            .iter()
            .map(|s| (s.text.as_str(), s.artifact.as_ref()))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "ACME",
                    Some(&Artifact {
                        kind: ArtifactKind::Pagination,
                        subtype: Some("Header".to_string()),
                    })
                ),
                (
                    "rule",
                    Some(&Artifact {
                        kind: ArtifactKind::Unspecified,
                        subtype: None,
                    })
                ),
                (
                    "wm",
                    Some(&Artifact {
                        kind: ArtifactKind::Background,
                        subtype: None,
                    })
                ),
                ("body", None),
            ]
        );
    }

    /// The clause's own example: a hyphenated German word whose shown
    /// `k-` stands for a `c`, so the extracted text reads Drucker. The
    /// replacement span keeps the geometry of the glyphs it stands for.
    // Covers ISO 32000-1 §14.8.2.4.2 and §14.9.4.
    #[test]
    fn actual_text_replaces_the_shown_glyphs() {
        let doc = marked_doc(
            b"BT /F1 12 Tf 72 720 Td (Dru) Tj /Span << /ActualText (c) >> BDC (k-) Tj EMC (ker) Tj ET",
            "",
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        let texts: Vec<&str> = spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["Dru", "c", "ker"]);
        assert!(
            spans[1].end_x > spans[1].x + 8.0,
            "the c keeps the advance of k-: {:?}",
            spans[1]
        );
    }

    /// Every string shown inside the sequence is one replacement: the
    /// first show carries the text, later shows only widen it. An empty
    /// replacement removes the sequence's text. A named property list and
    /// a UTF-16 value read like inline ones.
    // Covers ISO 32000-1 §14.9.4.
    #[test]
    fn actual_text_covers_the_whole_sequence_and_may_be_empty() {
        let doc = marked_doc(
            b"BT /F1 12 Tf 72 720 Td /Span << /ActualText (fi) >> BDC (f) Tj (i) Tj EMC \
              /Span << /ActualText () >> BDC (gone) Tj EMC \
              /Span /Eacute BDC (e) Tj EMC (nd) Tj ET",
            "/Eacute << /ActualText <FEFF00E9> >>",
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        let texts: Vec<&str> = spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["fi", "\u{E9}", "nd"]);
        // The ligature span spans both shown glyphs; the dropped word still
        // advanced the text matrix, so the next span starts past it.
        let f_width = 12.0 * 0.278;
        assert!(
            spans[0].end_x - spans[0].x > f_width * 1.5,
            "{:?}",
            spans[0]
        );
        assert!(spans[1].x > spans[0].end_x + 12.0, "{:?}", spans[1]);
    }

    /// A replacement shown turned a quarter keeps its font extents as
    /// ascent and descent when later shows widen it, rather than offsets
    /// measured along page y.
    #[test]
    fn a_turned_replacement_keeps_its_ascent_and_descent() {
        let spans_of = |content: &[u8]| -> Vec<TextSpan> {
            let doc = marked_doc(content, "");
            let page = doc.page(0).unwrap();
            extract_spans(&doc, &page, ReadingOrder::Content).unwrap()
        };
        let spans = spans_of(
            b"q 0 1 -1 0 150 10 cm BT /F1 12 Tf /Span << /ActualText (fi) >> BDC (f) Tj (i) Tj EMC ET Q",
        );
        let single = spans_of(
            b"q 0 1 -1 0 150 10 cm BT /F1 12 Tf /Span << /ActualText (f) >> BDC (f) Tj EMC ET Q",
        )
        .remove(0);
        assert_eq!(spans.len(), 1, "{spans:?}");
        let carrier = &spans[0];
        assert_eq!(carrier.rotate, 90);
        assert!(carrier.end_y > single.end_y, "{carrier:?}");
        assert!((carrier.ascent - single.ascent).abs() < 1e-3, "{carrier:?}");
        assert!(
            (carrier.descent - single.descent).abs() < 1e-3,
            "{carrier:?}"
        );
    }

    /// A word break inside a replacement is a space in the text: words are
    /// found in the Unicode character stream, ActualText included, not in
    /// glyph positions, so two glyph runs shown as one word come out as two
    /// words when the replacement says so.
    // Covers ISO 32000-1 §14.8.2.5 and §14.9.4.
    #[test]
    fn actual_text_spaces_are_word_breaks() {
        let doc = marked_doc(
            b"BT /F1 12 Tf 72 720 Td /Span << /ActualText (two words) >> BDC (twowords) Tj EMC ET",
            "",
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(texts(&spans), ["two words"]);
    }

    /// source exactly as the document-level entries exclude it; `None`
    /// still extracts every layer.
    // Covers ISO 32000-1 §7.7.2.
    #[test]
    fn the_source_generic_entry_points_honor_optional_content() {
        let mut b = PdfBuilder::new();
        b.object(
            1,
            "<< /Type /Catalog /Pages 2 0 R /OCProperties \
             << /OCGs [6 0 R] /D << /OFF [6 0 R] >> >> >>",
        );
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> \
             /Properties << /H 6 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(
            4,
            "",
            b"BT /F1 12 Tf 72 720 Td /OC /H BDC (hidden) Tj EMC (kept) Tj ET",
        );
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding >>",
        );
        b.object(6, "<< /Type /OCG /Name (hidden) >>");
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let oc = doc.oc_state();
        let gated = block_on(extract_spans_with(
            Immediate(&doc),
            &page,
            oc.as_ref(),
            None,
            ReadingOrder::Content,
        ))
        .unwrap();
        let texts: Vec<&str> = gated.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["kept"]);
        let all = block_on(extract_spans_with(
            Immediate(&doc),
            &page,
            None,
            None,
            ReadingOrder::Content,
        ))
        .unwrap();
        let texts: Vec<&str> = all.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["hidden", "kept"]);
    }

    /// FontDescriptor evidence: /Flags italic bit and /FontWeight.
    /// Verify the exact bit position against ISO 32000-1 Table 123 while
    /// implementing — bit 7 (mask 64) is Italic, bit 19 (mask 0x40000) is
    /// ForceBold — and cite the table in the implementation comment.
    // Covers ISO 32000-1 §14.8.2.4, §14.8.2.4.3 and §9.8.2.
    #[test]
    fn descriptor_flags_set_span_style() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (x) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Custom \
             /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            "<< /Type /FontDescriptor /FontName /Custom /Flags 64 /FontWeight 700 >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans[0].italic, "Flags bit 7 (mask 64) is Italic");
        assert!(spans[0].bold, "FontWeight 700 >= 600 is bold");
    }

    /// Table 122's font characteristics reach the span as the descriptor
    /// states them: the family decoded from its byte string, the stretch
    /// by its table name, the weight as written.
    // Covers ISO 32000-1 §9.8.1 and §14.8.2.4.3.
    #[test]
    fn descriptor_family_stretch_and_weight_reach_the_span() {
        let s = span_with_descriptor(
            "/FontFamily (Source Sans) /FontStretch /SemiCondensed /FontWeight 300",
        );
        assert_eq!(s.font_family, "Source Sans");
        assert_eq!(s.font_stretch, Some(FontStretch::SemiCondensed));
        assert_eq!(s.font_weight, Some(300.0));
        assert!(!s.bold, "a stated weight of 300 is not bold");
    }

    /// A descriptor that states none of the three gives an empty family
    /// and no stretch or weight, and a stretch name outside Table 122
    /// gives no stretch.
    // Covers ISO 32000-1 §9.8.1 and §14.8.2.4.3.
    #[test]
    fn descriptor_without_font_characteristics_gives_none() {
        let s = span_with_descriptor("/Flags 32");
        assert_eq!(s.font_family, "");
        assert_eq!(s.font_stretch, None);
        assert_eq!(s.font_weight, None);
        let s = span_with_descriptor("/FontStretch /Narrow /FontFamily <FEFF00C9006D>");
        assert_eq!(s.font_stretch, None, "Narrow is not a Table 122 name");
        assert_eq!(
            s.font_family, "Ém",
            "a UTF-16BE family decodes as a text string"
        );
    }

    /// The nine stretches round-trip through their table names and order
    /// from the narrowest to the widest.
    // Covers ISO 32000-1 §9.8.1.
    #[test]
    fn font_stretch_names_round_trip_in_table_order() {
        for stretch in FontStretch::ALL {
            assert_eq!(FontStretch::from_name(stretch.name()), Some(stretch));
        }
        assert!(FontStretch::UltraCondensed < FontStretch::Normal);
        assert!(FontStretch::Normal < FontStretch::UltraExpanded);
        assert_eq!(FontStretch::SemiExpanded.as_str(), "semi-expanded");
        assert_eq!(FontStretch::from_name("Wide"), None);
    }

    /// Table 122 `/StemV`: a thick dominant vertical stem marks a bold face
    /// whose descriptor carries neither a weight nor a telling name — the
    /// URW `-Medi` faces LaTeX embeds. A regular-width stem stays regular.
    // Covers ISO 32000-1 §14.8.2.4.3 and §9.8.1.
    #[test]
    fn thick_stemv_reads_as_bold() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R /F2 7 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (a) Tj /F2 12 Tf (b) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /NimbusRomNo9L-Medi \
             /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            "<< /Type /FontDescriptor /FontName /NimbusRomNo9L-Medi /Flags 4 /StemV 140 >>",
        );
        b.object(
            7,
            "<< /Type /Font /Subtype /Type1 /BaseFont /NimbusRomNo9L-Regu \
             /Encoding /WinAnsiEncoding /FontDescriptor 8 0 R >>",
        );
        b.object(
            8,
            "<< /Type /FontDescriptor /FontName /NimbusRomNo9L-Regu /Flags 4 /StemV 85 >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans[0].bold, "StemV 140 is a bold stem");
        assert!(!spans[1].bold, "StemV 85 is a regular stem");
    }

    /// A face whose name says Regular (or Light, Thin, Book) is not bold,
    /// whatever `/StemV` claims: design-tool exports write junk stem widths,
    /// and an explicit weight name outranks a derived one. An explicit
    /// `/FontWeight` still wins over the name.
    #[test]
    fn weight_name_vetoes_thick_stem() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R /F2 7 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (a) Tj /F2 12 Tf (b) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /AAAAAA+NeueMachina-Regular \
             /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            "<< /Type /FontDescriptor /FontName /AAAAAA+NeueMachina-Regular /Flags 4 /StemV 172 >>",
        );
        b.object(
            7,
            "<< /Type /Font /Subtype /Type1 /BaseFont /BBBBBB+NeueMachina-Light \
             /Encoding /WinAnsiEncoding /FontDescriptor 8 0 R >>",
        );
        b.object(
            8,
            "<< /Type /FontDescriptor /FontName /BBBBBB+NeueMachina-Light /Flags 4 \
             /StemV 172 /FontWeight 700 >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(
            !spans[0].bold,
            "a Regular-named face is not bold, whatever StemV claims"
        );
        assert!(
            spans[1].bold,
            "an explicit FontWeight 700 outranks the Light name"
        );
    }

    /// A stated `/FontWeight` outranks the stem in both directions: a face
    /// declared 400 is regular whatever junk `/StemV` carries. So is a face
    /// named Roman, and a face whose stem is too thick to be a stem at all:
    /// producers write 346 on Arial and 900 on unnamed CID fonts, and a
    /// page set in such a face is not a page of bold lines.
    #[test]
    fn stated_weight_roman_name_and_implausible_stem_are_not_bold() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R /F2 7 0 R /F3 9 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(
            4,
            "",
            b"BT /F1 12 Tf 72 720 Td (a) Tj /F2 12 Tf (b) Tj /F3 12 Tf (c) Tj ET",
        );
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /AAXXEC+ArialMT \
             /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            "<< /Type /FontDescriptor /FontName /AAXXEC+ArialMT /Flags 4 \
             /FontWeight 400 /StemV 346 >>",
        );
        b.object(
            7,
            "<< /Type /Font /Subtype /Type1 /BaseFont /AAADVG+HelveticaLTStd-Roman \
             /Encoding /WinAnsiEncoding /FontDescriptor 8 0 R >>",
        );
        b.object(
            8,
            "<< /Type /FontDescriptor /FontName /AAADVG+HelveticaLTStd-Roman /Flags 4 \
             /StemV 151 >>",
        );
        b.object(
            9,
            "<< /Type /Font /Subtype /Type1 /BaseFont /CIDFont+F1 \
             /Encoding /WinAnsiEncoding /FontDescriptor 10 0 R >>",
        );
        b.object(
            10,
            "<< /Type /FontDescriptor /FontName /CIDFont+F1 /Flags 6 /StemV 889 >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(!spans[0].bold, "FontWeight 400 outranks StemV 346");
        assert!(!spans[1].bold, "a Roman-named face is regular");
        assert!(!spans[2].bold, "StemV 889 is not a stem width");
    }

    /// The weight words match whole name parts, not substrings: Bookman is
    /// a family name, not the Book weight, so a Demi face whose only bold
    /// evidence is its thick stem keeps that evidence.
    #[test]
    fn family_name_containing_a_weight_word_is_not_a_veto() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (a) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Bookman-Demi \
             /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            "<< /Type /FontDescriptor /FontName /Bookman-Demi /Flags 4 /StemV 167 >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(
            spans[0].bold,
            "Bookman-Demi's thick stem still marks it bold"
        );
    }

    /// BaseFont-name fallback when no descriptor exists, and ItalicAngle.
    // Covers ISO 32000-1 §14.8.2.4.3 and §9.8.1.
    #[test]
    fn basefont_name_and_italic_angle_fallbacks() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (a) Tj /F2 12 Tf (b) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-BoldOblique \
             /Encoding /WinAnsiEncoding >>",
        );
        b.object(
            6,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman \
             /Encoding /WinAnsiEncoding /FontDescriptor 7 0 R >>",
        );
        b.object(
            7,
            "<< /Type /FontDescriptor /FontName /Times-Roman /ItalicAngle -12 >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(
            spans[0].bold && spans[0].italic,
            "BaseFont substrings Bold+Oblique"
        );
        assert!(!spans[1].bold && spans[1].italic, "ItalicAngle != 0 alone");
    }

    /// Type0: the descriptor hangs off the descendant font.
    // Covers ISO 32000-1 §9.7.6.1 and §9.8.3.1.
    #[test]
    fn type0_descendant_descriptor_sets_style() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td <0001> Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /Identity-H \
             /DescendantFonts [6 0 R] /ToUnicode 8 0 R >>",
        );
        b.object(
            6,
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /X /DW 600 \
             /FontDescriptor 7 0 R >>",
        );
        b.object(
            7,
            "<< /Type /FontDescriptor /FontName /X /Flags 64 /FontWeight 600 >>",
        );
        b.stream(
            8,
            "",
            b"1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
              1 beginbfchar <0001> <0041> endbfchar",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans[0].bold && spans[0].italic);
    }

    /// An asynchronous source that counts each reference resolution by
    /// object number and delegates to the document. Loading a font resolves
    /// its dictionary's reference exactly once, so the count makes cache
    /// hits observable without any instrumentation in the production code.
    struct Counting<'a> {
        inner: Immediate<&'a Document>,
        resolutions: std::cell::RefCell<std::collections::HashMap<u32, usize>>,
    }

    impl<'a> Counting<'a> {
        fn new(doc: &'a Document) -> Counting<'a> {
            Counting {
                inner: Immediate(doc),
                resolutions: std::cell::RefCell::new(std::collections::HashMap::new()),
            }
        }

        fn resolutions(&self, num: u32) -> usize {
            self.resolutions.borrow().get(&num).copied().unwrap_or(0)
        }
    }

    impl AsyncObjectSource for Counting<'_> {
        fn get(&self, r: ObjRef) -> BoxFuture<'_, Result<Object>> {
            self.inner.get(r)
        }

        fn stream_data<'b>(&'b self, s: &'b Stream) -> BoxFuture<'b, Result<Vec<u8>>> {
            self.inner.stream_data(s)
        }

        fn resolve<'b>(&'b self, o: &'b Object) -> BoxFuture<'b, Result<Object>> {
            if let Object::Ref(r) = o {
                *self.resolutions.borrow_mut().entry(r.num).or_insert(0) += 1;
            }
            self.inner.resolve(o)
        }
    }

    /// Two invocations of the same form used to load the form's font twice:
    /// every invocation started with an empty font map. The walk-level cache
    /// (no [`FontCache`] involved) must fetch the font dictionary once.
    #[test]
    fn a_font_reached_from_repeated_forms_loads_once_per_page() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /XObject << /Fx 6 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"/Fx Do /Fx Do");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding >>",
        );
        b.stream(
            6,
            "/Type /XObject /Subtype /Form /BBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >>",
            b"BT /F1 12 Tf 72 700 Td (x) Tj ET",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let counting = Counting::new(&doc);
        let (spans, report) = block_on(extract_spans_reporting_with(
            &counting,
            &page,
            None,
            None,
            ReadingOrder::Content,
        ))
        .unwrap();
        assert!(report.is_complete(), "unexpected skips: {report:?}");
        assert_eq!(spans.len(), 2, "both form invocations must show text");
        assert_eq!(
            counting.resolutions(5),
            1,
            "one font dictionary resolution per page walk"
        );
    }

    /// Repeated `gs` operators naming resources from one indirect
    /// `/ExtGState` category dictionary resolve that dictionary once per
    /// page walk, not once per operator — resolving hands out a deep clone
    /// of the whole category dictionary, which measured as a third of a
    /// form-heavy corpus extraction pass.
    #[test]
    fn a_resource_category_resolves_once_per_walk() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /ExtGState 5 0 R >> /Contents 4 0 R >>",
        );
        b.stream(
            4,
            "",
            b"/G1 gs 10 10 m 100 10 l S \
              /G1 gs 10 20 m 100 20 l S \
              /G1 gs 10 30 m 100 30 l S",
        );
        b.object(5, "<< /G1 << /LW 2 >> >>");
        let doc = Document::load(b.build(1)).unwrap();
        let page = doc.page(0).unwrap();
        let counting = Counting::new(&doc);
        let (_, rulings, report) = block_on(extract_spans_and_rulings_reporting_with(
            &counting,
            &page,
            None,
            None,
            ReadingOrder::Content,
        ))
        .unwrap();
        assert!(report.is_complete(), "unexpected skips: {report:?}");
        assert_eq!(rulings.len(), 3, "all three strokes extract");
        assert_eq!(
            counting.resolutions(5),
            1,
            "one category dictionary resolution per page walk"
        );
    }

    /// A two-page document whose pages bind the same font dictionary: with
    /// one [`FontCache`] passed to both extractions the dictionary is
    /// fetched once, and the spans are exactly the uncached call's.
    #[test]
    fn a_font_shared_across_pages_loads_once_per_document() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 7 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (one) Tj ET");
        b.object(
            5,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 7 0 R >> >> /Contents 6 0 R >>",
        );
        b.stream(6, "", b"BT /F1 12 Tf 72 720 Td (two) Tj ET");
        b.object(
            7,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let fonts = FontCache::default();
        let counting = Counting::new(&doc);
        let mut cached = Vec::new();
        for index in 0..2 {
            let page = doc.page(index).unwrap();
            let (spans, report) = block_on(extract_spans_reporting_cached_with(
                &counting,
                &page,
                &fonts,
                None,
                None,
                ReadingOrder::Content,
            ))
            .unwrap();
            assert!(report.is_complete(), "unexpected skips: {report:?}");
            cached.push(spans);
        }
        assert_eq!(
            counting.resolutions(7),
            1,
            "one font dictionary resolution per document"
        );
        for (index, spans) in cached.iter().enumerate() {
            let page = doc.page(index).unwrap();
            let plain = extract_spans_reporting(&doc, &page, ReadingOrder::Content)
                .unwrap()
                .0;
            assert_eq!(spans, &plain, "page {index} must extract identically");
        }
    }

    /// `/F1` on one page and `/F1` on the next may be different fonts: the
    /// shared cache is keyed by the font dictionary's object reference, so
    /// each page keeps its own binding. A cache keyed by resource name would
    /// hand page two the font of page one and fail here.
    #[test]
    fn a_shared_cache_keeps_the_name_binding_per_page() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 7 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (aa) Tj ET");
        b.object(
            5,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 8 0 R >> >> /Contents 6 0 R >>",
        );
        b.stream(6, "", b"BT /F1 12 Tf 72 720 Td (aa) Tj ET");
        b.object(
            7,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding /FirstChar 97 /LastChar 97 /Widths [500] >>",
        );
        b.object(
            8,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding /FirstChar 97 /LastChar 97 /Widths [1000] >>",
        );
        let doc = Document::load(b.build(1)).unwrap();
        let fonts = FontCache::default();
        let mut advances = Vec::new();
        for index in 0..2 {
            let page = doc.page(index).unwrap();
            let (spans, _) =
                extract_spans_reporting_cached(&doc, &page, &fonts, ReadingOrder::Content).unwrap();
            assert_eq!(spans.len(), 1);
            advances.push(spans[0].end_x - spans[0].x);
        }
        assert!(
            (advances[0] - 12.0).abs() < 1e-3,
            "page one: {}",
            advances[0]
        );
        assert!(
            (advances[1] - 24.0).abs() < 1e-3,
            "page two: {}",
            advances[1]
        );
    }

    /// An asynchronous source that answers everything with `null`.
    ///
    /// The heap field is load-bearing rather than decorative. rustc const-promotes
    /// a reference to a unit struct to `&'static`, so a unit stub would satisfy
    /// the `'static` assertion below even under a signature that assertion exists
    /// to reject — a test that cannot fail. A `Vec` cannot be promoted.
    ///
    /// It is also deliberately `Send + Sync`. The helpers inside the shared
    /// implementation borrow the source across their awaits, so the owning future
    /// is `Send` only when the source is `Sync`; every genuinely asynchronous
    /// source already is, because `resolve_with` requires it.
    struct NullSource {
        payload: Vec<u8>,
    }

    impl AsyncObjectSource for NullSource {
        fn get(&self, _r: ObjRef) -> BoxFuture<'_, Result<Object>> {
            Box::pin(std::future::ready(Ok(Object::Null)))
        }

        fn stream_data<'a>(&'a self, _s: &'a Stream) -> BoxFuture<'a, Result<Vec<u8>>> {
            Box::pin(std::future::ready(Ok(self.payload.clone())))
        }

        fn resolve<'a>(&'a self, o: &'a Object) -> BoxFuture<'a, Result<Object>> {
            Box::pin(resolve_with(self, o))
        }
    }

    /// The asynchronous entry point must produce a future a runtime's `spawn`
    /// and the Python bindings will accept, which means `Send + 'static`.
    ///
    /// The `async move` block is the shape a consumer actually writes: it owns
    /// the source and the page, and the borrow of the page that
    /// `extract_spans_with` takes is created inside it. That is what makes the
    /// future `'static` despite the `&Page` parameter — and asserting it here also
    /// pins `Page: Send + Sync`, since the block holds one across its awaits.
    ///
    /// Every other test in this crate now drives this same implementation through
    /// `block_on`, so behaviour is covered by the exact-string assertions above.
    /// What none of them can see is this type, which is the entire point of the
    /// exercise. The document is dropped first to show the page stands alone.
    #[test]
    fn the_async_entry_point_yields_a_spawnable_future() {
        fn assert_send_static<F: Future + Send + 'static>(_: &F) {}

        let doc = Document::load(simple_doc("Hello")).unwrap();
        let spans_page = doc.page(0).unwrap();
        drop(doc);

        let spans = async move {
            extract_spans_with(
                NullSource {
                    payload: Vec::new(),
                },
                &spans_page,
                None,
                None,
                ReadingOrder::Content,
            )
            .await
        };
        assert_send_static(&spans);

        // A source that resolves everything to null yields a page with no
        // contents, so driving this only proves the wiring is reachable.
        assert!(block_on(spans).unwrap().is_empty());
    }

    /// A one-page tagged document: the catalog names object 10 as the
    /// structure tree root, object 12 is the parent tree, and the page
    /// (object 3, `/StructParents 0`) shows `content` with `/F1` Helvetica.
    /// Objects 13 and 14 are two paragraphs, the left one holding marked
    /// content 0 and 2, the right one 1 and 3: tree order is 0, 2, 1, 3.
    fn tagged_doc(
        content: &[u8],
        page_extra: &str,
        extra: impl FnOnce(&mut PdfBuilder),
    ) -> Document {
        let mut b = PdfBuilder::new();
        b.object(
            1,
            "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 10 0 R >>",
        );
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            &format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /StructParents 0 \
                 /Resources << /Font << /F1 5 0 R >> {page_extra} >> /Contents 4 0 R >>"
            ),
        );
        b.stream(4, "", content);
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        );
        b.object(
            10,
            "<< /Type /StructTreeRoot /K [11 0 R] /ParentTree 12 0 R >>",
        );
        b.object(
            11,
            "<< /Type /StructElem /S /Document /P 10 0 R /K [13 0 R 14 0 R] >>",
        );
        b.object(12, "<< /Nums [0 [13 0 R 14 0 R 13 0 R 14 0 R]] >>");
        b.object(
            13,
            "<< /Type /StructElem /S /P /P 11 0 R /Pg 3 0 R /K [0 2] >>",
        );
        b.object(
            14,
            "<< /Type /StructElem /S /P /P 11 0 R /Pg 3 0 R /K [1 3] >>",
        );
        extra(&mut b);
        Document::load(b.build(1)).unwrap()
    }

    /// Two columns written bottom row first: stream order L2 R2 L1 R1,
    /// geometry L1 R1 / L2 R2, tree L1 L2 R1 R2: three orders, three
    /// different answers.
    const TWO_COLUMNS: &[u8] = b"BT /F1 12 Tf \
        /P << /MCID 2 >> BDC 1 0 0 1 72 680 Tm (L2) Tj EMC \
        /P << /MCID 3 >> BDC 1 0 0 1 300 680 Tm (R2) Tj EMC \
        /P << /MCID 0 >> BDC 1 0 0 1 72 700 Tm (L1) Tj EMC \
        /P << /MCID 1 >> BDC 1 0 0 1 300 700 Tm (R1) Tj EMC ET";

    fn texts(spans: &[TextSpan]) -> Vec<&str> {
        spans.iter().map(|s| s.text.as_str()).collect()
    }

    fn ordered(doc: &Document, order: ReadingOrder) -> (Vec<String>, ReadingOrder) {
        let page = doc.page(0).unwrap();
        let (spans, report) = extract_spans_reporting(doc, &page, order).unwrap();
        (spans.into_iter().map(|s| s.text).collect(), report.order)
    }

    #[test]
    fn reading_order_names_round_trip() {
        for order in ReadingOrder::ALL {
            assert_eq!(order.as_str().parse::<ReadingOrder>().unwrap(), order);
            assert_eq!(order.to_string(), order.as_str());
        }
        assert_eq!(ReadingOrder::default(), ReadingOrder::Content);
        assert!("bogus".parse::<ReadingOrder>().is_err());
    }

    #[test]
    fn content_order_is_the_stream_as_written() {
        let doc = tagged_doc(TWO_COLUMNS, "", |_| {});
        let (spans, order) = ordered(&doc, ReadingOrder::Content);
        assert_eq!(spans, ["L2", "R2", "L1", "R1"]);
        assert_eq!(order, ReadingOrder::Content);
    }

    #[test]
    fn geometric_order_extracts_the_stream_and_tags_the_report() {
        let doc = tagged_doc(TWO_COLUMNS, "", |_| {});
        let (spans, order) = ordered(&doc, ReadingOrder::Geometric);
        assert_eq!(spans, ["L2", "R2", "L1", "R1"]);
        assert_eq!(order, ReadingOrder::Geometric);
    }

    // Covers ISO 32000-1 §14.8.2 and §14.8.2.3.
    #[test]
    fn structure_tree_order_follows_the_tree() {
        let doc = tagged_doc(TWO_COLUMNS, "", |_| {});
        let (spans, order) = ordered(&doc, ReadingOrder::StructureTree);
        assert_eq!(spans, ["L1", "L2", "R1", "R2"]);
        assert_eq!(order, ReadingOrder::StructureTree);
    }

    // Covers ISO 32000-1 §14.8.4.3.
    #[test]
    fn structure_tree_order_attaches_each_span_s_standard_typed_ancestry() {
        // The left paragraph retagged as a heading: L1 and L2 sit in an H1,
        // R1 and R2 in a P, both under the Document element.
        let doc = tagged_doc(TWO_COLUMNS, "", |b| {
            b.object(
                13,
                "<< /Type /StructElem /S /H1 /P 11 0 R /Pg 3 0 R /K [0 2] >>",
            );
        });
        let page = doc.page(0).unwrap();
        let (spans, report) =
            extract_spans_reporting(&doc, &page, ReadingOrder::StructureTree).unwrap();
        assert_eq!(report.order, ReadingOrder::StructureTree);
        assert_eq!(texts(&spans), ["L1", "L2", "R1", "R2"]);
        let kinds = |span: &TextSpan| -> Vec<StandardType> {
            span.structure
                .as_ref()
                .unwrap()
                .path
                .iter()
                .map(|e| e.standard_type)
                .collect()
        };
        assert_eq!(
            spans[0].structure.as_ref().unwrap().standard_type,
            Some(StandardType::H1)
        );
        assert_eq!(kinds(&spans[0]), [StandardType::Document, StandardType::H1]);
        assert_eq!(kinds(&spans[1]), [StandardType::Document, StandardType::H1]);
        assert_eq!(kinds(&spans[2]), [StandardType::Document, StandardType::P]);
        let (spans, _) = extract_spans_reporting(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans.iter().all(|span| span.structure.is_none()));
    }

    /// A sequence's `/Alt`, inline or named, reaches every span shown inside
    /// it as a description, the shown text staying what it is.
    // Covers ISO 32000-1 §14.9.3.
    #[test]
    fn alternate_descriptions_from_property_lists_reach_the_spans() {
        let doc = marked_doc(
            b"BT /F1 12 Tf 72 720 Td /Span << /Alt (a smile) >> BDC (grin) Tj EMC \
              /Span /Named BDC (e) Tj EMC (plain) Tj ET",
            "/Named << /Alt <FEFF00E9> >>",
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        let texts: Vec<&str> = spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["grin", "e", "plain"]);
        assert_eq!(spans[0].alt.as_deref(), Some("a smile"));
        assert_eq!(spans[1].alt.as_deref(), Some("\u{e9}"));
        assert_eq!(spans[2].alt, None);
    }

    /// Under structure-tree order a span with no description of its own
    /// takes the nearest structure element's `/Alt`.
    // Covers ISO 32000-1 §14.9.3.
    #[test]
    fn alternate_descriptions_from_structure_elements_reach_the_spans() {
        let doc = tagged_doc(TWO_COLUMNS, "", |b| {
            b.object(
                13,
                "<< /Type /StructElem /S /Figure /P 11 0 R /Pg 3 0 R /K [0 2] /Alt (Left chart) >>",
            );
        });
        let page = doc.page(0).unwrap();
        let (spans, _) = extract_spans_reporting(&doc, &page, ReadingOrder::StructureTree).unwrap();
        assert_eq!(texts(&spans), ["L1", "L2", "R1", "R2"]);
        assert_eq!(spans[0].alt.as_deref(), Some("Left chart"));
        assert_eq!(spans[1].alt.as_deref(), Some("Left chart"));
        assert_eq!(spans[2].alt, None);
        let (spans, _) = extract_spans_reporting(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans.iter().all(|span| span.alt.is_none()));
    }

    /// A sequence's `/E`, inline or named, reaches every span shown inside
    /// it as the expansion of the abbreviation shown, the shown text staying
    /// what it is.
    // Covers ISO 32000-1 §14.9.5.
    #[test]
    fn expansions_from_property_lists_reach_the_spans() {
        let doc = marked_doc(
            b"BT /F1 12 Tf 72 720 Td /Span << /E (Portable Document Format) >> BDC (PDF) Tj EMC \
              /Span /Named BDC (ISO) Tj EMC (plain) Tj ET",
            "/Named << /E <FEFF00C9> >>",
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(texts(&spans), ["PDF", "ISO", "plain"]);
        assert_eq!(
            spans[0].expansion.as_deref(),
            Some("Portable Document Format")
        );
        assert_eq!(spans[1].expansion.as_deref(), Some("\u{c9}"));
        assert_eq!(spans[2].expansion, None);
    }

    /// Under structure-tree order a span with no expansion of its own takes
    /// the nearest structure element's `/E`.
    // Covers ISO 32000-1 §14.9.5.
    #[test]
    fn expansions_from_structure_elements_reach_the_spans() {
        let doc = tagged_doc(TWO_COLUMNS, "", |b| {
            b.object(
                13,
                "<< /Type /StructElem /S /Span /P 11 0 R /Pg 3 0 R /K [0 2] /E (Left column) >>",
            );
        });
        let page = doc.page(0).unwrap();
        let (spans, _) = extract_spans_reporting(&doc, &page, ReadingOrder::StructureTree).unwrap();
        assert_eq!(texts(&spans), ["L1", "L2", "R1", "R2"]);
        assert_eq!(spans[0].expansion.as_deref(), Some("Left column"));
        assert_eq!(spans[1].expansion.as_deref(), Some("Left column"));
        assert_eq!(spans[2].expansion, None);
        let (spans, _) = extract_spans_reporting(&doc, &page, ReadingOrder::Content).unwrap();
        assert!(spans.iter().all(|span| span.expansion.is_none()));
    }

    /// A sequence's `/Lang` reaches every span shown inside it; under
    /// structure-tree order a span with none takes the nearest structure
    /// element's, and a sequence's own language wins over the element's.
    // Covers ISO 32000-1 §14.9.2 and §14.9.2.3.
    #[test]
    fn natural_languages_reach_the_spans() {
        let doc = marked_doc(
            b"BT /F1 12 Tf 72 720 Td /Span << /Lang (fr) >> BDC (bonjour) Tj EMC (plain) Tj ET",
            "",
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        assert_eq!(spans[0].lang.as_deref(), Some("fr"));
        assert_eq!(spans[1].lang, None);

        // The left paragraph's element says de; its first sequence says fr.
        let content: &[u8] = b"BT /F1 12 Tf \
            /P << /MCID 0 /Lang (fr) >> BDC 1 0 0 1 72 700 Tm (L1) Tj EMC \
            /P << /MCID 2 >> BDC 1 0 0 1 72 680 Tm (L2) Tj EMC \
            /P << /MCID 1 >> BDC 1 0 0 1 300 700 Tm (R1) Tj EMC ET";
        let doc = tagged_doc(content, "", |b| {
            b.object(
                13,
                "<< /Type /StructElem /S /P /P 11 0 R /Pg 3 0 R /K [0 2] /Lang (de) >>",
            );
        });
        let page = doc.page(0).unwrap();
        let (spans, _) = extract_spans_reporting(&doc, &page, ReadingOrder::StructureTree).unwrap();
        assert_eq!(texts(&spans), ["L1", "L2", "R1"]);
        assert_eq!(spans[0].lang.as_deref(), Some("fr"));
        assert_eq!(spans[1].lang.as_deref(), Some("de"));
        assert_eq!(spans[2].lang, None);
        assert_eq!(doc.language(), None);
    }

    // Covers ISO 32000-1 §14.9.2.3.
    #[test]
    fn catalog_language_follows_marked_content_and_structure() {
        let content = b"BT /F1 12 Tf 72 720 Td \
            /P << /MCID 0 /Lang (fr) >> BDC (sequence) Tj \
                /Span << /Lang () >> BDC (unknown) Tj EMC EMC \
            /P << /MCID 2 >> BDC (paragraph) Tj EMC \
            /P << /MCID 1 >> BDC (ancestor) Tj EMC (plain) Tj ET";
        let doc = tagged_doc(content, "", |b| {
            b.object(
                1,
                "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 10 0 R /Lang (en) >>",
            );
            b.object(
                11,
                "<< /Type /StructElem /S /Document /P 10 0 R /K [13 0 R 14 0 R] /Lang (it) >>",
            );
            b.object(
                13,
                "<< /Type /StructElem /S /P /P 11 0 R /Pg 3 0 R /K [0 2] /Lang (de) >>",
            );
        });
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::StructureTree).unwrap();
        assert_eq!(
            texts(&spans),
            ["sequence", "unknown", "paragraph", "ancestor", "plain"]
        );
        assert_eq!(spans[0].lang.as_deref(), Some("fr"));
        assert_eq!(spans[1].lang.as_deref(), Some(""));
        assert_eq!(spans[2].lang.as_deref(), Some("de"));
        assert_eq!(spans[3].lang.as_deref(), Some("it"));
        assert_eq!(spans[4].lang.as_deref(), Some("en"));
    }

    // Covers ISO 32000-1 §14.9.2.3.
    #[test]
    fn empty_structure_language_blocks_the_catalog_default() {
        let doc = tagged_doc(TWO_COLUMNS, "", |b| {
            b.object(
                1,
                "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 10 0 R /Lang (en) >>",
            );
            b.object(
                13,
                "<< /Type /StructElem /S /P /P 11 0 R /Pg 3 0 R /K [0 2] /Lang () >>",
            );
        });
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::StructureTree).unwrap();
        assert_eq!(texts(&spans), ["L1", "L2", "R1", "R2"]);
        assert_eq!(spans[0].lang.as_deref(), Some(""));
        assert_eq!(spans[1].lang.as_deref(), Some(""));
        assert_eq!(spans[2].lang.as_deref(), Some("en"));
        assert_eq!(spans[3].lang.as_deref(), Some("en"));
    }

    /// Content and geometric order never look at the structure tree, so the
    /// catalog default must not stand in for a language an element declares.
    // Covers ISO 32000-1 §14.9.2.3.
    #[test]
    fn orders_that_skip_the_structure_tree_do_not_guess_the_catalog_language() {
        let doc = tagged_doc(TWO_COLUMNS, "", |b| {
            b.object(
                1,
                "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 10 0 R /Lang (en) >>",
            );
            b.object(
                13,
                "<< /Type /StructElem /S /P /P 11 0 R /Pg 3 0 R /K [0 2] /Lang (de) >>",
            );
        });
        let page = doc.page(0).unwrap();
        for order in [ReadingOrder::Content, ReadingOrder::Geometric] {
            let spans = extract_spans(&doc, &page, order).unwrap();
            assert!(spans.iter().all(|s| s.lang.is_none()), "{order:?}");
        }
        let spans = extract_spans(&doc, &page, ReadingOrder::StructureTree).unwrap();
        assert_eq!(spans[0].lang.as_deref(), Some("de"));
        assert_eq!(spans[2].lang.as_deref(), Some("en"));
    }

    // Covers ISO 32000-1 §14.9.2.3.
    #[test]
    fn untagged_pages_take_the_catalog_language_in_structure_order() {
        let content =
            b"BT /F1 12 Tf 72 720 Td (plain) Tj /Span << /Lang (fr) >> BDC (bonjour) Tj EMC ET";
        let doc = tagged_doc(content, "", |b| {
            b.object(1, "<< /Type /Catalog /Pages 2 0 R /Lang 6 0 R >>");
            b.object(6, "(en-US)");
        });
        let fork = doc.fork();
        let page = fork.page(0).unwrap();
        let src = Counting::new(&fork);
        for order in ReadingOrder::ALL {
            let spans = block_on(extract_spans_with(&src, &page, None, None, order)).unwrap();
            assert_eq!(texts(&spans), ["plain", "bonjour"]);
            let default = (order == ReadingOrder::StructureTree).then_some("en-US");
            assert_eq!(spans[0].lang.as_deref(), default, "{order:?}");
            assert_eq!(spans[1].lang.as_deref(), Some("fr"));
        }
        assert_eq!(src.resolutions(1), 0);
        assert_eq!(src.resolutions(6), 0);
    }

    /// The attribute objects of a span's element and ancestors travel with
    /// its structure.
    // Covers ISO 32000-1 §14.7.5.
    #[test]
    fn attribute_objects_reach_the_spans() {
        let doc = tagged_doc(TWO_COLUMNS, "", |b| {
            b.object(
                13,
                "<< /Type /StructElem /S /P /P 11 0 R /Pg 3 0 R /K [0 2] \
                 /A << /O /Layout /Placement /Block >> >>",
            );
        });
        let page = doc.page(0).unwrap();
        let (spans, _) = extract_spans_reporting(&doc, &page, ReadingOrder::StructureTree).unwrap();
        let attributes = &spans[0].structure.as_ref().unwrap().attributes;
        assert_eq!(attributes.len(), 1);
        assert_eq!(attributes[0].owner, "Layout");
        assert_eq!(attributes[0].element.num, 13);
        assert!(spans[2].structure.as_ref().unwrap().attributes.is_empty());
    }

    /// Inside a `/ReversedChars` sequence each show string's characters come
    /// back in logical order, a space at either end of the string staying
    /// where it was; text outside the sequence, and a sequence's
    /// `/ActualText`, are untouched.
    // Covers ISO 32000-1 §14.8.2.3.3.
    #[test]
    fn reversed_chars_sequences_put_their_strings_back_in_order() {
        let doc = marked_doc(
            b"BT /F1 12 Tf 72 720 Td \
              /ReversedChars BMC (\\225dlrow ) Tj (olleh) Tj EMC \
              /ReversedChars << /MCID 3 >> BDC ( cba) Tj EMC \
              /ReversedChars << /ActualText <FEFF006B0627> >> BDC (tpek) Tj EMC \
              (xyz) Tj ET",
            "",
        );
        let page = doc.page(0).unwrap();
        let spans = extract_spans(&doc, &page, ReadingOrder::Content).unwrap();
        let texts: Vec<&str> = spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(
            texts,
            ["world\u{2022} ", "hello", " abc", "k\u{627}", "xyz"]
        );
        let logical: Vec<bool> = spans.iter().map(|s| s.logical).collect();
        assert_eq!(logical, [true, true, true, true, false]);
        let world = &spans[0].glyph_x;
        assert_eq!(world.len(), 7);
        assert!(world[..6].windows(2).all(|pair| pair[0] > pair[1]));
        assert!(world[6] > world[0]);
        assert!(spans[1].glyph_x.is_empty());
        assert_eq!(*spans[3].glyph_x, [spans[3].x; 2]);
    }

    #[test]
    fn structure_tree_order_reads_an_untagged_document_in_content_order() {
        let doc = Document::load(pdfboss_testkit::multi_page_doc(&["one", "two"])).unwrap();
        let page = doc.page(1).unwrap();
        let (spans, report) =
            extract_spans_reporting(&doc, &page, ReadingOrder::StructureTree).unwrap();
        assert_eq!(texts(&spans), ["two"]);
        assert_eq!(report.order, ReadingOrder::Content);
    }

    // Covers ISO 32000-1 §14.8.2.3.
    #[test]
    fn a_page_the_tree_does_not_reach_reads_in_content_order() {
        // Marked content on the page, but the parent tree keys 0 to nothing.
        let doc = tagged_doc(TWO_COLUMNS, "", |b| {
            b.object(12, "<< /Nums [7 [13 0 R]] >>");
        });
        let (spans, order) = ordered(&doc, ReadingOrder::StructureTree);
        assert_eq!(spans, ["L2", "R2", "L1", "R1"]);
        assert_eq!(order, ReadingOrder::Content);
    }

    #[test]
    fn untagged_content_keeps_its_place_after_the_tagged_content_before_it() {
        let content = b"BT /F1 12 Tf \
            /P << /MCID 2 >> BDC 1 0 0 1 72 680 Tm (L2) Tj EMC \
            /Artifact BMC 1 0 0 1 72 40 Tm (footer) Tj EMC \
            /P << /MCID 3 >> BDC 1 0 0 1 300 680 Tm (R2) Tj EMC \
            /P << /MCID 0 >> BDC 1 0 0 1 72 700 Tm (L1) Tj EMC \
            /P << /MCID 1 >> BDC 1 0 0 1 300 700 Tm (R1) Tj EMC ET";
        let doc = tagged_doc(content, "", |_| {});
        let (spans, _) = ordered(&doc, ReadingOrder::StructureTree);
        assert_eq!(spans, ["L1", "L2", "footer", "R1", "R2"]);
    }

    // Covers ISO 32000-1 §14.6.2.
    #[test]
    fn named_marked_content_properties_are_read() {
        let content = b"BT /F1 12 Tf \
            /P /M2 BDC 1 0 0 1 72 680 Tm (L2) Tj EMC \
            /P /M3 BDC 1 0 0 1 300 680 Tm (R2) Tj EMC \
            /P /M0 BDC 1 0 0 1 72 700 Tm (L1) Tj EMC \
            /P /M1 BDC 1 0 0 1 300 700 Tm (R1) Tj EMC ET";
        let props = "/Properties << /M0 << /MCID 0 >> /M1 << /MCID 1 >> \
                     /M2 << /MCID 2 >> /M3 << /MCID 3 >> >>";
        let doc = tagged_doc(content, props, |_| {});
        let (spans, order) = ordered(&doc, ReadingOrder::StructureTree);
        assert_eq!(spans, ["L1", "L2", "R1", "R2"]);
        assert_eq!(order, ReadingOrder::StructureTree);
    }

    // Covers ISO 32000-1 §14.7.4.2 and §14.7.4.4.
    #[test]
    fn a_form_files_its_marked_content_under_its_own_parents_key() {
        // The page holds the right column (key 0, ids 1 and 3 in element
        // 14); a form with `/StructParents 1` holds the left column, its
        // ids 0 and 1 in element 13.
        let content = b"BT /F1 12 Tf \
            /P << /MCID 3 >> BDC 1 0 0 1 300 680 Tm (R2) Tj EMC \
            /P << /MCID 1 >> BDC 1 0 0 1 300 700 Tm (R1) Tj EMC ET /Fx Do";
        let doc = tagged_doc(content, "/XObject << /Fx 6 0 R >>", |b| {
            b.stream(
                6,
                "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /StructParents 1",
                b"BT /F1 12 Tf \
                  /P << /MCID 1 >> BDC 1 0 0 1 72 680 Tm (L2) Tj EMC \
                  /P << /MCID 0 >> BDC 1 0 0 1 72 700 Tm (L1) Tj EMC ET",
            );
            b.object(
                12,
                "<< /Nums [0 [null 14 0 R null 14 0 R] 1 [13 0 R 13 0 R]] >>",
            );
            b.object(
                13,
                "<< /Type /StructElem /S /P /P 11 0 R /Pg 3 0 R /K [0 1] >>",
            );
        });
        let (spans, order) = ordered(&doc, ReadingOrder::StructureTree);
        assert_eq!(spans, ["L1", "L2", "R1", "R2"]);
        assert_eq!(order, ReadingOrder::StructureTree);
    }
}
