//! Content-op execution against a graphics state stack: transforms, colors,
//! clipping, ExtGState, form XObject recursion, and paint dispatch.
//!
//! Everything the render approximates or drops -- except the glyph tiers,
//! which the caller chooses -- is recorded in the [`RenderReport`] this
//! module returns, along with every content stream and image leniency
//! drop, so no caller is handed a blank page it cannot account for.

use pdfboss_core::FastMap;
use std::sync::Arc;

use pdfboss_core::content::{parse_content, ImageParams, Op, TextItem};
use pdfboss_core::geom::{Matrix, Point};
use pdfboss_core::{
    block_on, content_stream_data_with, page_content_with, AsyncObjectSource, Dict, Document,
    Error, Immediate, Name, Object, Page, Result, Stream,
};

use crate::annot;
use crate::color::{self, ColorSpace};
use crate::glyph::{GlyphFallback, GlyphFont};
use crate::image::{self, DrawParams};
use crate::path::{PathBuilder, Subpath};
use crate::raster::{
    capture_spans, composite_group, copy_region, fill_path, fill_spans, mix_group, BlendMode,
    FillRule, Mask, RasterScratch, SpanSet,
};
use crate::shading::{load_functions, Functions, Shading, MAX_COMPS};
use crate::stroke::{stroke_path, LineCap, LineJoin, StrokeStyle};
#[cfg(feature = "substitute-fonts")]
use crate::substitute::BuiltinProvider;
use crate::substitute::{DirProvider, SubstituteProvider};
use crate::type3::Type3Font;
use crate::{
    GlyphPainting, Pixmap, RenderOptions, RenderReport, SkipReason, SkippedKind, SubstituteSource,
};

/// Maximum `q`/`Q` nesting depth.
///
/// Covers ISO 32000-1 §8.4.2.
const MAX_GSTATE_DEPTH: usize = 64;
/// Maximum form XObject recursion depth.
pub(crate) const MAX_FORM_DEPTH: u32 = 16;
/// Maximum pixmap side length, guarding malformed boxes and huge scales.
const MAX_SIDE: f32 = 16384.0;
/// Bound on `Executor::clip_cache`'s size: many real documents repeat the
/// exact same clip path (often a page-bounds "reset" rect) hundreds of times
/// per page, which used to re-rasterize it from scratch every time. Capped
/// like `GlyphFont`'s `flat_cache` so a pathological stream minting endless
/// distinct clip paths can't grow this unboundedly.
const MAX_CLIP_CACHE: usize = 256;

/// Identifies a clip path by its exact flattened (device-space) geometry and
/// fill rule, so an identical clip repeated later in the same page reuses
/// its rasterized [`Mask`] instead of rebuilding it. `f32` coordinates are
/// compared by bit pattern (exact match only — this is a cache key, not a
/// geometric equivalence test, so two paths that are merely numerically
/// close still miss and just re-rasterize).
#[derive(PartialEq, Eq, Hash, Clone)]
struct ClipKey {
    even_odd: bool,
    subpaths: Vec<(bool, Vec<(u32, u32)>)>,
}

impl ClipKey {
    fn new(polys: &[Subpath], rule: FillRule) -> ClipKey {
        ClipKey {
            even_odd: rule == FillRule::EvenOdd,
            subpaths: polys
                .iter()
                .map(|s| {
                    (
                        s.closed,
                        s.points
                            .iter()
                            .map(|p| (p.x.to_bits(), p.y.to_bits()))
                            .collect(),
                    )
                })
                .collect(),
        }
    }
}

/// The graphics state carried across operators and saved/restored by
/// `q`/`Q`.
///
/// Covers ISO 32000-1 §8.4.1, §9.3.1 and §9.3.6.
#[derive(Debug, Clone)]
struct GState {
    /// Current transformation matrix, user space to device pixels.
    ctm: Matrix,
    fill_space: ColorSpace,
    stroke_space: ColorSpace,
    /// Fill color already converted to RGB in 0..=1.
    fill_rgb: [f32; 3],
    stroke_rgb: [f32; 3],
    /// A `/Pattern` fill space is active. Shading patterns (`/PatternType
    /// 2`) paint their gradient; everything else paints the mid-gray
    /// stand-in and reports.
    fill_pattern: bool,
    stroke_pattern: bool,
    /// The pattern resource `scn`/`SCN` named, resolved at paint time.
    fill_pattern_name: Option<String>,
    stroke_pattern_name: Option<String>,
    /// Line width in user space.
    line_width: f32,
    /// Line cap style (`J`, `/LC`).
    line_cap: LineCap,
    /// Line join style (`j`, `/LJ`).
    line_join: LineJoin,
    /// Miter limit (`M`, `/ML`), 1 or more.
    miter_limit: f32,
    /// Dash pattern lengths in user space (empty = solid).
    dash: Vec<f32>,
    dash_phase: f32,
    /// Active blend mode (`/BM`); every mode paints, see [`BlendMode`].
    blend_mode: BlendMode,
    /// Constant fill alpha (`ca`).
    fill_alpha: f32,
    /// Constant stroke alpha (`CA`).
    stroke_alpha: f32,
    /// Text rendering mode (`Tr`, ISO 32000-1 §9.3.6) — graphics state
    /// (Table 104), so `Q` restores it; producers bracket their hidden OCR
    /// layer with `q 3 Tr … Q` and never issue `0 Tr`. Modes 3 and 7 paint
    /// nothing — painting a hidden OCR layer double-prints every searchable
    /// scan. The other modes all paint as fills here: stroking and clipping
    /// text are approximated by the shape they share.
    text_render: i32,
    /// Active group soft mask (`/SMask` in `/ExtGState`), a device-space
    /// coverage mask multiplied into every paint alongside the clip. Its
    /// own field, never folded into `clip`: `/SMask /None` must reset it
    /// and `q`/`Q` must restore it independently.
    soft_mask: Option<Arc<Mask>>,
    /// Active clip as a device-space coverage mask. Shared behind an `Arc` so
    /// that saving state (`q`) and entering a form clone the graphics state
    /// without copying the full-page mask buffer; a new clip always builds a
    /// fresh `Mask`, so this is effectively clone-on-write.
    clip: Option<Arc<Mask>>,
    /// Text state parameters (`Tc`/`Tw`/`Tz`/`TL`/`Tf`/`Ts`). Graphics
    /// state per ISO 32000-1 §9.3.1 (Table 51), exactly like `text_render`:
    /// `Q` restores them — Quartz brackets each run as `q BT … Tc … ET Q`
    /// and relies on it — while `BT`/`ET` leaves them alone.
    text: TextParams,
}

/// The `q`/`Q`-scoped text parameters carried inside [`GState`]. The text
/// and line matrices stay outside in [`TextState`]: they reset at `BT`.
#[derive(Clone)]
struct TextParams {
    font: LoadedFont,
    /// A `/Type3` font whose glyphs paint by re-entering the executor per
    /// CharProc (ISO 32000-1 §9.6.5). Invariant: at most one of `font`
    /// (outline) / `type3` is `Some`.
    type3: Option<Arc<Type3Font>>,
    size: f32,
    char_spacing: f32,
    word_spacing: f32,
    /// Horizontal scale as a fraction (`Tz` / 100).
    horiz: f32,
    leading: f32,
    rise: f32,
}

impl Default for TextParams {
    fn default() -> TextParams {
        TextParams {
            font: None,
            type3: None,
            size: 0.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            horiz: 1.0,
            leading: 0.0,
            rise: 0.0,
        }
    }
}

impl std::fmt::Debug for TextParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextParams")
            .field("font", &self.font.as_ref().map(|(_, label, _, _)| label))
            .field("type3", &self.type3.is_some())
            .field("size", &self.size)
            .field("char_spacing", &self.char_spacing)
            .field("word_spacing", &self.word_spacing)
            .field("horiz", &self.horiz)
            .field("leading", &self.leading)
            .field("rise", &self.rise)
            .finish()
    }
}

impl GState {
    /// Covers ISO 32000-1 §8.3.2.3 and §8.4.1.
    fn new(ctm: Matrix) -> GState {
        GState {
            ctm,
            fill_space: ColorSpace::DeviceGray,
            stroke_space: ColorSpace::DeviceGray,
            fill_rgb: [0.0; 3],
            stroke_rgb: [0.0; 3],
            fill_pattern: false,
            stroke_pattern: false,
            fill_pattern_name: None,
            stroke_pattern_name: None,
            line_width: 1.0,
            text_render: 0,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            miter_limit: 10.0,
            dash: Vec::new(),
            dash_phase: 0.0,
            blend_mode: BlendMode::default(),
            soft_mask: None,
            fill_alpha: 1.0,
            stroke_alpha: 1.0,
            clip: None,
            text: TextParams::default(),
        }
    }

    /// The fill color as RGBA8 (patterns paint mid-gray, documented v0.1
    /// approximation). A `/Separation /None` fill is fully transparent:
    /// painting in that space never marks the page (ISO 32000-1 §8.6.6.4),
    /// and the rasterizer drops a zero-alpha colour before touching a pixel.
    ///
    /// Covers ISO 32000-1 §8.6.6.4.
    fn fill_rgba8(&self) -> [u8; 4] {
        let rgb = if self.fill_pattern {
            [0.5; 3]
        } else {
            self.fill_rgb
        };
        marking_rgba8(rgb, &self.fill_space)
    }

    /// The line width, cap, join and miter limit the stroker paints with.
    ///
    /// Covers ISO 32000-1 §8.4.3.3, §8.4.3.4 and §8.4.3.5.
    fn stroke_style(&self) -> StrokeStyle {
        StrokeStyle {
            width: self.line_width,
            cap: self.line_cap,
            join: self.line_join,
            miter_limit: self.miter_limit,
        }
    }

    /// The stroke color as RGBA8, transparent for `/Separation /None` like
    /// [`GState::fill_rgba8`].
    ///
    /// Covers ISO 32000-1 §8.6.6.4.
    fn stroke_rgba8(&self) -> [u8; 4] {
        let rgb = if self.stroke_pattern {
            [0.5; 3]
        } else {
            self.stroke_rgb
        };
        marking_rgba8(rgb, &self.stroke_space)
    }
}

/// A loaded, paintable outline font paired with the name report entries
/// know it by — its `/BaseFont`, or the `Tf` resource name when the
/// dictionary has none — and its per-glyph fallback plan (`Some` only for
/// an embedded simple font at `Full` with a provider, see
/// [`GlyphFont::fallback`]) — or `None` for a font whose glyphs cannot be
/// drawn (the [`crate::GlyphPainting`] tier, or a load failure).
type LoadedFont = Option<(Arc<GlyphFont>, Arc<str>, Option<Arc<GlyphFallback>>, FaceId)>;

/// Which face a glyph came from, for [`SpanKey`]. A font the resources
/// reach through an object reference is the same face on every page and in
/// every worker's copy of the document, so the reference names it and two
/// copies of one font agree. A font written as a direct dictionary has no
/// reference and takes a number unique within this process; only the one
/// page that can see it ever compares that number.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum FaceId {
    Ref(pdfboss_core::ObjRef),
    Local(u64),
}

/// The next number for a face loaded from a direct dictionary.
fn next_local_face() -> FaceId {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    FaceId::Local(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

/// The exact bits of a transform's linear part, which is all a flattened
/// glyph outline depends on.
fn linear_bits(m: Matrix) -> [u32; 4] {
    [m.a.to_bits(), m.b.to_bits(), m.c.to_bits(), m.d.to_bits()]
}

/// [`LoadedFont`] as the cross-page [`crate::RenderCache`] stores it.
pub(crate) type SharedGlyphFont = LoadedFont;

/// Upper bound on tiles one pattern paint may plan. Real hatchings use
/// hundreds to a few thousand cells; the cap only stops a hostile step
/// (`/XStep 0.001` over a full page) from demanding unbounded work, and
/// hitting it reports the paint as dropped rather than tiling partially.
const MAX_PATTERN_TILES: i64 = 65536;

/// What a resolved `/Pattern` color paints as. The matrix maps pattern
/// space to device pixels: `/Matrix` ∘ the invoking stream's pattern base
/// (§8.7.3.1 — patterns do not move with `cm`). It rides alongside the
/// loaded pattern rather than inside it because the base differs per
/// invoking stream while the pattern itself does not, which is what lets
/// [`Executor::pattern_cache`] share one load across paints.
enum PatternPaint {
    /// A shading pattern (`/PatternType 2`).
    Shading(Arc<Shading>, Matrix),
    /// A tiling pattern (`/PatternType 1`), ready to plan cell frames from.
    Tiling(Arc<TilingPattern>, Matrix),
}

/// A loaded tiling-pattern cell (ISO 32000-1 §8.7.3), everything about the
/// pattern object itself and nothing about any particular paint.
struct TilingPattern {
    /// The cell's content stream, shared into every tile's frame.
    ops: Arc<[Op]>,
    /// The cell's own `/Resources`, prepended to the invoking chain.
    resources: Option<Arc<Dict>>,
    /// Normalized cell bounds in pattern space; also each tile's clip.
    bbox: [f32; 4],
    xstep: f32,
    ystep: f32,
    /// `/PaintType 2`: the cell paints in the `scn` color, its own color
    /// operators ignored under the executor's color lock.
    uncolored: bool,
}

/// Bound on `Executor::pattern_cache`'s size, capping memory like
/// [`MAX_CLIP_CACHE`] against a hostile file minting endless distinct
/// pattern objects. Real pages use a handful of patterns each.
const MAX_PATTERN_CACHE: usize = 256;

/// A pattern that loaded successfully earlier in this page render, keyed by
/// its indirect reference in [`Executor::pattern_cache`]. Holds the raw
/// `/Matrix` and the loaded payload — never a composed device matrix, which
/// depends on the invoking stream's pattern base and so belongs to each
/// paint. Failures are never cached: a failing paint must re-resolve and
/// re-report, so the report's multiplicity stays one entry per paint.
#[derive(Clone)]
enum CachedPattern {
    Shading(Matrix, Arc<Shading>),
    Tiling(Matrix, Arc<TilingPattern>),
}

/// What [`Executor::find_pattern`] found for a name: an already-loaded
/// pattern, or the resolved object still to load (with the indirect
/// reference it resolved through, if any, for caching the result).
enum FoundPattern {
    Cached(CachedPattern),
    Resolved(Option<pdfboss_core::ObjRef>, Object),
}

/// The text and line matrices, reset by every `BT` (ISO 32000-1 §9.4.1).
/// Held per content stream: unlike [`TextParams`] they are not part of the
/// graphics state, so `q`/`Q` never touches them.
struct TextState {
    tm: Matrix,
    tlm: Matrix,
}

impl Default for TextState {
    fn default() -> TextState {
        TextState {
            tm: Matrix::identity(),
            tlm: Matrix::identity(),
        }
    }
}

/// Reduces a rendered soft-mask group to a page-sized coverage mask: the
/// Rec. 601 luma of each pixel (times its alpha) for luminosity masks, the
/// alpha channel alone for alpha masks, each byte then remapped through the
/// group's `/TR` transfer LUT when it has one (§11.6.5.2). Pixels the group
/// never painted keep its backdrop and read as that backdrop's coverage.
///
/// Covers ISO 32000-1 §11.5.2 and §11.5.3.
fn mask_from_group(pix: &Pixmap, luminosity: bool, transfer: Option<&[u8; 256]>) -> Mask {
    let mut mask = Mask::new(pix.width, pix.height);
    for (px, out) in pix.data.as_chunks::<4>().0.iter().zip(mask.data.iter_mut()) {
        let v = if luminosity {
            let luma =
                (77 * u32::from(px[0]) + 150 * u32::from(px[1]) + 29 * u32::from(px[2])) >> 8;
            ((luma * u32::from(px[3])) / 255) as u8
        } else {
            px[3]
        };
        *out = match transfer {
            Some(lut) => lut[usize::from(v)],
            None => v,
        };
    }
    mask
}

/// Bakes a loaded `/TR` transfer function into a 256-entry LUT: each mask
/// byte `i` evaluates at `i/255` and the first output clamps back into a
/// byte. A function writing no outputs reads as identity.
fn transfer_lut(f: &Functions) -> Box<[u8; 256]> {
    let mut lut = Box::new([0u8; 256]);
    let mut out = [0f32; MAX_COMPS];
    for (i, slot) in lut.iter_mut().enumerate() {
        let written = f.eval(&[i as f32 / 255.0], &mut out);
        *slot = if written == 0 {
            i as u8
        } else {
            (out[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8
        };
    }
    lut
}

/// The coverage a paint composites through: the clip intersected with the
/// active group soft mask. Cheap when either is absent; the per-paint
/// intersection only ever runs on the rare content under a group mask.
///
/// Covers ISO 32000-1 §11.6.4 and §11.6.4.3.
fn effective_mask(gs: &GState) -> Option<Arc<Mask>> {
    match (&gs.clip, &gs.soft_mask) {
        (Some(clip), Some(soft)) => Some(Arc::new(Mask::intersected(clip, soft))),
        (Some(clip), None) => Some(Arc::clone(clip)),
        (None, Some(soft)) => Some(Arc::clone(soft)),
        (None, None) => None,
    }
}

/// Converts unit-range RGB to opaque RGBA8.
fn rgba8(rgb: [f32; 3]) -> [u8; 4] {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    [q(rgb[0]), q(rgb[1]), q(rgb[2]), 255]
}

/// [`rgba8`] with the alpha a colour in `space` marks the page with: zero
/// for `/Separation /None`, whose painting operations have no effect
/// (ISO 32000-1 §8.6.6.4), opaque otherwise.
fn marking_rgba8(rgb: [f32; 3], space: &ColorSpace) -> [u8; 4] {
    let mut rgba = rgba8(rgb);
    if matches!(space, ColorSpace::SeparationNone) {
        rgba[3] = 0;
    }
    rgba
}

/// True when every value is finite (NaN/Inf operands skip the op).
fn all_finite(vals: &[f32]) -> bool {
    vals.iter().all(|v| v.is_finite())
}

/// True when all six matrix entries are finite.
fn finite_matrix(m: &Matrix) -> bool {
    all_finite(&[m.a, m.b, m.c, m.d, m.e, m.f])
}

/// The base transform mapping the (normalized) crop box to device pixels:
/// translate the crop origin away, apply `/Rotate` clockwise into the
/// display quadrant, then flip y and scale so the display top-left lands
/// on pixel (0, 0).
///
/// Covers ISO 32000-1 §8.3.2.2.
fn base_ctm(crop: pdfboss_core::Rect, rotate: i32, scale: f32) -> Matrix {
    let (cw, ch) = (crop.width(), crop.height());
    let spin = match rotate {
        90 => Matrix {
            a: 0.0,
            b: -1.0,
            c: 1.0,
            d: 0.0,
            e: 0.0,
            f: cw,
        },
        180 => Matrix {
            a: -1.0,
            b: 0.0,
            c: 0.0,
            d: -1.0,
            e: cw,
            f: ch,
        },
        270 => Matrix {
            a: 0.0,
            b: 1.0,
            c: -1.0,
            d: 0.0,
            e: ch,
            f: 0.0,
        },
        _ => Matrix::identity(),
    };
    let disp_h = if rotate == 90 || rotate == 270 {
        cw
    } else {
        ch
    };
    let flip = Matrix {
        a: scale,
        b: 0.0,
        c: 0.0,
        d: -scale,
        e: 0.0,
        f: disp_h * scale,
    };
    Matrix::translate(-crop.x0, -crop.y0)
        .concat(spin)
        .concat(flip)
}

/// Renders `page` from `doc` at `scale` onto a white background. The pixel
/// size is `ceil(crop_w * scale) x ceil(crop_h * scale)` after `/Rotate`.
/// Content errors are lenient: an unreadable stream renders blank. The
/// returned [`RenderReport`] names everything that leniency dropped or
/// approximated, so a caller can tell a blank page from an unreadable one.
pub(crate) fn render_page_reporting(
    doc: &Document,
    page: &Page,
    scale: f32,
    opts: &RenderOptions,
) -> Result<(Pixmap, RenderReport)> {
    let mut opts = opts.clone();
    if opts.oc.is_none() {
        opts.oc = doc.oc_state().map(Arc::new);
    }
    block_on(render_page_reporting_with(
        Immediate(doc),
        page,
        scale,
        &opts,
    ))
}

/// [`render_page_reporting`] against any object source, awaiting whatever
/// I/O the source needs to read the page. This is the implementation; the
/// synchronous form is this function over [`Immediate`], driven to
/// completion on the calling thread, so the two cannot disagree about what a
/// page looks like.
///
/// The source is taken by value and the page by reference — the combination
/// a consumer needs to spawn the result. The future is `Send` over a source
/// that is `Send + Sync`, and `'static` as long as the borrow of `page` is
/// created inside the consumer's own `async move` block, which owns the
/// page. See `pdfboss_core::source`'s "Signing a shared algorithm".
///
/// Covers ISO 32000-1 §11.4.7 and §14.11.2.2.
pub(crate) async fn render_page_reporting_with<S: AsyncObjectSource>(
    src: S,
    page: &Page,
    scale: f32,
    opts: &RenderOptions,
) -> Result<(Pixmap, RenderReport)> {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let (w_pt, h_pt) = page.size();
    let pw = (w_pt * scale).ceil().clamp(1.0, MAX_SIDE) as u32;
    let ph = (h_pt * scale).ceil().clamp(1.0, MAX_SIDE) as u32;
    // White is every byte 255, so the page allocates already-white
    // instead of allocating zeroed and repainting.
    let mut pix = Pixmap {
        width: pw,
        height: ph,
        data: vec![255; pw as usize * ph as usize * 4],
    };
    let _ = &mut pix;
    let mut report = RenderReport::default();
    // A page whose own `/Contents` will not decode or will not parse
    // rasterizes blank, which is indistinguishable from an empty page unless
    // the report says so.
    let content = match page_content_with(&src, page).await {
        Ok(content) => content,
        Err(e) => {
            report.record(SkippedKind::PageContents, skip_reason_for(&e));
            Vec::new()
        }
    };
    let ops = match parse_content(&content) {
        Ok(ops) => ops,
        Err(e) => {
            report.record(SkippedKind::PageContents, skip_reason_for(&e));
            Vec::new()
        }
    };
    let ctm = base_ctm(page.crop_box.normalize(), page.rotate, scale);
    let provider: Option<Box<dyn SubstituteProvider>> = match &opts.substitutes {
        SubstituteSource::Dir(dir) => Some(Box::new(DirProvider { dir: dir.clone() })),
        #[cfg(feature = "substitute-fonts")]
        SubstituteSource::Builtin => Some(Box::new(BuiltinProvider)),
        // Without the `substitute-fonts` feature there are no compiled-in
        // faces, so `Builtin` falls back to no provider (`Full` degrades to
        // `AllEmbedded` for non-embedded fonts). `None` never substitutes.
        #[cfg(not(feature = "substitute-fonts"))]
        SubstituteSource::Builtin => None,
        SubstituteSource::None => None,
    };
    let mut exec = Executor {
        src: &src,
        pix,
        painting: opts.glyph_painting,
        color_locked: false,
        provider,
        oc: opts.oc.clone(),
        shared_fonts: opts.cache.clone(),
        substitutes: opts.substitutes.clone(),
        icc: match &opts.cache {
            Some(cache) => Arc::clone(&cache.colorspaces),
            None => Arc::default(),
        },
        glyph_blit: Vec::new(),
        raster: RasterScratch::default(),
        clip_cache: FastMap::default(),
        charproc_cache: FastMap::default(),
        pattern_cache: FastMap::default(),
        glyph_spans: FastMap::default(),
        glyph_seen: FastMap::default(),
        report,
    };
    let root = Frame::new(
        ops.into(),
        vec![Arc::new(page.resources.clone())],
        GState::new(ctm),
        0,
        FrameKind::PageOrForm,
    );
    exec.run(root).await;
    exec.paint_annotations(page, ctm).await;
    Ok((exec.pix, exec.report))
}

/// The `/F` flag bits whose annotations are not displayed even by a renderer
/// that paints appearance streams: Hidden (bit 2) and NoView (bit 6),
/// ISO 32000-1 §12.5.3.
const HIDDEN_ANNOTS: i64 = (1 << 1) | (1 << 5);

/// The Invisible flag (bit 1): an annotation outside Table 169's standard
/// types is not displayed when it is set, ISO 32000-1 §12.5.3.
const INVISIBLE_FLAG: i64 = 1;

/// The NoRotate flag (bit 5): the annotation keeps its orientation on a page
/// with `/Rotate`, pivoting about the upper-left corner of its `/Rect`,
/// ISO 32000-1 §12.5.3.
const NO_ROTATE_FLAG: i64 = 1 << 4;

/// Table 169's standard annotation types, which the Invisible flag leaves
/// alone.
const STANDARD_ANNOTS: [&str; 26] = [
    "Text",
    "Link",
    "FreeText",
    "Line",
    "Square",
    "Circle",
    "Polygon",
    "PolyLine",
    "Highlight",
    "Underline",
    "Squiggly",
    "StrikeOut",
    "Stamp",
    "Caret",
    "Ink",
    "Popup",
    "FileAttachment",
    "Sound",
    "Movie",
    "Widget",
    "Screen",
    "PrinterMark",
    "TrapNet",
    "Watermark",
    "3D",
    "Redact",
];

/// Upper bound on distinct parsed CharProcs kept per page render. A real
/// Type3 font has at most 256 mapped codes, so this is never approached
/// honestly; past the cap a glyph re-parses uncached, bounding memory
/// against a hostile file minting CharProcs.
const MAX_CHARPROC_CACHE: usize = 1024;

/// Upper bound on distinct captured glyph span sets kept per page render.
/// Body text holds a page's distinct (outline, baseline-fraction) pairs in
/// the hundreds; past the cap a glyph still paints correctly through the
/// direct fill, so a hostile file minting endless sizes or baselines only
/// loses the reuse, never correctness. Each entry is glyph-sized (a few
/// hundred spans), so the cap also bounds the cache's memory.
const MAX_GLYPH_SPAN_CACHE: usize = 4096;

/// What decides a glyph's swept coverage, and so what [`Executor::glyph_spans`]
/// is keyed by: the face, the glyph in it, the linear map it was flattened
/// under, and the exact bits of the device offset's fractional y. Text on
/// one baseline repeats its fractional y while fractional x almost never
/// repeats (measured 69.5% key repeats corpus-wide against 4.9% with
/// fractional x in the key), and the replay shifts in x exactly, so x is
/// not part of the key.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SpanKey {
    face: FaceId,
    /// Set for a glyph drawn from the per-glyph fallback face rather than
    /// the primary one: two faces under one identity.
    fallback: bool,
    gid: u16,
    linear: [u32; 4],
    fy: u32,
}

/// Upper bound on once-sighted keys remembered per page render
/// ([`Executor::glyph_seen`]); past it, further first sights paint direct
/// and are not recorded, so a hostile file minting endless keys caps the
/// set's memory at a few hundred kilobytes.
const MAX_GLYPH_SEEN: usize = 1 << 16;

/// Executes parsed content operators against a shared pixmap; forms and
/// Type3 CharProcs run as frames on [`Executor::run`]'s explicit stack.
struct Executor<'a, S> {
    src: &'a S,
    pix: Pixmap,
    painting: GlyphPainting,
    /// Set while painting a `d1` (uncolored) Type3 CharProc: ISO 32000-1
    /// §9.6.5 says such a glyph "shall not specify any color", so
    /// `run_color_or_misc` turns every fill/stroke color-setting op into a
    /// no-op and the glyph keeps the color inherited from the text state.
    color_locked: bool,
    /// The `Full`-tier substitute source built from
    /// [`RenderOptions::substitutes`], if any. Passed through to
    /// [`GlyphFont::load`], which consults it to substitute a non-embedded
    /// SIMPLE font (`/TrueType`, `/Type1`, `/MMType1`) at the `Full` tier;
    /// `/Type0` and `/Type3` fonts never consult it (see `glyph.rs`'s module
    /// doc).
    provider: Option<Box<dyn SubstituteProvider>>,
    /// The document's optional-content visibility from
    /// [`RenderOptions::oc`]; `None` renders every layer.
    oc: Option<Arc<pdfboss_core::OcState>>,
    /// Fonts shared across this document's page renders
    /// ([`RenderOptions::cache`]); `None` keeps loads page-local.
    shared_fonts: Option<Arc<crate::RenderCache>>,
    /// The substitute source these renders load with, kept verbatim for the
    /// shared cache's key: a load depends on the tier and the source, so
    /// one cache handle serving renders with different options must scope
    /// entries to both (see [`crate::FontKey`]).
    substitutes: SubstituteSource,
    /// Parsed `ICCBased` outcomes: the document cache's own handle when one
    /// is set, else a render-local one, so repeated `cs`/`CS` operators,
    /// images and shadings never re-decode a profile stream either way.
    icc: Arc<crate::color::IccCache>,
    /// Reused scratch for painting a cached glyph outline: the flattened
    /// (origin-relative) subpaths from [`GlyphFont::flattened`] are copied
    /// here translated to the glyph's device origin, so a whole page of text
    /// paints its glyphs without allocating a fresh polygon set per glyph.
    glyph_blit: Vec<Subpath>,
    /// Reused rasterizer buffers (coverage row, edge/active/crossing lists),
    /// shared by every fill and clip rasterization on the page so thousands
    /// of small fills stop re-allocating and re-zeroing them per call.
    raster: RasterScratch,
    /// Rasterized clip masks by exact path geometry, shared across the whole
    /// page render (including nested forms — a repeated clip means the same
    /// device-space geometry regardless of which resource scope drew it).
    /// See [`MAX_CLIP_CACHE`].
    clip_cache: FastMap<ClipKey, Arc<Mask>>,
    /// Parsed Type3 CharProc content, keyed by the CharProc stream's object
    /// reference and shared across the page. Body text repeats a small
    /// alphabet, so the same CharProc used to be fetched and re-parsed for
    /// every occurrence of its code; parsing is context-free, so one parse
    /// serves them all. See [`MAX_CHARPROC_CACHE`].
    charproc_cache: FastMap<pdfboss_core::ObjRef, Arc<[Op]>>,
    /// Patterns loaded earlier in this page render, keyed by the pattern
    /// object's indirect reference and shared across paints (a pattern fill
    /// used to re-fetch, re-decompress, and re-parse its cell on every
    /// fill/stroke). Successes only, and only patterns the resource chain
    /// names through a reference — see [`CachedPattern`] and
    /// [`MAX_PATTERN_CACHE`].
    pattern_cache: FastMap<pdfboss_core::ObjRef, CachedPattern>,
    /// Captured glyph coverage spans, keyed by what the sweep's output
    /// depends on (see [`SpanKey`]). See [`MAX_GLYPH_SPAN_CACHE`].
    glyph_spans: FastMap<SpanKey, Arc<SpanSet>>,
    /// How often each span-cache key has been sighted before admission.
    /// Admission to [`Executor::glyph_spans`] waits for the third sight: a
    /// capture costs a second coverage accumulation plus allocations, which
    /// a key seen once or twice can never pay back (measured 60-67%
    /// per-file regressions capturing on first sight, still 10-22% on
    /// second — page headers and folios repeat a glyph only once or twice
    /// per page render), while body text repeats far past three.
    /// See [`MAX_GLYPH_SEEN`].
    glyph_seen: FastMap<SpanKey, u8>,
    /// Content this render dropped rather than painted, accumulated across
    /// the page (forms and Type3 CharProcs included, since they run through
    /// the same [`Executor`]).
    report: RenderReport,
}

/// One suspended operator stream on the executor's stack: what to execute,
/// how far it has got, and every piece of state that stream owns.
///
/// This is what the recursion into a form XObject or a Type3 CharProc
/// became. A recursive `async fn` must box itself, and coercing the box to a
/// `Send` future needs `S: Sync` — which `Immediate<&Document>` cannot
/// supply — so boxing would cost the synchronous caller the shared
/// implementation. A stack of frames uses no `dyn`, so auto traits stay
/// inferred per instantiation: the future is `Send` over an asynchronous
/// source and merely non-`Send` over a synchronous one.
struct Frame {
    /// Shared so a handle can outlive pushes onto the frame stack. Cloned
    /// once per visit to the frame, never per operator.
    ops: Arc<[Op]>,
    /// Resource dictionaries, innermost first. Owned — a form's `/Resources`
    /// and a Type3 font's both come from below the frame that reads them.
    chain: Vec<Arc<Dict>>,
    /// Index of the next operator to execute.
    pc: usize,
    /// Form/CharProc nesting depth, carried explicitly and checked against
    /// [`MAX_FORM_DEPTH`]. Never derived from the stack's length: Type3
    /// sibling glyphs run as consecutive frames at the SAME depth, so the
    /// two quantities genuinely differ.
    depth: u32,
    gs: GState,
    /// The `q`/`Q` stack. Per frame, exactly as each recursive call had its
    /// own: a form's unbalanced `Q` must not pop its caller's state, and
    /// [`MAX_GSTATE_DEPTH`] caps each stream, not the page.
    saved: Vec<GState>,
    path: Option<PathBuilder>,
    pending_clip: Option<FillRule>,
    ts: TextState,
    /// Loaded fonts by resource name, each with its report label (see
    /// [`LoadedFont`]). Per frame, never hoisted: `/F0` names different
    /// fonts in different resource scopes.
    fonts: FastMap<String, LoadedFont>,
    /// Type3 glyphs planned by a show operator and not yet painted. Drained
    /// one CharProc frame at a time before the next operator runs.
    pending_glyphs: std::collections::VecDeque<Type3Glyph>,
    /// Tiling-pattern cells planned by a paint operator and not yet run,
    /// drained one frame at a time exactly like `pending_glyphs` — the
    /// work-stack shape of what a recursive executor would express as a
    /// nested call per tile.
    pending_tiles: std::collections::VecDeque<Frame>,
    /// A soft-mask group frame a `gs` operator planned, run offscreen
    /// before the next operator so the mask is in force exactly as if it
    /// had been computed inline (boxed: a `Frame` cannot contain itself).
    pending_smask: Option<Box<Frame>>,
    /// The font the pending glyphs paint from.
    pending_t3: Option<Arc<Type3Font>>,
    /// What this frame owes on the way out.
    kind: FrameKind,
    /// The CTM this content stream started with. Pattern space anchors here
    /// (§8.7.3.1): a pattern's `/Matrix` maps pattern space to the stream's
    /// default space, so fills through `cm` changes do not drag the pattern
    /// with them.
    pattern_base: Matrix,
    /// The marked-content stack: one entry per open `BMC`/`BDC`, `true` for
    /// a `BDC /OC` span the optional-content configuration hides. Per frame
    /// and not part of [`GState`] — `BMC`/`EMC` nesting is not `q`/`Q`
    /// scoped, and it never crosses a content-stream boundary. A stray
    /// `EMC` pops nothing.
    marks: Vec<bool>,
    /// Whether a `BT` is open: a clipping `Tr` inside the text object
    /// starts text clipping just as a `BT` under one does.
    in_text: bool,
    /// Glyph outlines, in device space, accumulating for the clipping text
    /// rendering modes (`Tr` 4 to 7): `Some` from the moment a clipping
    /// mode is in force inside a text object until `ET` intersects the
    /// clip with them.
    text_clip: Option<Vec<Subpath>>,
    /// The frame's default colour spaces, resolved from its `/ColorSpace`
    /// resources the first time a device colour space is selected; the
    /// resource chain is fixed for the frame's life, so once is enough.
    default_spaces: Option<DefaultSpaces>,
}

/// The `/DefaultGray`, `/DefaultRGB` and `/DefaultCMYK` entries of a
/// `/ColorSpace` resource dictionary that qualify as defaults: the same
/// component count as the device space they replace and neither Indexed
/// nor Lab (ISO 32000-1 §8.6.5.6). A device colour space selected while
/// one is present paints in the default instead, its component values
/// passed through unchanged.
#[derive(Clone)]
struct DefaultSpaces {
    gray: Option<ColorSpace>,
    rgb: Option<ColorSpace>,
    cmyk: Option<ColorSpace>,
}

/// A glyph outline ready to paint: the flattened subpaths under the
/// device transform's linear part, shared from the font's cache, the
/// device translation that places this occurrence, and what names the
/// outline to the span cache.
struct PlacedOutline {
    polys: Arc<Vec<Subpath>>,
    at: (f32, f32),
    face: FaceId,
    fallback: bool,
    gid: u16,
    linear: [u32; 4],
}

/// The `/I` and `/K` flags of a transparency group attributes dictionary
/// (ISO 32000-1 §11.6.6, Table 147).
struct GroupAttrs {
    isolated: bool,
    knockout: bool,
}

/// What kind of content stream a [`Frame`] is running, and therefore what
/// its pop restores.
///
/// Covers ISO 32000-1 §8.10.3.
enum FrameKind {
    /// A page or form XObject content stream. Pops restore nothing. In
    /// particular the color lock is deliberately NOT saved here: a form
    /// invoked inside a `d1` CharProc inherits the lock, because the
    /// recursive `run_form` never touched it — the harness pins those
    /// pixels.
    PageOrForm,
    /// A Type3 CharProc. Its pop restores the executor's color lock to what
    /// it was before this glyph pushed (ISO 32000-1 §9.6.5: a `d1` glyph's
    /// own color operators are ignored; a `d0` glyph nested inside a `d1`
    /// one regains color control for its own subtree).
    CharProc { saved_lock: bool },
    /// A soft-mask group (`/SMask` `/G` form, §11.6.5.2). Its pixels render
    /// offscreen: the drain swaps the page out into `saved` and paints the
    /// group onto `backdrop`; the pop swaps the page back, reduces the
    /// group render to a coverage mask (its luminosity or its alpha) and
    /// hands that to the invoking frame's graphics state.
    SoftMaskGroup {
        /// The real page while the group paints; `None` until the drain.
        saved: Option<Pixmap>,
        /// Luminosity masks read Rec. 601 luma; alpha masks read alpha.
        luminosity: bool,
        /// What the offscreen page starts as: opaque black (or `/BC`) for
        /// luminosity, transparent for alpha.
        backdrop: [u8; 4],
        /// The `/TR` transfer function baked to a byte LUT the harvest
        /// remaps every mask byte through; `None` is identity.
        transfer: Option<Box<[u8; 256]>>,
    },
    /// A transparency group XObject (`/Group /S /Transparency`, §11.6.6).
    /// Its content paints offscreen from a graphics state whose constant
    /// alphas are 1, blend mode Normal and soft mask none; the pop swaps
    /// the page back and composites the group once, as a single object,
    /// with the alpha, blend mode and soft mask that were in force at its
    /// `Do` (§11.6.4.4). An isolated group paints onto a transparent
    /// backdrop; a non-isolated one onto a copy of the page it sits on, so
    /// blend modes inside it see the real backdrop (§11.4.7). `/K true`
    /// (knockout) is not honoured and is reported.
    TransparencyGroup {
        /// The real page while the group paints; `None` until first entry.
        saved: Option<Pixmap>,
        /// Whether the group starts from a transparent backdrop: `/I true`,
        /// or a non-Normal blend mode at the `Do`, whose group compositing
        /// needs the group's own alpha and so its isolated render.
        isolated: bool,
        /// The nonstroking constant alpha at the `Do`.
        alpha: f32,
        /// The blend mode at the `Do`.
        blend: BlendMode,
        /// The graphics-state soft mask at the `Do`.
        soft_mask: Option<Arc<Mask>>,
        /// The group's clip (`/BBox` under the invoking clip): the only
        /// region the group can have painted, so the only one composited.
        region: Option<Arc<Mask>>,
    },
}

impl Frame {
    /// Covers ISO 32000-1 §8.7.2.
    fn new(
        ops: Arc<[Op]>,
        chain: Vec<Arc<Dict>>,
        gs: GState,
        depth: u32,
        kind: FrameKind,
    ) -> Frame {
        let pattern_base = gs.ctm;
        Frame {
            ops,
            chain,
            pc: 0,
            depth,
            gs,
            saved: Vec::new(),
            path: None,
            pending_clip: None,
            ts: TextState::default(),
            fonts: FastMap::default(),
            pending_glyphs: std::collections::VecDeque::new(),
            pending_tiles: std::collections::VecDeque::new(),
            pending_smask: None,
            pending_t3: None,
            kind,
            pattern_base,
            marks: Vec::new(),
            in_text: false,
            text_clip: None,
            default_spaces: None,
        }
    }

    /// Whether the frame is inside a marked-content span the
    /// optional-content configuration hides: state still executes, marks
    /// are suppressed.
    fn suppressed(&self) -> bool {
        self.marks.iter().any(|hidden| *hidden)
    }
}

impl<S: AsyncObjectSource> Executor<'_, S> {
    /// Executes a frame and every form XObject and Type3 CharProc it
    /// invokes. All failures are lenient skips.
    ///
    /// Exactly one child is pushed at a time — a form inline at its `Do`,
    /// so its skips land in report order, or one Type3 glyph from the
    /// pending queue — and a child runs to completion before its parent's
    /// next operator, which is the recursive version's depth-first order.
    ///
    /// Covers ISO 32000-1 §11.6.4.3, §8.2, §8.3.2.3, §8.3.2.5, §8.4.2, §8.4.3.2, §8.4.3.3, §8.4.3.4, §8.4.3.5, §8.4.3.6, §8.4.4, §8.5.3.1, §8.5.4, §8.6.5.8 and §9.4.1.
    async fn run(&mut self, root: Frame) {
        let mut frames = vec![root];
        'frames: while let Some(mut frame) = frames.pop() {
            // A transparency group entered for the first time swaps the
            // page out for a transparent buffer; `saved` stays `Some` for
            // the rest of the frame's life, however often a child suspends
            // it. Keyed here rather than at any push site so a group root
            // (an annotation appearance) is covered too. The buffer starts
            // as a copy of the group backdrop, or transparent for an
            // isolated group.
            // Covers ISO 32000-1 §11.4.3 and §11.4.5.
            if let FrameKind::TransparencyGroup {
                saved: saved @ None,
                isolated,
                region,
                ..
            } = &mut frame.kind
            {
                let mut offscreen = Pixmap::new(self.pix.width, self.pix.height);
                if !*isolated {
                    copy_region(&mut offscreen, &self.pix, region.as_deref());
                }
                std::mem::swap(&mut self.pix, &mut offscreen);
                *saved = Some(offscreen);
            }
            // A planned soft-mask group renders offscreen before the next
            // operator: swap the page out, let the group paint onto its
            // backdrop, and let the group frame's pop swap it back and
            // harvest the mask.
            if let Some(group) = frame.pending_smask.take() {
                let mut group = *group;
                if let FrameKind::SoftMaskGroup {
                    saved, backdrop, ..
                } = &mut group.kind
                {
                    let mut offscreen = Pixmap::new(self.pix.width, self.pix.height);
                    offscreen.fill(*backdrop);
                    std::mem::swap(&mut self.pix, &mut offscreen);
                    *saved = Some(offscreen);
                }
                frames.push(frame);
                frames.push(group);
                continue 'frames;
            }
            // Planned tiling-pattern cells paint before the next operator,
            // one frame per pass. An uncolored cell (kind `CharProc`) locks
            // color for its run — its own color operators are ignored, the
            // `scn` color rules — and its pop restores the lock.
            if let Some(tile) = frame.pending_tiles.pop_front() {
                if matches!(tile.kind, FrameKind::CharProc { .. }) {
                    self.color_locked = true;
                }
                frames.push(frame);
                frames.push(tile);
                continue 'frames;
            }
            // Planned Type3 glyphs paint before the next operator, one
            // CharProc frame per pass; a glyph whose stream will not resolve
            // or parse is the same silent skip it always was.
            while let Some(glyph) = frame.pending_glyphs.pop_front() {
                let Some(t3) = frame.pending_t3.clone() else {
                    break;
                };
                let child = self.char_proc_frame(&glyph, &t3, &frame).await;
                if let Some(child) = child {
                    frames.push(frame);
                    frames.push(child);
                    continue 'frames;
                }
            }
            frame.pending_t3 = None;

            // Cloned once per visit, so the handle outlives the `&mut frame`
            // borrows below without an atomic pair per operator.
            let ops = Arc::clone(&frame.ops);
            let mut spawned: Option<Frame> = None;
            'ops: while frame.pc < ops.len() {
                let op = &ops[frame.pc];
                frame.pc += 1;
                let frame = &mut frame;
                match op {
                    Op::Save => {
                        if frame.saved.len() < MAX_GSTATE_DEPTH {
                            frame.saved.push(frame.gs.clone());
                        }
                    }
                    Op::Restore => {
                        if let Some(prev) = frame.saved.pop() {
                            frame.gs = prev;
                        }
                    }
                    Op::Concat(m) => {
                        if finite_matrix(m) {
                            frame.gs.ctm = m.concat(frame.gs.ctm);
                        }
                    }
                    Op::SetLineWidth(w) => {
                        if w.is_finite() && *w >= 0.0 {
                            frame.gs.line_width = *w;
                        }
                    }
                    Op::SetLineCap(c) => frame.gs.line_cap = LineCap::from_code(*c),
                    Op::SetLineJoin(j) => frame.gs.line_join = LineJoin::from_code(*j),
                    Op::SetMiterLimit(m) => {
                        if m.is_finite() && *m >= 1.0 {
                            frame.gs.miter_limit = *m;
                        }
                    }
                    Op::SetDash(d, phase) => {
                        if all_finite(d) && phase.is_finite() {
                            frame.gs.dash = d.clone();
                            frame.gs.dash_phase = *phase;
                        }
                    }
                    Op::SetExtGState(name) => self.apply_ext_gstate_op(name, frame).await,
                    Op::Shading(name) => {
                        let name = name.0.clone();
                        self.sh_operator(&name, frame).await;
                    }
                    Op::SetRenderingIntent(_) | Op::SetFlatness(_) => {}

                    // Path construction (user space; the builder applies the
                    // CTM captured when the path starts).
                    Op::MoveTo(x, y) => {
                        if all_finite(&[*x, *y]) {
                            builder(&mut frame.path, &frame.gs).move_to(*x, *y);
                        }
                    }
                    Op::LineTo(x, y) => {
                        if all_finite(&[*x, *y]) {
                            builder(&mut frame.path, &frame.gs).line_to(*x, *y);
                        }
                    }
                    Op::CurveTo(x1, y1, x2, y2, x3, y3) => {
                        if all_finite(&[*x1, *y1, *x2, *y2, *x3, *y3]) {
                            builder(&mut frame.path, &frame.gs)
                                .curve_to(*x1, *y1, *x2, *y2, *x3, *y3);
                        }
                    }
                    Op::CurveToV(x2, y2, x3, y3) => {
                        if all_finite(&[*x2, *y2, *x3, *y3]) {
                            builder(&mut frame.path, &frame.gs).curve_to_v(*x2, *y2, *x3, *y3);
                        }
                    }
                    Op::CurveToY(x1, y1, x3, y3) => {
                        if all_finite(&[*x1, *y1, *x3, *y3]) {
                            builder(&mut frame.path, &frame.gs).curve_to_y(*x1, *y1, *x3, *y3);
                        }
                    }
                    Op::ClosePath => {
                        if let Some(pb) = frame.path.as_mut() {
                            pb.close();
                        }
                    }
                    Op::Rect(x, y, w, h) => {
                        if all_finite(&[*x, *y, *w, *h]) {
                            builder(&mut frame.path, &frame.gs).rect(*x, *y, *w, *h);
                        }
                    }

                    // Path painting: fill first, then stroke; a pending W/W*
                    // clip takes effect after any of these (including n).
                    Op::Stroke => self.paint_frame(frame, PAINT_STROKE).await,
                    Op::CloseStroke => {
                        self.paint_frame(
                            frame,
                            Paint {
                                close: true,
                                ..PAINT_STROKE
                            },
                        )
                        .await
                    }
                    Op::Fill => self.paint_frame(frame, PAINT_FILL).await,
                    Op::FillEvenOdd => self.paint_frame(frame, PAINT_FILL_EO).await,
                    Op::FillStroke => self.paint_frame(frame, PAINT_BOTH).await,
                    Op::FillStrokeEvenOdd => self.paint_frame(frame, PAINT_BOTH_EO).await,
                    Op::CloseFillStroke => {
                        self.paint_frame(
                            frame,
                            Paint {
                                close: true,
                                ..PAINT_BOTH
                            },
                        )
                        .await
                    }
                    Op::CloseFillStrokeEvenOdd => {
                        self.paint_frame(
                            frame,
                            Paint {
                                close: true,
                                ..PAINT_BOTH_EO
                            },
                        )
                        .await
                    }
                    Op::EndPath => self.paint_frame(frame, PAINT_NONE).await,
                    Op::ClipNonZero => frame.pending_clip = Some(FillRule::NonZero),
                    Op::ClipEvenOdd => frame.pending_clip = Some(FillRule::EvenOdd),

                    // Text: a minimal show-string state machine that paints
                    // embedded TrueType glyph outlines (other fonts stay unpainted).
                    Op::BeginText => {
                        frame.ts.tm = Matrix::identity();
                        frame.ts.tlm = Matrix::identity();
                        frame.in_text = true;
                        if mode_clips(frame.gs.text_render) {
                            frame.text_clip.get_or_insert_with(Vec::new);
                        }
                    }
                    // The outlines a clipping mode accumulated become one
                    // nonzero path intersected with the clip, after the text
                    // object's own painting; no outlines, no clip (ISO
                    // 32000-1 §9.3.6).
                    Op::EndText => {
                        frame.in_text = false;
                        if let Some(polys) = frame.text_clip.take() {
                            if !polys.is_empty() {
                                self.intersect_clip(&mut frame.gs, &polys, FillRule::NonZero);
                            }
                        }
                    }
                    Op::SetCharSpacing(v) if v.is_finite() => frame.gs.text.char_spacing = *v,
                    Op::SetWordSpacing(v) if v.is_finite() => frame.gs.text.word_spacing = *v,
                    Op::SetHorizScaling(v) if v.is_finite() => frame.gs.text.horiz = v / 100.0,
                    Op::SetLeading(v) if v.is_finite() => frame.gs.text.leading = *v,
                    Op::SetTextRise(v) if v.is_finite() => frame.gs.text.rise = *v,
                    Op::SetTextRender(mode) => {
                        frame.gs.text_render = *mode;
                        if frame.in_text && mode_clips(*mode) {
                            frame.text_clip.get_or_insert_with(Vec::new);
                        }
                    }
                    Op::SetFont(name, size) => {
                        frame.gs.text.size = if size.is_finite() { *size } else { 0.0 };
                        frame.gs.text.font = self
                            .glyph_font(&name.0, &frame.chain, &mut frame.fonts)
                            .await;
                        // Type3 is the fallback when no outline font loads: a
                        // `/Type3` dict at a tier that paints embedded programs.
                        // The invariant (at most one of font/type3) holds because
                        // this only runs when `frame.gs.text.font` is `None`.
                        frame.gs.text.type3 = if frame.gs.text.font.is_some() {
                            None
                        } else {
                            self.type3_font(&name.0, &frame.chain).await
                        };
                    }
                    Op::SetTextMatrix(m) if finite_matrix(m) => {
                        frame.ts.tm = *m;
                        frame.ts.tlm = *m;
                    }
                    Op::TextMove(tx, ty) if all_finite(&[*tx, *ty]) => {
                        frame.ts.tlm = Matrix::translate(*tx, *ty).concat(frame.ts.tlm);
                        frame.ts.tm = frame.ts.tlm;
                    }
                    Op::TextMoveSetLeading(tx, ty) if all_finite(&[*tx, *ty]) => {
                        frame.gs.text.leading = -*ty;
                        frame.ts.tlm = Matrix::translate(*tx, *ty).concat(frame.ts.tlm);
                        frame.ts.tm = frame.ts.tlm;
                    }
                    Op::TextNextLine => {
                        frame.ts.tlm =
                            Matrix::translate(0.0, -frame.gs.text.leading).concat(frame.ts.tlm);
                        frame.ts.tm = frame.ts.tlm;
                    }
                    Op::ShowText(s) => {
                        self.show_text(frame, s);
                        if !frame.pending_glyphs.is_empty() {
                            break 'ops;
                        }
                    }
                    Op::ShowTextAdjusted(items) => {
                        // In vertical writing the TJ offset moves ty, with
                        // Th not applied (ISO 32000-1 §9.4.4).
                        let vertical = frame
                            .gs
                            .text
                            .font
                            .as_ref()
                            .is_some_and(|(f, ..)| f.vertical());
                        for item in items {
                            match item {
                                TextItem::Str(s) => self.show_text(frame, s),
                                TextItem::Offset(n) => {
                                    let (tx, ty) = if vertical {
                                        (0.0, -n / 1000.0 * frame.gs.text.size)
                                    } else {
                                        (
                                            -n / 1000.0 * frame.gs.text.size * frame.gs.text.horiz,
                                            0.0,
                                        )
                                    };
                                    if tx.is_finite() && ty.is_finite() {
                                        frame.ts.tm = Matrix::translate(tx, ty).concat(frame.ts.tm);
                                    }
                                }
                            }
                        }
                    }
                    Op::NextLineShowText(s) => {
                        frame.ts.tlm =
                            Matrix::translate(0.0, -frame.gs.text.leading).concat(frame.ts.tlm);
                        frame.ts.tm = frame.ts.tlm;
                        self.show_text(frame, s);
                    }
                    Op::NextLineShowTextSpaced(aw, ac, s) => {
                        if aw.is_finite() {
                            frame.gs.text.word_spacing = *aw;
                        }
                        if ac.is_finite() {
                            frame.gs.text.char_spacing = *ac;
                        }
                        frame.ts.tlm =
                            Matrix::translate(0.0, -frame.gs.text.leading).concat(frame.ts.tlm);
                        frame.ts.tm = frame.ts.tlm;
                        self.show_text(frame, s);
                    }

                    other => {
                        spawned = self.run_color_or_misc(other, frame).await;
                    }
                }
                // A `Do`/CharProc pushed a child, or a show operator planned
                // Type3 glyphs, or a paint operator planned pattern tiles,
                // or a `gs` planned a soft-mask group: either way this frame
                // suspends here and the child (or the queue) runs before its
                // next operator.
                if spawned.is_some()
                    || !frame.pending_glyphs.is_empty()
                    || !frame.pending_tiles.is_empty()
                    || frame.pending_smask.is_some()
                {
                    break;
                }
            }
            if let Some(child) = spawned {
                frames.push(frame);
                frames.push(child);
                continue 'frames;
            }
            if !frame.pending_glyphs.is_empty()
                || !frame.pending_tiles.is_empty()
                || frame.pending_smask.is_some()
            {
                frames.push(frame);
                continue 'frames;
            }
            // The frame is done: a CharProc restores the color lock its
            // glyph saved; a soft-mask group swaps the real page back and
            // hands the invoking frame its coverage mask.
            match frame.kind {
                FrameKind::CharProc { saved_lock } => self.color_locked = saved_lock,
                FrameKind::SoftMaskGroup {
                    saved: Some(mut saved),
                    luminosity,
                    transfer,
                    ..
                } => {
                    std::mem::swap(&mut self.pix, &mut saved);
                    // `saved` now holds the group's own render.
                    let mask = mask_from_group(&saved, luminosity, transfer.as_deref());
                    if let Some(parent) = frames.last_mut() {
                        parent.gs.soft_mask = Some(Arc::new(mask));
                    }
                }
                FrameKind::TransparencyGroup {
                    saved: Some(mut saved),
                    isolated,
                    alpha,
                    blend,
                    soft_mask,
                    region,
                } => {
                    std::mem::swap(&mut self.pix, &mut saved);
                    // `saved` now holds the group's own render.
                    if isolated {
                        composite_group(
                            &mut self.pix,
                            &saved,
                            alpha,
                            blend,
                            soft_mask.as_deref(),
                            region.as_deref(),
                        );
                    } else {
                        mix_group(
                            &mut self.pix,
                            &saved,
                            alpha,
                            soft_mask.as_deref(),
                            region.as_deref(),
                        );
                    }
                }
                FrameKind::SoftMaskGroup { saved: None, .. }
                | FrameKind::TransparencyGroup { saved: None, .. }
                | FrameKind::PageOrForm => {}
            }
        }
    }
}

/// Starts (or continues) the current path with the CTM in effect.
fn builder<'p>(path: &'p mut Option<PathBuilder>, gs: &GState) -> &'p mut PathBuilder {
    path.get_or_insert_with(|| PathBuilder::new(gs.ctm))
}

/// What a painting operator does with the current path.
#[derive(Clone, Copy)]
struct Paint {
    close: bool,
    fill: Option<FillRule>,
    stroke: bool,
}

const PAINT_NONE: Paint = Paint {
    close: false,
    fill: None,
    stroke: false,
};
const PAINT_STROKE: Paint = Paint {
    stroke: true,
    ..PAINT_NONE
};
const PAINT_FILL: Paint = Paint {
    fill: Some(FillRule::NonZero),
    ..PAINT_NONE
};
const PAINT_FILL_EO: Paint = Paint {
    fill: Some(FillRule::EvenOdd),
    ..PAINT_NONE
};
const PAINT_BOTH: Paint = Paint {
    stroke: true,
    ..PAINT_FILL
};
const PAINT_BOTH_EO: Paint = Paint {
    stroke: true,
    ..PAINT_FILL_EO
};

impl<S: AsyncObjectSource> Executor<'_, S> {
    /// [`Executor::paint`] on a frame's own path, pending clip and state.
    /// Fills and/or strokes the current path, applies any pending clip
    /// from `W`/`W*`, and resets the path. A shading-pattern color paints
    /// its gradient through the path; any other pattern paints the mid-gray
    /// stand-in with a report (see [`Executor::pattern_shading`]).
    ///
    /// Covers ISO 32000-1 §11.6.2, §8.5.3.1, §8.5.3.2 and §8.5.3.3.1.
    async fn paint_frame(&mut self, frame: &mut Frame, how: Paint) {
        let polys = match frame.path.take() {
            Some(mut pb) => {
                if how.close {
                    pb.close();
                }
                pb.finish()
            }
            None => Vec::new(),
        };
        // A hidden optional-content span suppresses the marks but not the
        // state: nothing fills or strokes (and no pattern loads or tiles),
        // while a pending `W`/`W*` still narrows the clip below — clipping
        // is graphics state, carried past `EMC`, not a mark on the page.
        if frame.suppressed() {
            self.clip_frame(frame, &polys);
            return;
        }
        let fill_pattern = if how.fill.is_some() && frame.gs.fill_pattern && !polys.is_empty() {
            let name = frame.gs.fill_pattern_name.clone();
            self.resolve_pattern(&frame.chain, name.as_deref(), frame.pattern_base)
                .await
        } else {
            None
        };
        let stroke_pattern = if how.stroke && frame.gs.stroke_pattern && !polys.is_empty() {
            let name = frame.gs.stroke_pattern_name.clone();
            self.resolve_pattern(&frame.chain, name.as_deref(), frame.pattern_base)
                .await
        } else {
            None
        };
        let gs = frame.gs.clone();
        let coverage = effective_mask(&gs);
        if let Some(rule) = how.fill {
            match &fill_pattern {
                Some(PatternPaint::Shading(shading, to_device)) => {
                    self.paint_shading_through(&polys, rule, shading, *to_device, gs.clone())
                }
                Some(PatternPaint::Tiling(tiling, to_device)) => {
                    let planned = self.plan_tiles(
                        &polys,
                        rule,
                        tiling,
                        *to_device,
                        &gs,
                        &frame.chain,
                        frame.depth,
                    );
                    frame.pending_tiles.extend(planned);
                }
                None => fill_path(
                    &mut self.pix,
                    &mut self.raster,
                    &polys,
                    rule,
                    gs.fill_rgba8(),
                    gs.fill_alpha,
                    coverage.as_deref(),
                    gs.blend_mode,
                ),
            }
        }
        if how.stroke {
            let quads = stroke_path(&polys, gs.stroke_style(), gs.ctm, &gs.dash, gs.dash_phase);
            match &stroke_pattern {
                Some(PatternPaint::Shading(shading, to_device)) => self.paint_shading_through(
                    &quads,
                    FillRule::NonZero,
                    shading,
                    *to_device,
                    gs.clone(),
                ),
                Some(PatternPaint::Tiling(tiling, to_device)) => {
                    let planned = self.plan_tiles(
                        &quads,
                        FillRule::NonZero,
                        tiling,
                        *to_device,
                        &gs,
                        &frame.chain,
                        frame.depth,
                    );
                    frame.pending_tiles.extend(planned);
                }
                None => fill_path(
                    &mut self.pix,
                    &mut self.raster,
                    &quads,
                    FillRule::NonZero,
                    gs.stroke_rgba8(),
                    gs.stroke_alpha,
                    coverage.as_deref(),
                    gs.blend_mode,
                ),
            }
        }
        self.clip_frame(frame, &polys);
    }

    /// Applies a pending `W`/`W*` clip from the painted path, if any.
    ///
    /// Covers ISO 32000-1 §8.5.4 and §14.6.3.
    fn clip_frame(&mut self, frame: &mut Frame, polys: &[Subpath]) {
        let Some(rule) = frame.pending_clip.take() else {
            return;
        };
        self.intersect_clip(&mut frame.gs, polys, rule);
    }

    /// Narrows the graphics state's clip to its intersection with `polys`
    /// under `rule`: what a path's `W`/`W*` and a text object's clipping
    /// rendering modes both do.
    ///
    /// Covers ISO 32000-1 §8.5.4 and §9.3.6.
    fn intersect_clip(&mut self, gs: &mut GState, polys: &[Subpath], rule: FillRule) {
        let rasterized = self.rasterize_clip(polys, rule);
        gs.clip = Some(match &gs.clip {
            Some(old) => Arc::new(Mask::intersected(&rasterized, old)),
            None => rasterized,
        });
    }

    /// Resolves the named pattern to something paintable: a shading with
    /// the matrix it paints under, or a tiling cell ready to plan tiles
    /// from (`/Matrix` ∘ the stream's pattern base in both cases). `None`
    /// means the caller paints the stand-in gray instead — every such case
    /// has already been reported here with its real reason: an
    /// unresolvable name, an unsupported shading kind, an unreadable cell,
    /// or a structural failure.
    ///
    /// Covers ISO 32000-1 §8.7.4.1.
    async fn resolve_pattern(
        &mut self,
        chain: &[Arc<Dict>],
        name: Option<&str>,
        pattern_base: Matrix,
    ) -> Option<PatternPaint> {
        let Some(name) = name else {
            self.skip(SkippedKind::Pattern, SkipReason::Missing);
            return None;
        };
        let Some(found) = self.find_pattern(chain, name).await else {
            self.skip(SkippedKind::Pattern, SkipReason::Missing);
            return None;
        };
        let (pref, obj) = match found {
            FoundPattern::Cached(CachedPattern::Shading(matrix, s)) => {
                let to_device = self.pattern_to_device(matrix, pattern_base)?;
                return Some(PatternPaint::Shading(s, to_device));
            }
            FoundPattern::Cached(CachedPattern::Tiling(matrix, cell)) => {
                let to_device = self.pattern_to_device(matrix, pattern_base)?;
                return Some(PatternPaint::Tiling(cell, to_device));
            }
            FoundPattern::Resolved(pref, obj) => (pref, obj),
        };
        let (dict, stream) = match obj {
            Object::Dict(d) => (d, None),
            Object::Stream(s) => (s.dict.clone(), Some(s)),
            _ => {
                self.skip(SkippedKind::Pattern, SkipReason::Missing);
                return None;
            }
        };
        let matrix = floats_from(self.src, dict.get("Matrix"), 6)
            .await
            .map(|m| Matrix {
                a: m[0],
                b: m[1],
                c: m[2],
                d: m[3],
                e: m[4],
                f: m[5],
            })
            .unwrap_or_else(Matrix::identity);
        let to_device = self.pattern_to_device(matrix, pattern_base)?;
        match dict.get_int("PatternType") {
            Some(2) => {
                let Some(shading_obj) = dict.get("Shading") else {
                    self.skip(SkippedKind::Pattern, SkipReason::Missing);
                    return None;
                };
                match Shading::load_with(self.src, shading_obj, &self.icc).await {
                    Ok(s) => {
                        let s = Arc::new(s);
                        self.cache_pattern(pref, CachedPattern::Shading(matrix, Arc::clone(&s)));
                        Some(PatternPaint::Shading(s, to_device))
                    }
                    Err(e) => {
                        self.skip(SkippedKind::Shading, skip_reason_for(&e));
                        None
                    }
                }
            }
            Some(1) => {
                let Some(stream) = stream else {
                    self.skip(SkippedKind::Pattern, SkipReason::Missing);
                    return None;
                };
                let cell = self.load_tiling(&stream, &dict).await?;
                self.cache_pattern(pref, CachedPattern::Tiling(matrix, Arc::clone(&cell)));
                Some(PatternPaint::Tiling(cell, to_device))
            }
            _ => {
                self.skip(SkippedKind::Pattern, SkipReason::Undecodable);
                None
            }
        }
    }

    /// Looks the named pattern up in the chain (innermost dict first, like
    /// [`Executor::find_res`]): a cache entry when the name reaches an
    /// indirect reference already loaded this page — probed before
    /// resolving, which is the point of the cache — otherwise the resolved
    /// object plus the reference to cache it under (`None` for a pattern
    /// written directly into the resource dictionary).
    async fn find_pattern(&self, chain: &[Arc<Dict>], name: &str) -> Option<FoundPattern> {
        for res in chain {
            let Some(cat) = res.get("Pattern") else {
                continue;
            };
            let resolved_cat;
            let cat = match cat {
                Object::Dict(d) => d,
                other => match self.src.resolve(other).await {
                    Ok(Object::Dict(d)) => {
                        resolved_cat = d;
                        &resolved_cat
                    }
                    _ => continue,
                },
            };
            let Some(value) = cat.get(name) else {
                continue;
            };
            let pref = match value {
                Object::Ref(r) => {
                    if let Some(entry) = self.pattern_cache.get(r) {
                        return Some(FoundPattern::Cached(entry.clone()));
                    }
                    Some(*r)
                }
                _ => None,
            };
            if let Ok(obj) = self.src.resolve(value).await {
                if !obj.is_null() {
                    return Some(FoundPattern::Resolved(pref, obj));
                }
            }
        }
        None
    }

    /// Composes a pattern's `/Matrix` with the invoking stream's base into
    /// the pattern-space-to-device matrix, reporting a degenerate result.
    /// Per paint even for a cached pattern: the base differs per stream, so
    /// the same pattern can be paintable in one paint and degenerate in the
    /// next, each reporting for itself.
    ///
    /// Covers ISO 32000-1 §8.7.2.
    fn pattern_to_device(&mut self, matrix: Matrix, pattern_base: Matrix) -> Option<Matrix> {
        let to_device = matrix.concat(pattern_base);
        if !finite_matrix(&to_device) || to_device.invert().is_none() {
            self.skip(SkippedKind::Pattern, SkipReason::Undecodable);
            return None;
        }
        Some(to_device)
    }

    /// Remembers a successfully loaded pattern for the rest of the page,
    /// when it came through an indirect reference and the cache has room.
    fn cache_pattern(&mut self, pref: Option<pdfboss_core::ObjRef>, entry: CachedPattern) {
        let Some(r) = pref else {
            return;
        };
        if self.pattern_cache.len() >= MAX_PATTERN_CACHE {
            return;
        }
        self.pattern_cache.insert(r, entry);
    }

    /// Loads a tiling pattern's cell: content ops, own resources, `/BBox`
    /// and steps (defaulting a missing or degenerate step to the cell's
    /// extent, so a broken step tiles edge-to-edge instead of dividing by
    /// zero). Failures report as a dropped pattern.
    ///
    /// Covers ISO 32000-1 §8.7.3.1, §8.7.3.2 and §8.7.3.3.
    async fn load_tiling(&mut self, stream: &Stream, dict: &Dict) -> Option<Arc<TilingPattern>> {
        let data = match content_stream_data_with(self.src, stream).await {
            Ok(data) => data,
            Err(e) => {
                self.skip(SkippedKind::Pattern, skip_reason_for(&e));
                return None;
            }
        };
        let ops = match parse_content(&data) {
            Ok(ops) => ops,
            Err(e) => {
                self.skip(SkippedKind::Pattern, skip_reason_for(&e));
                return None;
            }
        };
        let Some(b) = floats_from(self.src, dict.get("BBox"), 4).await else {
            self.skip(SkippedKind::Pattern, SkipReason::Missing);
            return None;
        };
        let bbox = [
            b[0].min(b[2]),
            b[1].min(b[3]),
            b[0].max(b[2]),
            b[1].max(b[3]),
        ];
        let (w, h) = (bbox[2] - bbox[0], bbox[3] - bbox[1]);
        if w <= 0.0 || h <= 0.0 {
            self.skip(SkippedKind::Pattern, SkipReason::Undecodable);
            return None;
        }
        let step = |v: Option<f32>, fallback: f32| match v {
            Some(s) if s.is_finite() && s.abs() > 0.0 => s.abs(),
            _ => fallback,
        };
        let xstep = step(dict_f32(self.src, dict, "XStep").await, w);
        let ystep = step(dict_f32(self.src, dict, "YStep").await, h);
        let resources = match dict.get("Resources") {
            Some(o) => match self.src.resolve(o).await {
                Ok(Object::Dict(d)) => Some(Arc::new(d)),
                _ => None,
            },
            None => None,
        };
        Some(Arc::new(TilingPattern {
            ops: ops.into(),
            resources,
            bbox,
            xstep,
            ystep,
            uncolored: dict.get_int("PaintType") == Some(2),
        }))
    }

    /// Plans one frame per visible tile of `tiling` across the fill or
    /// stroke geometry: the region is the rasterized `polys` ∩ the active
    /// clip; its device bounds map back through the pattern matrix to a
    /// tile index range (never a scan of the page), and each tile's frame
    /// clips to its own cell `/BBox` ∩ the region. Uncolored cells
    /// (`/PaintType 2`) paint in the `scn` color under the executor's color
    /// lock, restored by their `CharProc` frame kind. Past
    /// [`MAX_PATTERN_TILES`] the whole paint reports as dropped instead of
    /// running unbounded work.
    ///
    /// Covers ISO 32000-1 §11.6.7, §8.7.3.1, §8.7.3.2 and §8.7.3.3.
    #[allow(clippy::too_many_arguments)]
    fn plan_tiles(
        &mut self,
        polys: &[Subpath],
        rule: FillRule,
        tiling: &TilingPattern,
        to_device: Matrix,
        gs: &GState,
        chain: &[Arc<Dict>],
        depth: u32,
    ) -> std::collections::VecDeque<Frame> {
        let mut tiles = std::collections::VecDeque::new();
        if polys.is_empty() {
            return tiles;
        }
        if depth >= MAX_FORM_DEPTH {
            self.skip(SkippedKind::Pattern, SkipReason::LimitExceeded);
            return tiles;
        }
        let path_mask = self.rasterize_clip(polys, rule);
        let region = match &gs.clip {
            Some(clip) => Arc::new(Mask::intersected(&path_mask, clip)),
            None => path_mask,
        };
        if region.bbox_w == 0 || region.bbox_h == 0 {
            return tiles;
        }
        let Some(inv) = to_device.invert() else {
            self.skip(SkippedKind::Pattern, SkipReason::Undecodable);
            return tiles;
        };
        // The region's device corners in pattern space bound the tiles that
        // can possibly show.
        let (dx0, dy0) = (region.x0 as f32, region.y0 as f32);
        let (dx1, dy1) = (
            (region.x0 + region.bbox_w) as f32,
            (region.y0 + region.bbox_h) as f32,
        );
        let corners = [
            inv.apply(Point { x: dx0, y: dy0 }),
            inv.apply(Point { x: dx1, y: dy0 }),
            inv.apply(Point { x: dx0, y: dy1 }),
            inv.apply(Point { x: dx1, y: dy1 }),
        ];
        let px0 = corners.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let px1 = corners
            .iter()
            .map(|p| p.x)
            .fold(f32::NEG_INFINITY, f32::max);
        let py0 = corners.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let py1 = corners
            .iter()
            .map(|p| p.y)
            .fold(f32::NEG_INFINITY, f32::max);
        if ![px0, px1, py0, py1].iter().all(|v| v.is_finite()) {
            self.skip(SkippedKind::Pattern, SkipReason::Undecodable);
            return tiles;
        }
        let [bx0, by0, bx1, by1] = tiling.bbox;
        let i_min = ((px0 - bx1) / tiling.xstep).ceil() as i64;
        let i_max = ((px1 - bx0) / tiling.xstep).floor() as i64;
        let j_min = ((py0 - by1) / tiling.ystep).ceil() as i64;
        let j_max = ((py1 - by0) / tiling.ystep).floor() as i64;
        let count = (i_max - i_min + 1).max(0) * (j_max - j_min + 1).max(0);
        if count > MAX_PATTERN_TILES {
            self.skip(SkippedKind::Pattern, SkipReason::LimitExceeded);
            return tiles;
        }
        let saved_lock = self.color_locked;
        for j in j_min..=j_max {
            for i in i_min..=i_max {
                let origin = Matrix::translate(i as f32 * tiling.xstep, j as f32 * tiling.ystep);
                let tile_ctm = origin.concat(to_device);
                let mut pb = PathBuilder::new(tile_ctm);
                pb.rect(bx0, by0, bx1 - bx0, by1 - by0);
                let cell = Mask::from_path(
                    self.pix.width,
                    self.pix.height,
                    &mut self.raster,
                    &pb.finish(),
                    rule,
                );
                if cell.bbox_w == 0 || cell.bbox_h == 0 {
                    continue;
                }
                let clip = Arc::new(Mask::intersected(&cell, &region));
                if clip.bbox_w == 0 || clip.bbox_h == 0 {
                    continue;
                }
                let mut tgs = GState::new(tile_ctm);
                tgs.clip = Some(clip);
                tgs.fill_alpha = gs.fill_alpha;
                tgs.stroke_alpha = gs.stroke_alpha;
                tgs.blend_mode = gs.blend_mode;
                tgs.soft_mask = gs.soft_mask.clone();
                let kind = if tiling.uncolored {
                    tgs.fill_rgb = gs.fill_rgb;
                    tgs.stroke_rgb = gs.stroke_rgb;
                    FrameKind::CharProc { saved_lock }
                } else {
                    FrameKind::PageOrForm
                };
                let mut tile_chain: Vec<Arc<Dict>> = Vec::with_capacity(chain.len() + 1);
                if let Some(res) = &tiling.resources {
                    tile_chain.push(Arc::clone(res));
                }
                tile_chain.extend_from_slice(chain);
                tiles.push_back(Frame::new(
                    Arc::clone(&tiling.ops),
                    tile_chain,
                    tgs,
                    depth + 1,
                    kind,
                ));
            }
        }
        tiles
    }

    /// Paints `shading` through `polys` (the fill or stroke geometry,
    /// rasterized under `rule` and intersected with the active clip, the
    /// group soft mask and the shading's own `/BBox`), first laying down
    /// `/Background` over that same region where the shading declares one
    /// (§8.7.4.3 — pattern fills only, which is the single caller).
    ///
    /// Covers ISO 32000-1 §11.6.7.
    fn paint_shading_through(
        &mut self,
        polys: &[Subpath],
        rule: FillRule,
        shading: &Shading,
        to_device: Matrix,
        gs: GState,
    ) {
        if polys.is_empty() {
            return;
        }
        let path_mask = self.rasterize_clip(polys, rule);
        let region = match effective_mask(&gs) {
            Some(cov) => Arc::new(Mask::intersected(&path_mask, &cov)),
            None => path_mask,
        };
        let region = match shading.bbox {
            Some(b) => {
                let mut pb = PathBuilder::new(to_device);
                pb.rect(
                    b[0].min(b[2]),
                    b[1].min(b[3]),
                    (b[2] - b[0]).abs(),
                    (b[3] - b[1]).abs(),
                );
                let bbox_mask = self.rasterize_clip(&pb.finish(), FillRule::NonZero);
                Arc::new(Mask::intersected(&bbox_mask, &region))
            }
            None => region,
        };
        shading.paint_background(&mut self.pix, &region, gs.fill_alpha, gs.blend_mode);
        shading.paint(
            &mut self.pix,
            Some(&region),
            gs.fill_alpha,
            to_device,
            gs.blend_mode,
        );
    }

    /// Rasterizes `polys` under `rule` into a clip [`Mask`], reusing a
    /// cached rasterization when the exact same path was clipped earlier on
    /// this page (very common: many generators repeat an identical
    /// page-bounds "reset" clip hundreds of times per page, and re-running
    /// the scanline rasterizer over the same geometry every time is pure
    /// waste). The returned mask is pre-intersection — the caller still
    /// applies any enclosing clip on top.
    fn rasterize_clip(&mut self, polys: &[Subpath], rule: FillRule) -> Arc<Mask> {
        let key = ClipKey::new(polys, rule);
        if let Some(cached) = self.clip_cache.get(&key) {
            return Arc::clone(cached);
        }
        let mask = Arc::new(Mask::from_path(
            self.pix.width,
            self.pix.height,
            &mut self.raster,
            polys,
            rule,
        ));
        if self.clip_cache.len() < MAX_CLIP_CACHE {
            self.clip_cache.insert(key, Arc::clone(&mask));
        }
        mask
    }

    /// Resolves and caches a paintable font by resource name, paired with
    /// its report label (see [`LoadedFont`]).
    async fn glyph_font(
        &self,
        name: &str,
        chain: &[Arc<Dict>],
        cache: &mut FastMap<String, LoadedFont>,
    ) -> LoadedFont {
        if let Some(f) = cache.get(name) {
            return f.clone();
        }
        // Walk the resource chain exactly as `find_res` does — an entry
        // that resolves to null falls through to an outer scope — but
        // check the cross-page cache by each entry's object reference
        // first: a hit never resolves the dictionary at all. The cache is
        // keyed by reference, never resource name: a reference resolves to
        // the same dictionary on every page, while `/F0` may not.
        let mut font_ref = None;
        let mut dict = None;
        for res in chain {
            let Some(cat) = res.get("Font") else {
                continue;
            };
            let Ok(Object::Dict(fonts)) = self.src.resolve(cat).await else {
                continue;
            };
            let Some(value) = fonts.get(name) else {
                continue;
            };
            let entry_ref = match value {
                Object::Ref(r) => Some(*r),
                _ => None,
            };
            if let (Some(shared), Some(r)) = (&self.shared_fonts, entry_ref) {
                if let Some(loaded) = shared.font(&self.font_key(r)) {
                    cache.insert(name.to_string(), loaded.clone());
                    return loaded;
                }
            }
            if let Ok(obj) = self.src.resolve(value).await {
                if let Some(d) = obj.as_dict() {
                    font_ref = entry_ref;
                    dict = Some(d.clone());
                    break;
                }
                if !obj.is_null() {
                    // A non-dict font resource loads as nothing, exactly
                    // as the resolved lookup treated it.
                    font_ref = entry_ref;
                    break;
                }
            }
        }
        let label: Arc<str> = dict
            .as_ref()
            .and_then(|d| d.get_name("BaseFont"))
            .map_or(name, |n| n.0.as_str())
            .into();
        let loaded = match dict {
            Some(d) => {
                match GlyphFont::load_with(self.src, &d, self.painting, self.provider.as_deref())
                    .await
                {
                    Some(f) => {
                        let fallback = f
                            .fallback(self.src, &d, self.painting, self.provider.as_deref())
                            .await
                            .map(Arc::new);
                        let face = font_ref.map_or_else(next_local_face, FaceId::Ref);
                        Some((Arc::new(f), label, fallback, face))
                    }
                    None => None,
                }
            }
            None => None,
        };
        if let (Some(shared), Some(r)) = (&self.shared_fonts, font_ref) {
            shared.store(self.font_key(r), loaded.clone());
        }
        cache.insert(name.to_string(), loaded.clone());
        loaded
    }

    /// The shared-cache key for a font dictionary's reference under this
    /// render's options.
    fn font_key(&self, font: pdfboss_core::ObjRef) -> crate::FontKey {
        crate::FontKey {
            font,
            painting: self.painting,
            substitutes: self.substitutes.clone(),
        }
    }

    /// Resolves a `/Type3` font resource for painting, or `None` when the tier
    /// forbids embedded programs, the name is missing, or the resource is not a
    /// `/Type3` dict. Called only after the outline loader declined the name.
    async fn type3_font(&self, name: &str, chain: &[Arc<Dict>]) -> Option<Arc<Type3Font>> {
        if !self.painting.paints_all_embedded() {
            return None;
        }
        let dict = self
            .find_res(chain, "Font", name)
            .await
            .and_then(|o| o.as_dict().cloned())?;
        if dict.get_name("Subtype").map(|n| n.0.as_str()) != Some("Type3") {
            return None;
        }
        Type3Font::load_with(self.src, &dict).await.map(Arc::new)
    }

    /// Paints a cached, origin-relative flattened glyph outline at device
    /// origin `(dx, dy)` in color `fill`. The fill is anti-aliased,
    /// nonzero-rule, alpha- and clip-scaled through the same row painting a
    /// direct `fill_path` uses.
    ///
    /// The outline's coverage is swept once per repeating (outline,
    /// fractional-y) pair and replayed from [`Executor::glyph_spans`] for
    /// every further occurrence — text on a baseline shares its fractional
    /// y, so a line of body text sweeps each distinct glyph's edges once.
    /// Admission waits for a key's third sight: most keys on irregular or
    /// rotated text never repeat, and one or two repeats cannot pay a capture
    /// back (measured 60-67% and 10-22% per-file regressions on first- and
    /// second-sight admission), so early sights paint the direct fused way and
    /// only count in [`Executor::glyph_seen`].
    fn blit_glyph(&mut self, placed: &PlacedOutline, fill: [u8; 4], gs: &GState) {
        let cached = &placed.polys;
        let (dx, dy) = placed.at;
        let iy = dy.floor();
        let fy = dy - iy;
        let key = SpanKey {
            face: placed.face,
            fallback: placed.fallback,
            gid: placed.gid,
            linear: placed.linear,
            fy: fy.to_bits(),
        };
        if let Some(set) = self.glyph_spans.get(&key) {
            let set = Arc::clone(set);
            fill_spans(
                &mut self.pix,
                &mut self.raster,
                &set,
                dx,
                iy as i64,
                fill,
                gs.fill_alpha,
                effective_mask(gs).as_deref(),
                gs.blend_mode,
            );
            return;
        }
        let sightings = match self.glyph_seen.get_mut(&key) {
            Some(count) => {
                *count = count.saturating_add(1);
                *count
            }
            None => {
                if self.glyph_seen.len() < MAX_GLYPH_SEEN {
                    self.glyph_seen.insert(key, 1);
                }
                1
            }
        };
        if sightings >= 3 && self.glyph_spans.len() < MAX_GLYPH_SPAN_CACHE {
            self.translate_into_blit_scratch(cached, 0.0, fy);
            let captured = capture_spans(
                &mut self.raster,
                &self.glyph_blit[..cached.len()],
                FillRule::NonZero,
            );
            // `None` means a capture bound tripped (geometry taller or
            // busier than any honest glyph); the direct fill below handles
            // it, kept proportional by the page bounds.
            if let Some(set) = captured {
                let set = Arc::new(set);
                self.glyph_spans.insert(key, Arc::clone(&set));
                fill_spans(
                    &mut self.pix,
                    &mut self.raster,
                    &set,
                    dx,
                    iy as i64,
                    fill,
                    gs.fill_alpha,
                    effective_mask(gs).as_deref(),
                    gs.blend_mode,
                );
                return;
            }
        }
        self.translate_into_blit_scratch(cached, dx, dy);
        fill_path(
            &mut self.pix,
            &mut self.raster,
            &self.glyph_blit[..cached.len()],
            FillRule::NonZero,
            fill,
            gs.fill_alpha,
            effective_mask(gs).as_deref(),
            gs.blend_mode,
        );
    }

    /// Copies `cached` translated by `(tx, ty)` into the reused
    /// [`Executor::glyph_blit`] scratch, so glyph painting never allocates a
    /// fresh polygon set per occurrence.
    fn translate_into_blit_scratch(&mut self, cached: &[Subpath], tx: f32, ty: f32) {
        for (i, src) in cached.iter().enumerate() {
            if i == self.glyph_blit.len() {
                self.glyph_blit.push(Subpath {
                    points: Vec::new(),
                    closed: src.closed,
                });
            }
            let dst = &mut self.glyph_blit[i];
            dst.points.clear();
            dst.points
                .extend(src.points.iter().map(|p| Point::new(p.x + tx, p.y + ty)));
            dst.closed = src.closed;
        }
    }

    /// The outline of `code` from the font's per-glyph fallback face (see
    /// [`GlyphFallback`]), building the face on first use, with its device
    /// translation. `Some` means the code is handled — an outline to paint,
    /// or a genuinely empty one — so no `NoGlyph` report applies; `None`
    /// leaves the caller's report to fire exactly as without a fallback
    /// (none planned, no provider face, the fallback misses too, or a
    /// non-finite transform).
    ///
    /// `params` is the text-space parameter matrix `show_text` built for
    /// this glyph; the device transform is recomposed here from the FALLBACK
    /// face's own units-per-em, which need not match the primary font's. The
    /// advance is untouched: it stays the primary font's (`/Widths` is keyed
    /// per code, not per face).
    fn fallback_outline(
        &mut self,
        fallback: Option<&GlyphFallback>,
        face: FaceId,
        code: u32,
        params: Matrix,
        tm: Matrix,
        gs: &GState,
    ) -> Option<PlacedOutline> {
        let fallback = fallback?;
        let provider = self.provider.as_deref()?;
        let font = fallback.font(provider)?;
        let gid = font.gid(code);
        if gid == 0 {
            return None;
        }
        let upm = font.units_per_em();
        let to_device = Matrix::scale(1.0 / upm, 1.0 / upm)
            .concat(params)
            .concat(tm)
            .concat(gs.ctm);
        if !finite_matrix(&to_device) {
            return None;
        }
        let linear = Matrix {
            a: to_device.a,
            b: to_device.b,
            c: to_device.c,
            d: to_device.d,
            e: 0.0,
            f: 0.0,
        };
        Some(PlacedOutline {
            polys: font.flattened(gid, linear),
            at: (to_device.e, to_device.f),
            face,
            fallback: true,
            gid,
            linear: linear_bits(linear),
        })
    }

    /// Paints one show-string's glyphs as the text rendering mode asks
    /// (filled, stroked, both, neither, and accumulated for the text clip)
    /// and advances the text matrix. Codes with no drawable glyph still
    /// advance, so surrounding text stays positioned.
    ///
    /// Synchronous on purpose: an outline font is already loaded, so no I/O
    /// enters the per-glyph loop; and a Type3 string only *plans* here — its
    /// CharProc frames are pushed by the driver, one at a time, before the
    /// frame's next operator.
    ///
    /// Covers ISO 32000-1 §9.2.3, §9.2.4, §9.3.6 and §9.4.4.
    fn show_text(&mut self, frame: &mut Frame, bytes: &[u8]) {
        // A hidden optional-content span shows nothing (§8.11); the
        // advances below still happen, so a visible run that follows stays
        // placed.
        let suppressed = frame.suppressed();
        let mode = frame.gs.text_render;
        if let Some(t3) = frame.gs.text.type3.clone() {
            // Only mode 3 has any effect on a Type3 font (§9.3.6). The
            // depth guard bounds a self-referential glyph: each CharProc
            // frame is pushed at `depth + 1`, so painting stops at
            // `MAX_FORM_DEPTH` while the advances still happen.
            let paint = mode != 3 && !suppressed && frame.depth < MAX_FORM_DEPTH;
            let planned = type3_glyph_plan(
                &frame.gs.text,
                &mut frame.ts,
                &t3,
                bytes,
                frame.gs.ctm,
                paint,
            );
            frame.pending_glyphs.extend(planned);
            frame.pending_t3 = Some(t3);
            return;
        }
        // Table 106: what the mode asks of each outline. Outlines join the
        // text clip whether or not the span is hidden, because the clip is
        // graphics state, not a mark on the page.
        let fills = mode_fills(mode) && !suppressed;
        let strokes = mode_strokes(mode) && !suppressed;
        let mut clip = frame.text_clip.take();
        let gs = &frame.gs;
        let text = &gs.text;
        let ts = &mut frame.ts;
        let Some((font, label, fallback, face)) = text.font.clone() else {
            frame.text_clip = clip;
            return;
        };
        let upm = font.units_per_em();
        let vertical = font.vertical();
        let fill = gs.fill_rgba8();
        let mut i = 0;
        while i < bytes.len() {
            let (code, n) = font.code_at(bytes, i);
            i += usize::from(n);
            let cid = font.cid(code, n);
            let gid = font.gid(cid);

            // In vertical writing the glyph origin is displaced by the
            // position vector v (ISO 32000-1 §9.4.4): /W2's (vx, vy), or
            // the default (w0/2, /DW2's vy). vx shares the glyph's own
            // horizontal Tz scaling so the glyph stays centered; vy does
            // not — Tz applies to horizontal quantities only.
            let (ve, vf) = if vertical {
                let [_, vx, vy] = font.vmetrics(cid);
                (
                    -vx / 1000.0 * text.size * text.horiz,
                    -vy / 1000.0 * text.size,
                )
            } else {
                (0.0, 0.0)
            };
            // glyph units -> text space (÷ em, then the text-scaling params),
            // -> user space (Tm) -> device (CTM).
            let params = Matrix {
                a: text.size * text.horiz,
                b: 0.0,
                c: 0.0,
                d: text.size,
                e: ve,
                f: text.rise + vf,
            };
            let to_device = Matrix::scale(1.0 / upm, 1.0 / upm)
                .concat(params)
                .concat(ts.tm)
                .concat(gs.ctm);
            if !font.paints() || !(fills || strokes || clip.is_some()) {
                // A metrics-only font, or a mode that neither paints nor
                // clips: the advance below is the whole point, and nothing
                // was going to paint, so neither the paint attempt nor the
                // no-glyph report applies.
            } else if gid != 0 && finite_matrix(&to_device) {
                // Flatten under the linear part only (memoized per glyph +
                // linear map); the per-glyph translation is applied when the
                // cached outline is blitted, keeping the flatten reusable
                // across every occurrence in the run.
                let linear = Matrix {
                    a: to_device.a,
                    b: to_device.b,
                    c: to_device.c,
                    d: to_device.d,
                    e: 0.0,
                    f: 0.0,
                };
                let polys = font.flattened(gid, linear);
                if !polys.is_empty() {
                    let placed = PlacedOutline {
                        polys,
                        at: (to_device.e, to_device.f),
                        face,
                        fallback: false,
                        gid,
                        linear: linear_bits(linear),
                    };
                    self.paint_glyph(&placed, gs, (fills, strokes), fill, &mut clip);
                }
            } else if gid == 0 && !(n == 1 && code == 32) {
                // A loaded font with no glyph for this code: at `Full` with
                // a provider, a per-glyph substitute face gets the code
                // first (`fallback_outline`); only an unhandled miss is
                // reported, so a lossy render is never mistaken for a clean
                // one. The advance below still happens either way, so
                // surrounding text stays positioned. The single-byte space
                // is exempt because a space paints nothing whether or not
                // the font maps it; a two-byte 0x20 is a real CID, not a
                // space.
                match self.fallback_outline(fallback.as_deref(), face, code, params, ts.tm, gs) {
                    Some(placed) => {
                        if !placed.polys.is_empty() {
                            self.paint_glyph(&placed, gs, (fills, strokes), fill, &mut clip);
                        }
                    }
                    None => self.skip(
                        SkippedKind::Glyph,
                        SkipReason::NoGlyph {
                            code,
                            font: label.to_string(),
                        },
                    ),
                }
            }

            // Advance: (w0·Tfs + Tc + Tw[single-byte space]) · Th, or in
            // vertical writing w1·Tfs + Tc + Tw on ty with Th not applied
            // (ISO 32000-1 §9.4.4).
            let word = if n == 1 && code == 32 {
                text.word_spacing
            } else {
                0.0
            };
            let (tx, ty) = if vertical {
                let w1 = font.vmetrics(cid)[0] / 1000.0;
                (0.0, w1 * text.size + text.char_spacing + word)
            } else {
                let w0 = font.advance(cid) / upm;
                (
                    (w0 * text.size + text.char_spacing + word) * text.horiz,
                    0.0,
                )
            };
            if tx.is_finite() && ty.is_finite() {
                ts.tm = Matrix::translate(tx, ty).concat(ts.tm);
            }
        }
        frame.text_clip = clip;
    }

    /// Paints one glyph outline, `polys` in device space translated by
    /// `at`, the way the text rendering mode asks: filled in the fill
    /// colour, stroked in the stroke colour with the graphics state's line
    /// parameters (user-space quantities, so the pen follows the CTM and
    /// not the text size), and copied into the text clip accumulating for
    /// the clipping modes. Each glyph is filled then stroked on its own, so
    /// overlapping glyphs stack.
    ///
    /// Covers ISO 32000-1 §9.3.6.
    fn paint_glyph(
        &mut self,
        glyph: &PlacedOutline,
        gs: &GState,
        (fills, strokes): (bool, bool),
        fill: [u8; 4],
        clip: &mut Option<Vec<Subpath>>,
    ) {
        if fills {
            self.blit_glyph(glyph, fill, gs);
        }
        if !strokes && clip.is_none() {
            return;
        }
        self.translate_into_blit_scratch(&glyph.polys, glyph.at.0, glyph.at.1);
        let placed = &self.glyph_blit[..glyph.polys.len()];
        if strokes {
            let quads = stroke_path(placed, gs.stroke_style(), gs.ctm, &gs.dash, gs.dash_phase);
            fill_path(
                &mut self.pix,
                &mut self.raster,
                &quads,
                FillRule::NonZero,
                gs.stroke_rgba8(),
                gs.stroke_alpha,
                effective_mask(gs).as_deref(),
                gs.blend_mode,
            );
        }
        if let Some(outlines) = clip {
            outlines.extend(placed.iter().cloned());
        }
    }

    /// Builds the frame for one Type3 CharProc: resolve its stream, parse
    /// it, and frame it with the glyph CTM, the font's own `/Resources`
    /// prepended to the parent's chain, and `depth + 1`. Inherits the
    /// caller's clip, alpha, and fill color (the color a `d0` glyph paints
    /// in). Every failure is `None` — a silent skip, matching the
    /// still-advance leniency of the planner.
    ///
    /// ISO 32000-1 §9.6.5: the CharProc's *first* operator is `d0`
    /// (colored) or `d1` (uncolored). A `d1` glyph "shall not specify any
    /// color" -- its own color operators are ignored and it paints in the
    /// current text fill color -- so `color_locked` is set for the nested
    /// `run` iff the first op is `Op::SetGlyphWidthBBox`. The previous lock
    /// is saved and restored around the call (not just set to `true`) so a
    /// `d0` glyph nested inside a `d1` glyph regains color control for its
    /// own subtree, while a `d1` nested inside a `d1` stays locked, and the
    /// lock never leaks into sibling or outer content.
    async fn char_proc_frame(
        &mut self,
        glyph: &Type3Glyph,
        t3: &Type3Font,
        parent: &Frame,
    ) -> Option<Frame> {
        let cached = match &glyph.proc_obj {
            Object::Ref(r) => self.charproc_cache.get(r).cloned(),
            _ => None,
        };
        let ops: Arc<[Op]> = match cached {
            Some(ops) => ops,
            None => {
                let Ok(Object::Stream(stream)) = self.src.resolve(&glyph.proc_obj).await else {
                    return None;
                };
                // Through the content chokepoint: a CharProc labelled with
                // an image codec is passthrough bytes, refused rather than
                // parsed (silently, like every other CharProc fetch
                // failure).
                let Ok(data) = content_stream_data_with(self.src, &stream).await else {
                    return None;
                };
                let Ok(ops) = parse_content(&data) else {
                    return None;
                };
                let ops: Arc<[Op]> = ops.into();
                if let Object::Ref(r) = &glyph.proc_obj {
                    if self.charproc_cache.len() < MAX_CHARPROC_CACHE {
                        self.charproc_cache.insert(*r, Arc::clone(&ops));
                    }
                }
                ops
            }
        };
        let mut inner = parent.gs.clone();
        inner.ctm = glyph.ctm;
        let mut inner_chain: Vec<Arc<Dict>> = Vec::with_capacity(parent.chain.len() + 1);
        if let Some(d) = t3.resources() {
            inner_chain.push(Arc::clone(d));
        }
        inner_chain.extend_from_slice(&parent.chain);
        let is_d1 = matches!(ops.first(), Some(Op::SetGlyphWidthBBox(..)));
        // Setting the lock here is sound only because the driver pushes the
        // returned frame unconditionally; its pop restores `saved_lock`. On
        // `None` the lock is untouched, exactly as the recursive version's
        // early returns left it.
        let saved_lock = self.color_locked;
        self.color_locked = is_d1;
        Some(Frame::new(
            ops,
            inner_chain,
            inner,
            parent.depth + 1,
            FrameKind::CharProc { saved_lock },
        ))
    }

    /// Dispatches color, XObject, and marked-content operators (the remainder
    /// of the [`Op`] alphabet not handled directly in `run`).
    ///
    /// Every fill/stroke color-setting arm is a no-op while
    /// `self.color_locked` (inside a `d1` Type3 CharProc, ISO 32000-1
    /// §9.6.5): the glyph keeps the fill/stroke color inherited from the
    /// text graphics state instead of applying its own. XObject, inline
    /// image, shading, and marked-content ops are unaffected by the lock.
    ///
    /// Covers ISO 32000-1 §14.6.3, §8.11.3.2, §8.6.6.2 and §8.6.8.
    async fn run_color_or_misc(&mut self, op: &Op, frame: &mut Frame) -> Option<Frame> {
        if self.color_locked {
            match op {
                Op::SetFillColorSpace(_)
                | Op::SetStrokeColorSpace(_)
                | Op::SetFillColor(_)
                | Op::SetStrokeColor(_)
                | Op::SetFillColorN(_, _)
                | Op::SetStrokeColorN(_, _)
                | Op::SetFillGray(_)
                | Op::SetStrokeGray(_)
                | Op::SetFillRGB(_, _, _)
                | Op::SetStrokeRGB(_, _, _)
                | Op::SetFillCMYK(_, _, _, _)
                | Op::SetStrokeCMYK(_, _, _, _) => return None,
                _ => {}
            }
        }
        match op {
            Op::SetFillColorSpace(name) => {
                let (cs, pattern) = self.resolve_colorspace(name, &frame.chain).await;
                // A pattern space's underlying space is subject to the
                // defaults too (§8.6.5.6); the initial colour stays the
                // named space's, passed through like any other components.
                let initial = initial_components(&cs);
                let cs = self.device_or_default(frame, cs).await;
                let gs = &mut frame.gs;
                gs.fill_rgb = cs.to_rgb(initial);
                gs.fill_space = cs;
                gs.fill_pattern = pattern;
                gs.fill_pattern_name = None;
            }
            Op::SetStrokeColorSpace(name) => {
                let (cs, pattern) = self.resolve_colorspace(name, &frame.chain).await;
                let initial = initial_components(&cs);
                let cs = self.device_or_default(frame, cs).await;
                let gs = &mut frame.gs;
                gs.stroke_rgb = cs.to_rgb(initial);
                gs.stroke_space = cs;
                gs.stroke_pattern = pattern;
                gs.stroke_pattern_name = None;
            }
            Op::SetFillColor(c) => frame.gs.fill_rgb = frame.gs.fill_space.to_rgb(c),
            Op::SetStrokeColor(c) => frame.gs.stroke_rgb = frame.gs.stroke_space.to_rgb(c),
            Op::SetFillColorN(c, pattern_name) => {
                let gs = &mut frame.gs;
                if let Some(name) = pattern_name {
                    gs.fill_pattern = true;
                    gs.fill_pattern_name = Some(name.0.clone());
                    // An uncolored pattern's components are its paint color,
                    // given in the pattern space's underlying base.
                    if !c.is_empty() {
                        gs.fill_rgb = gs.fill_space.to_rgb(c);
                    }
                } else if !gs.fill_pattern {
                    gs.fill_rgb = gs.fill_space.to_rgb(c);
                }
            }
            Op::SetStrokeColorN(c, pattern_name) => {
                let gs = &mut frame.gs;
                if let Some(name) = pattern_name {
                    gs.stroke_pattern = true;
                    gs.stroke_pattern_name = Some(name.0.clone());
                    if !c.is_empty() {
                        gs.stroke_rgb = gs.stroke_space.to_rgb(c);
                    }
                } else if !gs.stroke_pattern {
                    gs.stroke_rgb = gs.stroke_space.to_rgb(c);
                }
            }
            // The device colour operators select the device space, or the
            // default standing in for it, and pass the operands through.
            Op::SetFillGray(g) => {
                let cs = self.device_or_default(frame, ColorSpace::DeviceGray).await;
                set_fill(&mut frame.gs, cs, &[*g]);
            }
            Op::SetStrokeGray(g) => {
                let cs = self.device_or_default(frame, ColorSpace::DeviceGray).await;
                set_stroke(&mut frame.gs, cs, &[*g]);
            }
            Op::SetFillRGB(r, g, b) => {
                let cs = self.device_or_default(frame, ColorSpace::DeviceRGB).await;
                set_fill(&mut frame.gs, cs, &[*r, *g, *b]);
            }
            Op::SetStrokeRGB(r, g, b) => {
                let cs = self.device_or_default(frame, ColorSpace::DeviceRGB).await;
                set_stroke(&mut frame.gs, cs, &[*r, *g, *b]);
            }
            Op::SetFillCMYK(c, m, y, k) => {
                let cs = self.device_or_default(frame, ColorSpace::DeviceCMYK).await;
                set_fill(&mut frame.gs, cs, &[*c, *m, *y, *k]);
            }
            Op::SetStrokeCMYK(c, m, y, k) => {
                let cs = self.device_or_default(frame, ColorSpace::DeviceCMYK).await;
                set_stroke(&mut frame.gs, cs, &[*c, *m, *y, *k]);
            }
            Op::XObject(name) => {
                // Inside a hidden span the whole invocation is part of the
                // span: nothing is resolved, drawn, scheduled, or reported.
                if frame.suppressed() {
                    return None;
                }
                return self
                    .do_xobject(name, &frame.chain, &frame.gs, frame.depth)
                    .await;
            }
            Op::InlineImage(img) => {
                if frame.suppressed() {
                    return None;
                }
                self.draw_inline_image(img, &frame.chain, &frame.gs).await;
            }
            // Marked content: only a `BDC /OC` span changes what paints —
            // every open is pushed (hidden or not) so `EMC` stays balanced.
            Op::BeginMarkedContent(_) => frame.marks.push(false),
            Op::BeginMarkedContentProps(tag, props) => {
                let hidden = self.marked_hidden(tag, props, &frame.chain).await;
                if hidden {
                    self.report.hidden += 1;
                }
                frame.marks.push(hidden);
            }
            Op::EndMarkedContent => {
                frame.marks.pop();
            }
            // Text state and points: nothing painted.
            _ => {}
        }
        None
    }

    /// Whether a `BDC` opens a span the optional-content configuration
    /// hides: only `/OC` tags gate anything, and with no configuration (or
    /// anything unresolvable) every span is visible.
    ///
    /// Covers ISO 32000-1 §8.11.3.2.
    async fn marked_hidden(&self, tag: &Name, props: &Object, chain: &[Arc<Dict>]) -> bool {
        let Some(oc) = &self.oc else {
            return false;
        };
        if tag.0 != "OC" {
            return false;
        }
        !oc.props_visible_with(self.src, chain, props).await
    }
}

/// One planned Type3 glyph invocation: the CharProc to run (stored as given,
/// possibly an indirect reference, resolved at paint time) and the device
/// matrix its content stream runs under.
struct Type3Glyph {
    proc_obj: Object,
    ctm: Matrix,
}

/// Plans a `/Type3` show-string: which CharProcs run under which glyph CTMs,
/// advancing the text matrix as it goes. Pure — the whole plan is knowable
/// before any glyph paints, because the advance comes from the font's
/// `/Widths` entry, never from the `wx` operand of the CharProc's `d0`/`d1`
/// (whose only consumer is the color-lock check at paint time). Were that
/// not so, this function could not exist and every glyph's position would
/// wait on the previous glyph's content stream.
///
/// Codes with no CharProc, a non-finite matrix, or `paint` false (the caller
/// is at the recursion limit) still advance, keeping surrounding text
/// positioned.
///
/// Covers ISO 32000-1 §9.6.5.
fn type3_glyph_plan(
    text: &TextParams,
    ts: &mut TextState,
    t3: &Type3Font,
    bytes: &[u8],
    ctm: Matrix,
    paint: bool,
) -> Vec<Type3Glyph> {
    let font_matrix = t3.font_matrix();
    let mut planned = Vec::new();
    for &byte in bytes {
        let code = u32::from(byte);

        // glyph space -> text space (/FontMatrix), -> the text-scaling
        // params, -> user space (Tm) -> device (CTM): the outline chain
        // with `font_matrix` substituted for `scale(1/upm)`.
        let params = Matrix {
            a: text.size * text.horiz,
            b: 0.0,
            c: 0.0,
            d: text.size,
            e: 0.0,
            f: text.rise,
        };
        let glyph_ctm = font_matrix.concat(params).concat(ts.tm).concat(ctm);
        if paint && finite_matrix(&glyph_ctm) {
            if let Some(proc_obj) = t3.char_proc(code).cloned() {
                planned.push(Type3Glyph {
                    proc_obj,
                    ctm: glyph_ctm,
                });
            }
        }

        // Advance: the glyph-space width becomes a text-space displacement
        // via the matrix x-scale, then (w0·Tfs + Tc + Tw[space]) · Th.
        let w0 = t3.width(code).unwrap_or(0.0) * font_matrix.a;
        let word = if code == 32 { text.word_spacing } else { 0.0 };
        let tx = (w0 * text.size + text.char_spacing + word) * text.horiz;
        if tx.is_finite() {
            ts.tm = Matrix::translate(tx, 0.0).concat(ts.tm);
        }
    }
    planned
}

/// The components of the initial color after selecting a color space:
/// black for the device and Indexed spaces (CMYK black is `K = 1`).
/// Separation/DeviceN start at full tint 1.0 (ISO 32000-1 8.6.6.4/8.6.6.5);
/// a `Separation` runs that through its tint transform, while the `Other`
/// approximation paints it as gray 0; feeding 1.0 everywhere also gives the
/// right dark initial color for Lab (`L = 0`), the other `Other` space.
fn initial_components(cs: &ColorSpace) -> &'static [f32] {
    match cs {
        ColorSpace::DeviceCMYK => &[0.0, 0.0, 0.0, 1.0],
        ColorSpace::Separation { .. }
        | ColorSpace::SeparationAll
        | ColorSpace::SeparationNone
        | ColorSpace::Other(_) => &[1.0; 8],
        _ => &[0.0, 0.0, 0.0, 0.0],
    }
}

/// Whether a `Tr` operand fills the glyphs. Table 106 lists 0 to 7; the
/// low two bits say fill (0), stroke (1), both (2) or neither (3) and the
/// third bit adds the outlines to the clip, so an operand outside the table
/// is read by its bits, as pdf.js reads it, instead of painting nothing.
fn mode_fills(mode: i32) -> bool {
    matches!(mode & 3, 0 | 2)
}

/// See [`mode_fills`].
fn mode_strokes(mode: i32) -> bool {
    matches!(mode & 3, 1 | 2)
}

/// See [`mode_fills`].
fn mode_clips(mode: i32) -> bool {
    mode & 4 != 0
}

/// Selects `cs` as the fill space with the colour `components` names in
/// it, leaving any pattern behind (the `g`, `rg` and `k` operators).
fn set_fill(gs: &mut GState, cs: ColorSpace, components: &[f32]) {
    gs.fill_rgb = cs.to_rgb(components);
    gs.fill_space = cs;
    gs.fill_pattern = false;
    gs.fill_pattern_name = None;
}

/// [`set_fill`] for the stroke colour (`G`, `RG` and `K`).
fn set_stroke(gs: &mut GState, cs: ColorSpace, components: &[f32]) {
    gs.stroke_rgb = cs.to_rgb(components);
    gs.stroke_space = cs;
    gs.stroke_pattern = false;
    gs.stroke_pattern_name = None;
}

impl<S: AsyncObjectSource> Executor<'_, S> {
    /// Looks up `/category/name` in the resource chain (innermost dict
    /// first), resolving references at every step.
    ///
    /// # Why the chain owns its entries
    ///
    /// `Arc<Dict>` rather than `&Dict`, which buys nothing while `run` is
    /// recursive: both chains are built one stack frame below the `run` that reads
    /// them. It is what makes the chain outlive that frame. Both build sites
    /// currently push something local — `run_form`'s `own_res` is a local `Dict`,
    /// and `run_char_proc` reaches into the `Type3Font` its caller happens to hold
    /// — so neither could survive being stored in a work-stack frame, which is how
    /// the asynchronous path has to express this recursion.
    ///
    /// Covers ISO 32000-1 §7.8.3.
    async fn find_res(&self, chain: &[Arc<Dict>], category: &str, name: &str) -> Option<Object> {
        crate::extract::find_res(self.src, chain, category, name).await
    }

    /// The space a device colour space selection paints in: the frame's
    /// default for it when its `/ColorSpace` resources declare one, else
    /// the device space itself. Any other space passes through. The
    /// frame's defaults are resolved on the first call and kept.
    ///
    /// Covers ISO 32000-1 §8.6.5.6.
    async fn device_or_default(&self, frame: &mut Frame, cs: ColorSpace) -> ColorSpace {
        if !matches!(
            cs,
            ColorSpace::DeviceGray | ColorSpace::DeviceRGB | ColorSpace::DeviceCMYK
        ) {
            return cs;
        }
        if frame.default_spaces.is_none() {
            let resolved = DefaultSpaces {
                gray: self.default_space(&frame.chain, "DefaultGray", 1).await,
                rgb: self.default_space(&frame.chain, "DefaultRGB", 3).await,
                cmyk: self.default_space(&frame.chain, "DefaultCMYK", 4).await,
            };
            frame.default_spaces = Some(resolved);
        }
        let defaults = frame.default_spaces.as_ref();
        let default = match cs {
            ColorSpace::DeviceGray => defaults.and_then(|d| d.gray.clone()),
            ColorSpace::DeviceRGB => defaults.and_then(|d| d.rgb.clone()),
            _ => defaults.and_then(|d| d.cmyk.clone()),
        };
        default.unwrap_or(cs)
    }

    /// The `/ColorSpace` resource entry `key` (`DefaultGray`, `DefaultRGB`
    /// or `DefaultCMYK`) when it names a space that may stand in for the
    /// device space with `components` components: the same component count
    /// and neither Indexed nor Lab (§8.6.5.6), nor a space that did not
    /// parse. Returns the entry's object alongside the parsed space, so an
    /// image can be read through the entry as if it were its own.
    async fn default_space(
        &self,
        chain: &[Arc<Dict>],
        key: &str,
        components: usize,
    ) -> Option<ColorSpace> {
        Some(self.default_space_entry(chain, key, components).await?.1)
    }

    /// See [`Executor::default_space`].
    async fn default_space_entry(
        &self,
        chain: &[Arc<Dict>],
        key: &str,
        components: usize,
    ) -> Option<(Object, ColorSpace)> {
        let obj = self.find_res(chain, "ColorSpace", key).await?;
        let cs = ColorSpace::parse_with(self.src, &obj, &self.icc).await;
        let unsuitable = cs.components() != components
            || matches!(
                cs,
                ColorSpace::Indexed { .. } | ColorSpace::Lab { .. } | ColorSpace::Other(_)
            );
        (!unsuitable).then_some((obj, cs))
    }

    /// Resolves a `cs`/`CS` operand: a device space name directly, the
    /// `/Pattern` space as a mid-gray flag, anything else through the
    /// `/ColorSpace` resource dictionary. Returns `(space, is_pattern)`.
    ///
    /// Covers ISO 32000-1 §8.6.6.2.
    async fn resolve_colorspace(&self, name: &Name, chain: &[Arc<Dict>]) -> (ColorSpace, bool) {
        match name.0.as_str() {
            "Pattern" => return (ColorSpace::DeviceGray, true),
            "DeviceGray" | "G" | "CalGray" => return (ColorSpace::DeviceGray, false),
            "DeviceRGB" | "RGB" | "CalRGB" => return (ColorSpace::DeviceRGB, false),
            "DeviceCMYK" | "CMYK" => return (ColorSpace::DeviceCMYK, false),
            _ => {}
        }
        match self.find_res(chain, "ColorSpace", &name.0).await {
            Some(obj) => {
                // `[/Pattern base]` resource entries are pattern spaces too;
                // the base is the space an uncolored pattern's `scn`
                // components are given in, so it is kept, not discarded.
                if let Object::Array(items) = &obj {
                    if let Some(Object::Name(n)) = items.first() {
                        if n.0 == "Pattern" {
                            let base = match items.get(1) {
                                Some(base) => {
                                    ColorSpace::parse_with(self.src, base, &self.icc).await
                                }
                                None => ColorSpace::DeviceGray,
                            };
                            return (base, true);
                        }
                    }
                }
                (
                    ColorSpace::parse_with(self.src, &obj, &self.icc).await,
                    false,
                )
            }
            None => (ColorSpace::DeviceGray, false),
        }
    }

    /// Builds the offscreen frame for an `/SMask` group dictionary
    /// (§11.6.5.2): its `/G` form runs with a fresh graphics state at the
    /// current CTM, and its pop reduces the render to a luminosity or
    /// alpha coverage mask. Failures report a dropped soft mask and paint
    /// proceeds unmasked, the old behavior as the fallback. A `/TR`
    /// transfer function bakes into a byte LUT the harvested mask maps
    /// through; one that will not load is approximated as identity and
    /// reported.
    ///
    /// Covers ISO 32000-1 §11.5.2, §11.5.3, §11.6.5, §11.6.5.2 and §8.10.3.
    async fn soft_mask_group(&mut self, sm: &Dict, frame: &Frame) -> Option<Frame> {
        let luminosity = match sm.get_name("S").map(|n| n.0.as_str()) {
            Some("Luminosity") => true,
            Some("Alpha") => false,
            _ => {
                self.skip(SkippedKind::SoftMask, SkipReason::Undecodable);
                return None;
            }
        };
        let transfer = match sm.get("TR") {
            None => None,
            Some(obj) => match self.src.resolve(obj).await {
                // `/Default` names the identity here: nothing upstream in
                // the mask pipeline has a non-default transfer to restore.
                Ok(Object::Name(n)) if n.0 == "Identity" || n.0 == "Default" => None,
                Ok(function) => match load_functions(self.src, &function).await {
                    Ok(f) => Some(transfer_lut(&f)),
                    Err(_) => {
                        self.skip(SkippedKind::SoftMask, SkipReason::Unsupported);
                        None
                    }
                },
                Err(_) => {
                    self.skip(SkippedKind::SoftMask, SkipReason::Unsupported);
                    None
                }
            },
        };
        let backdrop = if luminosity {
            // `/BC` is given in the group's own color space; reading it
            // through the group's parsed space is deferred — black is the
            // spec default and by far the common case.
            let bc = match sm.get("BC") {
                Some(obj) => floats_from(self.src, Some(obj), 1)
                    .await
                    .map(|v| (v[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
                    .unwrap_or(0),
                None => 0,
            };
            [bc, bc, bc, 255]
        } else {
            [0, 0, 0, 0]
        };
        let group = match sm.get("G") {
            Some(obj) => match self.src.resolve(obj).await {
                Ok(Object::Stream(s)) => s,
                _ => {
                    self.skip(SkippedKind::SoftMask, SkipReason::Missing);
                    return None;
                }
            },
            None => {
                self.skip(SkippedKind::SoftMask, SkipReason::Missing);
                return None;
            }
        };
        // The group renders like any form, but from a fresh graphics state
        // at the current CTM: it is its own little page, not a continuation
        // of the content around it.
        let gs = GState::new(frame.gs.ctm);
        let mut built = self
            .form_frame(&group, &frame.chain, &gs, frame.depth)
            .await?;
        built.kind = FrameKind::SoftMaskGroup {
            saved: None,
            luminosity,
            backdrop,
            transfer,
        };
        Some(built)
    }

    /// Applies the named `/ExtGState` resource: `/SMask` (a mask group or
    /// `/None`), `/BM`, `/ca /CA /LW /LC /LJ /ML /D`. Other entries are
    /// ignored.
    ///
    /// Covers ISO 32000-1 §11.2, §11.6.3, §11.6.4.4, §11.6.5.2, §8.4.3.3, §8.4.3.4, §8.4.3.5, §8.4.3.6 and §8.4.5.
    async fn apply_ext_gstate_op(&mut self, name: &Name, frame: &mut Frame) {
        let Some(Object::Dict(dict)) = self.find_res(&frame.chain, "ExtGState", &name.0).await
        else {
            return;
        };
        // A hidden span leaves the soft-mask machinery alone: the group
        // frame it would schedule is a paint-bearing child, and the
        // matching `/None` reset stays skipped so the pair is symmetric.
        // Every scalar entry below is plain graphics state and applies.
        if !frame.suppressed() {
            match dict.get("SMask") {
                None => {}
                Some(obj) => match self.src.resolve(obj).await {
                    Ok(Object::Name(n)) if n.0 == "None" => frame.gs.soft_mask = None,
                    Ok(Object::Dict(sm)) => {
                        if let Some(group) = self.soft_mask_group(&sm, frame).await {
                            frame.pending_smask = Some(Box::new(group));
                        }
                    }
                    _ => self.skip(SkippedKind::SoftMask, SkipReason::Missing),
                },
            }
        }
        if let Some(mode) = blend_mode_entry(self.src, &dict).await {
            frame.gs.blend_mode = mode;
        }
        let gs = &mut frame.gs;
        if let Some(ca) = dict_f32(self.src, &dict, "ca").await {
            gs.fill_alpha = ca.clamp(0.0, 1.0);
        }
        if let Some(ca) = dict_f32(self.src, &dict, "CA").await {
            gs.stroke_alpha = ca.clamp(0.0, 1.0);
        }
        if let Some(lw) = dict_f32(self.src, &dict, "LW").await {
            if lw >= 0.0 {
                gs.line_width = lw;
            }
        }
        if let Some(lc) = dict_f32(self.src, &dict, "LC").await {
            gs.line_cap = LineCap::from_code(lc as i32);
        }
        if let Some(lj) = dict_f32(self.src, &dict, "LJ").await {
            gs.line_join = LineJoin::from_code(lj as i32);
        }
        if let Some(ml) = dict_f32(self.src, &dict, "ML").await {
            if ml >= 1.0 {
                gs.miter_limit = ml;
            }
        }
        let d = match dict.get("D") {
            Some(o) => self.src.resolve(o).await.ok(),
            None => None,
        };
        if let Some(Object::Array(items)) = d {
            let lens = match items.first() {
                Some(o) => self.src.resolve(o).await.ok(),
                None => None,
            };
            let phase = match items.get(1) {
                Some(o) => self.src.resolve(o).await.ok().and_then(|o| o.as_f64()),
                None => None,
            };
            if let (Some(Object::Array(lens)), Some(phase)) = (lens, phase) {
                let mut dash: Vec<f32> = Vec::with_capacity(lens.len());
                for o in &lens {
                    if let Some(v) = num_f32(self.src, o).await {
                        dash.push(v);
                    }
                }
                if dash.len() == lens.len() && (phase as f32).is_finite() {
                    gs.dash = dash;
                    gs.dash_phase = phase as f32;
                }
            }
        }
    }
}

/// Resolves an object to a finite `f32`.
pub(crate) async fn num_f32<S: AsyncObjectSource>(src: &S, obj: &Object) -> Option<f32> {
    let v = src.resolve(obj).await.ok()?.as_f64()? as f32;
    v.is_finite().then_some(v)
}

/// Resolves `dict[key]` to a finite `f32`.
pub(crate) async fn dict_f32<S: AsyncObjectSource>(src: &S, dict: &Dict, key: &str) -> Option<f32> {
    num_f32(src, dict.get(key)?).await
}

/// Reads the first `n` finite numbers of a (possibly indirect) array.
pub(crate) async fn floats_from<S: AsyncObjectSource>(
    src: &S,
    obj: Option<&Object>,
    n: usize,
) -> Option<Vec<f32>> {
    let arr = match src.resolve(obj?).await {
        Ok(Object::Array(a)) if a.len() >= n => a,
        _ => return None,
    };
    let mut out: Vec<f32> = Vec::with_capacity(n);
    for o in arr.iter().take(n) {
        if let Some(v) = num_f32(src, o).await {
            out.push(v);
        }
    }
    (out.len() == n).then_some(out)
}

/// Maps a stream-decode or content-parse failure onto the reason reported
/// to callers.
fn skip_reason_for(e: &Error) -> SkipReason {
    match e {
        Error::UnsupportedFilter(name) => SkipReason::UnsupportedFilter(name.clone()),
        other => SkipReason::DecodeFailed(other.to_string()),
    }
}

/// The per-sample alpha an image's `/SMask` or `/Mask` entry asks for
/// (`/SMask` wins when both are present, §8.9.6.4). A mask that exists but
/// cannot be honored records as an ignored soft mask and the image stays
/// unmasked — exactly the pre-mask behavior, now the exception instead of
/// the rule. Shared between drawing and extraction, so both honor a mask
/// identically.
///
/// Covers ISO 32000-1 §11.6.5, §11.6.5.3, §8.9.6.1, §8.9.6.3 and §8.9.6.4.
pub(crate) async fn image_alpha_mask<S: AsyncObjectSource>(
    src: &S,
    dict: &Dict,
    base: &image::ImageMeta,
    base_data: &[u8],
    icc: &crate::color::IccCache,
    report: &mut RenderReport,
) -> Option<image::SampleMask> {
    if let Some(obj) = dict.get("SMask") {
        match src.resolve(obj).await {
            Ok(Object::Stream(s)) => {
                let data = match src.stream_data(&s).await {
                    Ok(data) => data,
                    Err(e) => {
                        report.record(SkippedKind::SoftMask, skip_reason_for(&e));
                        return None;
                    }
                };
                let cs_obj = s.dict.get("ColorSpace").cloned();
                let meta = image::ImageMeta::read_with(src, &s.dict, cs_obj.as_ref(), icc).await;
                let mut mask = image::decode_alpha(&meta, &data);
                match &mut mask {
                    // A `/Matte` says the base's samples are pre-blended
                    // with this colour; the draw un-blends them (§11.6.5.3).
                    Some(mask) => {
                        mask.matte = image::floats_of(src, &s.dict, "Matte")
                            .await
                            .map(|matte| image::matte_rgb(base, &matte));
                    }
                    None => report.record(SkippedKind::SoftMask, SkipReason::Undecodable),
                }
                return mask;
            }
            Ok(Object::Name(n)) if n.0 == "None" => {}
            Ok(Object::Null) => {}
            _ => {
                report.record(SkippedKind::SoftMask, SkipReason::Missing);
                return None;
            }
        }
    }
    match dict.get("Mask") {
        None => None,
        Some(obj) => match src.resolve(obj).await {
            Ok(Object::Stream(s)) => {
                let data = match src.stream_data(&s).await {
                    Ok(data) => data,
                    Err(e) => {
                        report.record(SkippedKind::SoftMask, skip_reason_for(&e));
                        return None;
                    }
                };
                let meta = image::ImageMeta::read_with(src, &s.dict, None, icc).await;
                if !meta.stencil {
                    // A stream-valued /Mask must be a stencil (§8.9.6.4).
                    report.record(SkippedKind::SoftMask, SkipReason::Undecodable);
                    return None;
                }
                let mask = image::decode_alpha(&meta, &data);
                if mask.is_none() {
                    report.record(SkippedKind::SoftMask, SkipReason::Undecodable);
                }
                mask
            }
            Ok(Object::Array(items)) => {
                let mut key = Vec::with_capacity(items.len());
                for item in &items {
                    match src.resolve(item).await.ok().and_then(|o| o.as_f64()) {
                        Some(v) => key.push(v as i64),
                        None => {
                            report.record(SkippedKind::SoftMask, SkipReason::Undecodable);
                            return None;
                        }
                    }
                }
                let mask = image::color_key_mask(base, base_data, &key);
                if mask.is_none() {
                    report.record(SkippedKind::SoftMask, SkipReason::Unsupported);
                }
                mask
            }
            Ok(Object::Null) => None,
            _ => {
                report.record(SkippedKind::SoftMask, SkipReason::Missing);
                None
            }
        },
    }
}

/// The `/BM` entry classified for painting: `None` when the dictionary
/// sets no mode, `Some(mode)` otherwise (ISO 32000-1 §11.3.5). An
/// unrecognized name reads as Normal, exactly as the spec tells a
/// conforming reader to treat it — that is compliance, not an
/// approximation, so it is not reported.
///
/// Covers ISO 32000-1 §11.6.3 and §8.4.5.
async fn blend_mode_entry<S: AsyncObjectSource>(src: &S, dict: &Dict) -> Option<BlendMode> {
    let bm = dict.get("BM")?;
    // An array-valued `/BM` names the first mode the reader supports.
    let selected = match src.resolve(bm).await {
        Ok(Object::Name(n)) => n.0,
        Ok(Object::Array(items)) => match src.resolve(items.first()?).await {
            Ok(Object::Name(n)) => n.0,
            _ => return None,
        },
        _ => return None,
    };
    Some(match selected.as_str() {
        "Multiply" => BlendMode::Multiply,
        "Screen" => BlendMode::Screen,
        "Overlay" => BlendMode::Overlay,
        "Darken" => BlendMode::Darken,
        "Lighten" => BlendMode::Lighten,
        "ColorDodge" => BlendMode::ColorDodge,
        "ColorBurn" => BlendMode::ColorBurn,
        "HardLight" => BlendMode::HardLight,
        "SoftLight" => BlendMode::SoftLight,
        "Difference" => BlendMode::Difference,
        "Exclusion" => BlendMode::Exclusion,
        "Hue" => BlendMode::Hue,
        "Saturation" => BlendMode::Saturation,
        "Color" => BlendMode::Color,
        "Luminosity" => BlendMode::Luminosity,
        _ => BlendMode::Normal,
    })
}

impl<S: AsyncObjectSource> Executor<'_, S> {
    /// Executes `Do`: draws an image XObject inline, or builds the frame for
    /// a form, which the driver pushes. Every await and every skip happens
    /// here at the `Do`, so the order-sensitive report reads exactly as the
    /// recursive version wrote it.
    ///
    /// Covers ISO 32000-1 §8.10.4.1, §8.11.3.3, §8.8.1 and §8.9.5.1.
    async fn do_xobject(
        &mut self,
        name: &Name,
        chain: &[Arc<Dict>],
        gs: &GState,
        depth: u32,
    ) -> Option<Frame> {
        let Some(Object::Stream(stream)) = self.find_res(chain, "XObject", &name.0).await else {
            // The name resolves to nothing, or to something that is not a
            // stream: whatever it was meant to draw, it is not drawn.
            self.skip(SkippedKind::XObject, SkipReason::Missing);
            return None;
        };
        // An `/OC` entry gates the whole XObject — image and form alike
        // (§8.11.3.5). Hidden is configured behavior: counted, not skipped.
        if let (Some(oc), Some(gate)) = (self.oc.clone(), stream.dict.get("OC")) {
            if !oc.visible_with(self.src, gate).await {
                self.report.hidden += 1;
                return None;
            }
        }
        // `/Subtype` may be indirect like any dictionary value (ISO 32000-1
        // 7.3.8.1): a direct name answers on the spot, a reference resolves.
        let resolved;
        let subtype = match stream.dict.get("Subtype") {
            Some(Object::Name(n)) => Some(n.0.as_str()),
            Some(indirect @ Object::Ref(_)) => {
                resolved = self.src.resolve(indirect).await.ok();
                resolved
                    .as_ref()
                    .and_then(|o| o.as_name())
                    .map(|n| n.0.as_str())
            }
            _ => None,
        };
        match subtype {
            Some("Image") => {
                self.draw_image_xobject(&stream, chain, gs).await;
                None
            }
            Some("Form") => self.form_frame(&stream, chain, gs, depth).await,
            // Neither subtype: a `/PS` XObject, or (seen in the wild) an
            // image whose dictionary omits `/Subtype` entirely.
            _ => {
                self.skip(SkippedKind::XObject, SkipReason::Unsupported);
                None
            }
        }
    }

    /// Paints every visible annotation's normal appearance over the page
    /// content (ISO 32000-1 §12.5.5). Each appearance is a form XObject
    /// whose `/BBox`, transformed by its `/Matrix`, is fitted onto the
    /// annotation's `/Rect` and then run like any other form, in default
    /// user space. Annotations flagged Hidden or NoView (§12.5.3), an
    /// annotation of a non-standard subtype flagged Invisible, and `/Popup`
    /// annotations (a viewer-UI artifact) paint nothing and report nothing;
    /// one flagged NoRotate on a page with `/Rotate` is turned back about
    /// the upper-left corner of its `/Rect` so it stays upright where the
    /// page rotation put that corner. An annotation with no `/AP` at all
    /// gets the appearance its own entries describe when its subtype has
    /// one (Line, §12.5.6.7;
    /// Square and Circle, §12.5.6.8; Polygon and PolyLine, §12.5.6.9; the
    /// text markups, §12.5.6.10; Ink, §12.5.6.13; a Link's declared border,
    /// §12.5.4); other annotations without
    /// a usable normal appearance paint nothing and report nothing. An
    /// appearance
    /// that exists but
    /// cannot be read or placed reports as a dropped annotation, so a page
    /// whose visible content is a stamp or a filled form field never
    /// rasterizes blank without saying why.
    ///
    /// Covers ISO 32000-1 §12.5.2, §12.5.3, §12.5.5, §12.5.6, §12.5.6.10, §12.5.6.11, §12.5.6.12, §12.5.6.13, §12.5.6.14, §12.5.6.15, §12.5.6.16, §12.5.6.17, §12.5.6.18, §12.5.6.20, §12.5.6.21, §12.5.6.22, §12.5.6.23, §12.5.6.4, §12.5.6.6, §12.5.6.7, §12.5.6.8, §12.5.6.9 and §8.11.3.3.
    async fn paint_annotations(&mut self, page: &Page, base: Matrix) {
        let Some(annots) = page.dict().get("Annots") else {
            return;
        };
        let Ok(Object::Array(items)) = self.src.resolve(annots).await else {
            return;
        };
        let chain: Vec<Arc<Dict>> = vec![Arc::new(page.resources.clone())];
        for item in &items {
            let Ok(resolved) = self.src.resolve(item).await else {
                continue;
            };
            let Some(dict) = resolved.as_dict() else {
                continue;
            };
            let flags = dict.get_int("F").unwrap_or(0);
            if flags & HIDDEN_ANNOTS != 0 {
                continue;
            }
            let standard = dict
                .get_name("Subtype")
                .is_some_and(|n| STANDARD_ANNOTS.contains(&n.0.as_str()));
            if flags & INVISIBLE_FLAG != 0 && !standard {
                continue;
            }
            // An `/OC` entry hides the annotation exactly like the Hidden
            // flag (§8.11.3.5), silently but counted.
            if let (Some(oc), Some(gate)) = (self.oc.clone(), dict.get("OC")) {
                if !oc.visible_with(self.src, gate).await {
                    self.report.hidden += 1;
                    continue;
                }
            }
            if dict.get_name("Subtype").is_some_and(|n| n.0 == "Popup") {
                continue;
            }
            let (stream, fit) = match self.normal_appearance(dict).await {
                Some(stream) => {
                    let Some(rect) = floats_from(self.src, dict.get("Rect"), 4).await else {
                        self.skip(SkippedKind::Annotation, SkipReason::Missing);
                        continue;
                    };
                    (stream, Some([rect[0], rect[1], rect[2], rect[3]]))
                }
                // An annotation declaring no /AP at all gets the appearance
                // its own entries describe (§12.5.6.7, §12.5.6.8), already in
                // default user space so nothing is fitted; a declared
                // appearance that could not be read was reported and is not
                // replaced.
                None if dict.get("AP").is_none() => {
                    match annot::synthesized(self.src, dict).await {
                        Some(stream) => (stream, None),
                        None => continue,
                    }
                }
                None => continue,
            };
            let upright = match page.rotate {
                0 => None,
                rotate if flags & NO_ROTATE_FLAG != 0 => {
                    floats_from(self.src, dict.get("Rect"), 4).await.map(|r| {
                        let (x0, y1) = (r[0].min(r[2]), r[1].max(r[3]));
                        Matrix::translate(-x0, -y1)
                            .concat(Matrix::rotate_deg(rotate as f32))
                            .concat(Matrix::translate(x0, y1))
                    })
                }
                _ => None,
            };
            let base = upright.map_or(base, |m| m.concat(base));
            if let Some(frame) = self.appearance_frame(&stream, fit, &chain, base).await {
                self.run(frame).await;
            }
        }
    }

    /// The annotation's normal appearance stream, or `None` when it has
    /// nothing to paint. `/AP` `/N` is the appearance; when `/N` is a
    /// dictionary of states, `/AS` selects one, and a single-state
    /// dictionary needs no `/AS` to be unambiguous. A declared appearance
    /// that cannot be resolved — an `/AP` that is not a dictionary, `/N`
    /// that is neither stream nor dictionary, an `/AS` naming no state, an
    /// ambiguous stateless dictionary — is a real drop and is reported; an
    /// absent `/AP` or `/N` declares nothing and stays silent.
    ///
    /// Covers ISO 32000-1 §12.5.5, §12.5.6.19, §12.7.4, §12.7.4.2, §12.7.4.2.3 and §12.7.4.2.4.
    async fn normal_appearance(&mut self, annot: &Dict) -> Option<Stream> {
        let ap = match annot.get("AP") {
            Some(o) => match self.src.resolve(o).await {
                Ok(Object::Dict(d)) => d,
                _ => {
                    self.skip(SkippedKind::Annotation, SkipReason::Missing);
                    return None;
                }
            },
            None => return None,
        };
        let n = ap.get("N")?;
        let states = match self.src.resolve(n).await {
            Ok(Object::Stream(s)) => return Some(s),
            Ok(Object::Dict(states)) => states,
            _ => {
                self.skip(SkippedKind::Annotation, SkipReason::Missing);
                return None;
            }
        };
        let selected = match annot.get_name("AS") {
            Some(name) => states.get(&name.0),
            None if states.len() == 1 => states.iter().map(|(_, v)| v).next(),
            None => None,
        };
        let Some(entry) = selected else {
            self.skip(SkippedKind::Annotation, SkipReason::Missing);
            return None;
        };
        match self.src.resolve(entry).await {
            Ok(Object::Stream(s)) => Some(s),
            _ => {
                self.skip(SkippedKind::Annotation, SkipReason::Missing);
                None
            }
        }
    }

    /// Builds the frame that paints one appearance stream: the form's
    /// `/BBox` corners are transformed by its `/Matrix`, their bounding box
    /// is fitted onto `fit`, the annotation's normalized `/Rect` (§12.5.5's
    /// appearance algorithm), and the form runs under `Matrix ∘ fit ∘ base`
    /// with the untransformed `/BBox` as its clip. Without `fit` the
    /// transformed box is left where it is, which is how a synthesized
    /// appearance drawn in default user space is placed. `None` reports the
    /// annotation as dropped — every bail-out here loses a declared
    /// appearance.
    ///
    /// Covers ISO 32000-1 §12.5.6.12 and §8.10.2.
    async fn appearance_frame(
        &mut self,
        stream: &Stream,
        fit: Option<[f32; 4]>,
        chain: &[Arc<Dict>],
        base: Matrix,
    ) -> Option<Frame> {
        let data = match content_stream_data_with(self.src, stream).await {
            Ok(data) => data,
            Err(e) => {
                self.skip(SkippedKind::Annotation, skip_reason_for(&e));
                return None;
            }
        };
        let ops = match parse_content(&data) {
            Ok(ops) => ops,
            Err(e) => {
                self.skip(SkippedKind::Annotation, skip_reason_for(&e));
                return None;
            }
        };
        let Some(bbox) = floats_from(self.src, stream.dict.get("BBox"), 4).await else {
            self.skip(SkippedKind::Annotation, SkipReason::Missing);
            return None;
        };
        let matrix = floats_from(self.src, stream.dict.get("Matrix"), 6)
            .await
            .map(|m| Matrix {
                a: m[0],
                b: m[1],
                c: m[2],
                d: m[3],
                e: m[4],
                f: m[5],
            })
            .unwrap_or_else(Matrix::identity);

        let (bx0, bx1) = (bbox[0].min(bbox[2]), bbox[0].max(bbox[2]));
        let (by0, by1) = (bbox[1].min(bbox[3]), bbox[1].max(bbox[3]));
        let corners = [
            matrix.apply(Point { x: bx0, y: by0 }),
            matrix.apply(Point { x: bx1, y: by0 }),
            matrix.apply(Point { x: bx0, y: by1 }),
            matrix.apply(Point { x: bx1, y: by1 }),
        ];
        let tx0 = corners.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let tx1 = corners
            .iter()
            .map(|p| p.x)
            .fold(f32::NEG_INFINITY, f32::max);
        let ty0 = corners.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let ty1 = corners
            .iter()
            .map(|p| p.y)
            .fold(f32::NEG_INFINITY, f32::max);
        let rect = fit.unwrap_or([tx0, ty0, tx1, ty1]);
        let (rx0, rx1) = (rect[0].min(rect[2]), rect[0].max(rect[2]));
        let (ry0, ry1) = (rect[1].min(rect[3]), rect[1].max(rect[3]));
        // A degenerate transformed box cannot be fitted by scaling; §12.5.5
        // defines the fit through a division by its extent, so paint the
        // appearance unscaled on that axis rather than inventing geometry.
        let sx = if tx1 - tx0 > 0.0 {
            (rx1 - rx0) / (tx1 - tx0)
        } else {
            1.0
        };
        let sy = if ty1 - ty0 > 0.0 {
            (ry1 - ry0) / (ty1 - ty0)
        } else {
            1.0
        };
        let fit = Matrix {
            a: sx,
            b: 0.0,
            c: 0.0,
            d: sy,
            e: rx0 - tx0 * sx,
            f: ry0 - ty0 * sy,
        };
        let ctm = matrix.concat(fit).concat(base);
        if !finite_matrix(&ctm) {
            self.skip(SkippedKind::Annotation, SkipReason::Undecodable);
            return None;
        }

        let mut gs = GState::new(ctm);
        let mut pb = PathBuilder::new(ctm);
        pb.rect(bx0, by0, bx1 - bx0, by1 - by0);
        gs.clip = Some(self.rasterize_clip(&pb.finish(), FillRule::NonZero));
        let kind = self.group_kind(&stream.dict, &mut gs).await;

        let own_res = match stream.dict.get("Resources") {
            Some(o) => match self.src.resolve(o).await {
                Ok(Object::Dict(d)) => Some(d),
                _ => None,
            },
            None => None,
        };
        let mut inner_chain: Vec<Arc<Dict>> = Vec::with_capacity(chain.len() + 1);
        if let Some(d) = own_res {
            inner_chain.push(Arc::new(d));
        }
        inner_chain.extend_from_slice(chain);
        Some(Frame::new(ops.into(), inner_chain, gs, 0, kind))
    }

    /// Paints the `sh` operator (§8.7.4.2): the named shading fills the
    /// current clip region, further clipped by the shading's own `/BBox`
    /// when it has one, in the current user space at the fill alpha.
    /// Every structural failure reports as a dropped shading — the page
    /// loses a gradient either way.
    ///
    /// Covers ISO 32000-1 §8.7.4.2.
    async fn sh_operator(&mut self, name: &str, frame: &mut Frame) {
        if frame.suppressed() {
            return;
        }
        let Some(obj) = self.find_res(&frame.chain, "Shading", name).await else {
            self.skip(SkippedKind::Shading, SkipReason::Missing);
            return;
        };
        let loaded = match Shading::load_with(self.src, &obj, &self.icc).await {
            Ok(s) => s,
            Err(e) => {
                self.skip(SkippedKind::Shading, skip_reason_for(&e));
                return;
            }
        };
        if !finite_matrix(&frame.gs.ctm) || frame.gs.ctm.invert().is_none() {
            self.skip(SkippedKind::Shading, SkipReason::Undecodable);
            return;
        }
        let region = self.shading_region(&loaded, &frame.gs, frame.gs.ctm);
        loaded.paint(
            &mut self.pix,
            region.as_deref(),
            frame.gs.fill_alpha,
            frame.gs.ctm,
            frame.gs.blend_mode,
        );
    }

    /// The coverage region a shading paints under: the active clip and
    /// group soft mask, intersected with the shading's `/BBox` (rasterized
    /// under the same matrix the shading paints with) when it declares one.
    ///
    /// Covers ISO 32000-1 §8.7.4.2.
    fn shading_region(
        &mut self,
        shading: &Shading,
        gs: &GState,
        to_device: Matrix,
    ) -> Option<Arc<Mask>> {
        let coverage = effective_mask(gs);
        match (&shading.bbox, coverage) {
            (Some(b), coverage) => {
                let mut pb = PathBuilder::new(to_device);
                pb.rect(
                    b[0].min(b[2]),
                    b[1].min(b[3]),
                    (b[2] - b[0]).abs(),
                    (b[3] - b[1]).abs(),
                );
                let bbox_mask = self.rasterize_clip(&pb.finish(), FillRule::NonZero);
                Some(match coverage {
                    Some(cov) => Arc::new(Mask::intersected(&bbox_mask, &cov)),
                    None => bbox_mask,
                })
            }
            (None, coverage) => coverage,
        }
    }

    /// Builds the frame for a form XObject: `/Matrix` concatenated before
    /// the CTM, `/BBox` intersected into the clip, own `/Resources` prepended
    /// to the chain, depth-bounded. `None` where the recursive version bailed
    /// out, with the identical report entry.
    ///
    /// Covers ISO 32000-1 §8.10.2 and §8.3.2.4.
    async fn form_frame(
        &mut self,
        stream: &Stream,
        chain: &[Arc<Dict>],
        gs: &GState,
        depth: u32,
    ) -> Option<Frame> {
        // Every bail-out below drops the form's whole content subtree --
        // images, shadings and nested forms included -- so each one is
        // reported rather than leaving a hole nobody can account for.
        if depth >= MAX_FORM_DEPTH {
            self.skip(SkippedKind::Form, SkipReason::LimitExceeded);
            return None;
        }
        // Through the content chokepoint, not raw `stream_data`: a form
        // whose trailing filter is an image codec holds passthrough bytes
        // no content parser may read (ISO 32000-1 7.4.9), and the refusal
        // reports like any other unsupported filter.
        let data = match content_stream_data_with(self.src, stream).await {
            Ok(data) => data,
            Err(e) => {
                self.skip(SkippedKind::Form, skip_reason_for(&e));
                return None;
            }
        };
        let ops = match parse_content(&data) {
            Ok(ops) => ops,
            Err(e) => {
                self.skip(SkippedKind::Form, skip_reason_for(&e));
                return None;
            }
        };
        let mut inner = gs.clone();
        if let Some(m) = floats_from(self.src, stream.dict.get("Matrix"), 6).await {
            let matrix = Matrix {
                a: m[0],
                b: m[1],
                c: m[2],
                d: m[3],
                e: m[4],
                f: m[5],
            };
            inner.ctm = matrix.concat(inner.ctm);
        }
        if let Some(b) = floats_from(self.src, stream.dict.get("BBox"), 4).await {
            let (x0, x1) = (b[0].min(b[2]), b[0].max(b[2]));
            let (y0, y1) = (b[1].min(b[3]), b[1].max(b[3]));
            let mut pb = PathBuilder::new(inner.ctm);
            pb.rect(x0, y0, x1 - x0, y1 - y0);
            let rasterized = self.rasterize_clip(&pb.finish(), FillRule::NonZero);
            inner.clip = Some(match &inner.clip {
                Some(old) => Arc::new(Mask::intersected(&rasterized, old)),
                None => rasterized,
            });
        }
        let own_res = match stream.dict.get("Resources") {
            Some(o) => match self.src.resolve(o).await {
                Ok(Object::Dict(d)) => Some(d),
                _ => None,
            },
            None => None,
        };
        let mut inner_chain: Vec<Arc<Dict>> = Vec::with_capacity(chain.len() + 1);
        if let Some(d) = own_res {
            inner_chain.push(Arc::new(d));
        }
        inner_chain.extend_from_slice(chain);
        let kind = self.group_kind(&stream.dict, &mut inner).await;
        Some(Frame::new(ops.into(), inner_chain, inner, depth + 1, kind))
    }

    /// The frame kind a form's `/Group` entry asks for. A transparency
    /// group takes the alpha, blend mode and soft mask out of `inner` for
    /// its composite and resets them for its content (§11.6.6); anything
    /// else is a plain form whose content inherits the state as it stands.
    /// `/K true` is not honoured and is reported.
    ///
    /// Covers ISO 32000-1 §11.6.6, §11.6.4.4, §11.4.4, §11.4.5 and §11.4.6.
    async fn group_kind(&mut self, dict: &Dict, inner: &mut GState) -> FrameKind {
        let Some(group) = self.transparency_group(dict).await else {
            return FrameKind::PageOrForm;
        };
        if group.knockout {
            self.skip(SkippedKind::Knockout, SkipReason::Unsupported);
        }
        let kind = FrameKind::TransparencyGroup {
            saved: None,
            isolated: group.isolated || inner.blend_mode != BlendMode::Normal,
            alpha: inner.fill_alpha,
            blend: inner.blend_mode,
            soft_mask: inner.soft_mask.take(),
            region: inner.clip.clone(),
        };
        inner.fill_alpha = 1.0;
        inner.stroke_alpha = 1.0;
        inner.blend_mode = BlendMode::Normal;
        kind
    }

    /// Whether the form's `/Group` names a transparency group, and if so
    /// its `/I` and `/K` flags (false when absent or unreadable). Every
    /// entry may be indirect. Any other group subtype is a plain form.
    ///
    /// Covers ISO 32000-1 §11.6.6, §8.10.3 and §11.4.3.
    async fn transparency_group(&self, dict: &Dict) -> Option<GroupAttrs> {
        let Ok(Object::Dict(group)) = self.src.resolve(dict.get("Group")?).await else {
            return None;
        };
        let subtype = self.src.resolve(group.get("S")?).await.ok()?;
        if subtype.as_name()?.0 != "Transparency" {
            return None;
        }
        Some(GroupAttrs {
            isolated: self.group_flag(&group, "I").await,
            knockout: self.group_flag(&group, "K").await,
        })
    }

    /// A boolean entry of a group attributes dictionary, false unless it
    /// resolves to `true`.
    async fn group_flag(&self, group: &Dict, key: &str) -> bool {
        match group.get(key) {
            Some(flag) => matches!(self.src.resolve(flag).await, Ok(Object::Bool(true))),
            None => false,
        }
    }

    /// Records one piece of content this render could not reproduce.
    fn skip(&mut self, kind: SkippedKind, reason: SkipReason) {
        self.report.record(kind, reason);
    }

    /// Draws an image XObject with the current CTM/clip/alpha; the fill
    /// color paints through `/ImageMask` stencils.
    async fn draw_image_xobject(&mut self, stream: &Stream, chain: &[Arc<Dict>], gs: &GState) {
        let data = match self.src.stream_data(stream).await {
            Ok(data) => data,
            Err(e) => {
                self.skip(SkippedKind::Image, skip_reason_for(&e));
                return;
            }
        };
        let cs_obj = self.image_colorspace(&stream.dict, chain).await;
        self.blit_image(&stream.dict, &data, cs_obj, gs).await;
    }

    /// Draws an inline image: its filters (abbreviations included) are
    /// applied here, then it follows the XObject path.
    async fn draw_inline_image(&mut self, img: &ImageParams, chain: &[Arc<Dict>], gs: &GState) {
        let stream = Stream {
            dict: img.dict.clone(),
            data: img.data.clone(),
        };
        // `stream_data` on a synthetic stream applies exactly the filter
        // chain `decode_stream` would: the synchronous `Document::stream_data`
        // IS `decode_stream(s, self)`, and an asynchronous source decodes the
        // same way.
        let data = match self.src.stream_data(&stream).await {
            Ok(data) => data,
            Err(e) => {
                self.skip(SkippedKind::Image, skip_reason_for(&e));
                return;
            }
        };
        let cs_obj = self.image_colorspace(&img.dict, chain).await;
        self.blit_image(&img.dict, &data, cs_obj, gs).await;
    }

    /// The per-sample alpha an image's `/SMask` or `/Mask` entry asks for,
    /// via the shared [`image_alpha_mask`], recording every miss in this
    /// render's report.
    async fn image_alpha_mask(
        &mut self,
        dict: &Dict,
        base: &image::ImageMeta,
        base_data: &[u8],
    ) -> Option<image::SampleMask> {
        image_alpha_mask(self.src, dict, base, base_data, &self.icc, &mut self.report).await
    }

    async fn blit_image(&mut self, dict: &Dict, data: &[u8], cs_obj: Option<Object>, gs: &GState) {
        // `data` is decoded samples, a raw JPEG, or a JPEG 2000 file: the
        // filter chain passes only `DCTDecode` and `JPXDecode` through
        // (ISO 32000-1 7.4.9) and rejects every other codec, so nothing
        // reaches the sample reader that the image layer cannot decode.
        // That rejection surfaces above, where `stream_data` fails.
        //
        // An `/Indexed` palette stored as a stream that will not decode
        // leaves the space with no palette at all, painting every sample
        // black; the image still draws, but not as the page describes it.
        let palette_err = match cs_obj.as_ref() {
            Some(o) => color::palette_error_with(self.src, o).await,
            None => None,
        };
        if let Some(e) = palette_err {
            self.skip(SkippedKind::Image, skip_reason_for(&e));
        }
        let meta = image::ImageMeta::read_with(self.src, dict, cs_obj.as_ref(), &self.icc).await;
        let smask = self.image_alpha_mask(dict, &meta, data).await;
        if gs.fill_pattern && meta.stencil {
            // The stencil paints the pattern's stand-in gray, not the
            // pattern (see `GState::fill_rgba8`).
            self.skip(SkippedKind::Pattern, SkipReason::Unsupported);
        }
        let fill = gs.fill_rgba8();
        // A stencil paints the fill colour, and a `/Separation /None` fill
        // never marks the page (ISO 32000-1 §8.6.6.4): nothing to draw and
        // nothing lost, so nothing to report.
        if meta.stencil && fill[3] == 0 {
            return;
        }
        let coverage = effective_mask(gs);
        let outcome = image::draw(
            &mut self.pix,
            &meta,
            data,
            &DrawParams {
                ctm: gs.ctm,
                alpha: gs.fill_alpha,
                fill_rgb: [fill[0], fill[1], fill[2]],
                clip: coverage.as_deref(),
                blend: gs.blend_mode,
                smask: smask.as_ref(),
            },
        );
        match outcome {
            image::Drawn::Whole => {}
            image::Drawn::Truncated => self.skip(SkippedKind::Image, SkipReason::Truncated),
            image::Drawn::Nothing => self.skip(SkippedKind::Image, SkipReason::Undecodable),
            image::Drawn::Failed(reason) => {
                self.skip(SkippedKind::Image, SkipReason::DecodeFailed(reason))
            }
            // The image painted, but not whole: one entry per distinct loss,
            // so the caller knows the render is an approximation.
            image::Drawn::Degraded(notes) => {
                for note in notes {
                    self.skip(SkippedKind::Image, SkipReason::DecodeFailed(note));
                }
            }
        }
    }

    /// The image's `/ColorSpace` value with resource-name indirection
    /// resolved (a non-device name is looked up in `/ColorSpace` resources)
    /// and a device space replaced by the default colour space the
    /// resources declare for it, when they declare a suitable one.
    ///
    /// Covers ISO 32000-1 §8.6.5.6.
    async fn image_colorspace(&self, dict: &Dict, chain: &[Arc<Dict>]) -> Option<Object> {
        let resolved = crate::extract::image_colorspace(self.src, dict, chain).await?;
        let Object::Name(n) = &resolved else {
            return Some(resolved);
        };
        let (key, components) = match n.0.as_str() {
            "DeviceGray" | "G" => ("DefaultGray", 1),
            "DeviceRGB" | "RGB" => ("DefaultRGB", 3),
            "DeviceCMYK" | "CMYK" => ("DefaultCMYK", 4),
            _ => return Some(resolved),
        };
        match self.default_space_entry(chain, key, components).await {
            Some((default, _)) => Some(default),
            None => Some(resolved),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // The crate-root wrapper, exercised here so these tests keep covering the
    // exact entry point external callers use.
    use crate::render_page_with_options;
    use crate::type1::tests::build_type1_box_fixture;
    use crate::{GlyphPainting, RenderOptions};
    use pdfboss_testkit::{doc_with_graphics, PdfBuilder};

    #[test]
    fn render_options_default_is_all_embedded() {
        assert_eq!(
            RenderOptions::default().glyph_painting,
            GlyphPainting::AllEmbedded
        );
    }

    #[test]
    fn all_glyph_tiers_match_default_render_today() {
        // The content stream is a raw filled rectangle with no font at all,
        // so no glyph loading happens at any tier -- the render is
        // tier-invariant by construction, regardless of which loaders exist.
        let bytes = small_doc("", b"1 0 0 rg 10 10 80 80 re f", |_| {});
        let doc = Document::load(bytes).expect("load");
        let page = doc.page(0).expect("page");
        let base =
            render_page_with_options(&doc, &page, 1.0, &RenderOptions::default()).expect("render");
        for tier in [
            GlyphPainting::EmbeddedTrueTypeOnly,
            GlyphPainting::AllEmbedded,
            GlyphPainting::Full,
        ] {
            let opts = RenderOptions {
                glyph_painting: tier,
                ..Default::default()
            };
            let got = render_page_with_options(&doc, &page, 1.0, &opts).expect("render");
            assert_eq!(got, base, "tier {tier:?} differs from default render");
        }
    }

    /// Renders page 0 of `bytes` at `scale`.
    fn render(bytes: Vec<u8>, scale: f32) -> Pixmap {
        let doc = Document::load(bytes).expect("load");
        let page = doc.page(0).expect("page");
        render_page_with_options(&doc, &page, scale, &RenderOptions::default()).expect("render")
    }

    fn px(pix: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let off = ((y * pix.width + x) * 4) as usize;
        pix.data[off..off + 4].try_into().unwrap()
    }

    const WHITE: [u8; 4] = [255, 255, 255, 255];
    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLACK: [u8; 4] = [0, 0, 0, 255];

    /// A one-page 100x100 document with the given content and resources.
    fn small_doc(resources: &str, content: &[u8], extra: impl FnOnce(&mut PdfBuilder)) -> Vec<u8> {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            &format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] \
                 /Resources << {resources} >> /Contents 4 0 R >>"
            ),
        );
        b.stream(4, "", content);
        extra(&mut b);
        b.build(1)
    }

    /// `3 Tr` is how a searchable scan hides its OCR text layer
    /// (ISO 32000-1 §9.3.6): the glyphs position but never paint. Painting
    /// them double-prints every such page — the scan and the recognized
    /// text over it. The advance must survive, though, so a later visible
    /// run lands where the invisible one left off.
    // Covers ISO 32000-1 §9.2.3 and §9.6.6.3.
    #[test]
    fn invisible_text_mode_advances_without_painting() {
        let bytes = small_doc(
            "/Font << /T3 5 0 R >>",
            b"BT /T3 100 Tf 3 Tr 0 20 Td <41> Tj 0 Tr <41> Tj ET",
            |b| {
                b.object(
                    5,
                    "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
                     /FontMatrix [0.001 0 0 0.001 0 0] \
                     /Encoding << /Differences [65 /box] >> \
                     /CharProcs << /box 6 0 R >> /FirstChar 65 /Widths [500] >>",
                );
                b.stream(6, "", b"500 0 d0 0 0 500 500 re f");
            },
        );
        let pix = render(bytes, 1.0);
        // Each glyph is a 50x50 box on the baseline at y 20; the invisible
        // first one spans device x 0..50, the visible second x 50..100.
        assert_eq!(px(&pix, 25, 50), WHITE, "invisible glyph painted");
        assert_eq!(px(&pix, 75, 50), BLACK, "visible glyph after the advance");
    }

    /// "Only a value of 3 for text rendering mode shall have any effect on
    /// text displayed in a Type 3 font" (ISO 32000-1 §9.3.6): a Type3 glyph
    /// shown in mode 7 paints as its CharProc says and clips nothing, and
    /// nothing is reported.
    // Covers ISO 32000-1 §9.2.3 and §9.3.6.
    #[test]
    fn type3_text_ignores_every_mode_but_invisible() {
        let font = |b: &mut PdfBuilder| {
            b.object(
                5,
                "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
                 /FontMatrix [0.001 0 0 0.001 0 0] \
                 /Encoding << /Differences [65 /box] >> \
                 /CharProcs << /box 6 0 R >> /FirstChar 65 /Widths [500] >>",
            );
            b.stream(6, "", b"500 0 d0 0 0 500 500 re f");
        };
        let clipping = small_doc(
            "/Font << /T3 5 0 R >>",
            b"BT /T3 100 Tf 7 Tr 0 20 Td <41> Tj ET 1 0 0 rg 60 60 30 30 re f",
            font,
        );
        let (pix, report) = render_reporting(clipping);
        assert_eq!(drops(&report), vec![], "mode 7 reports nothing");
        assert_eq!(px(&pix, 25, 50), BLACK, "mode 7 paints a Type3 glyph");
        assert_eq!(px(&pix, 75, 25), RED, "mode 7 clips nothing for Type3");
        let invisible = small_doc(
            "/Font << /T3 5 0 R >>",
            b"BT /T3 100 Tf 3 Tr 0 20 Td <41> Tj ET",
            font,
        );
        let (pix, _) = render_reporting(invisible);
        assert_eq!(px(&pix, 25, 50), WHITE, "mode 3 hides a Type3 glyph");
    }

    /// The fixture glyph is the rectangle x 100..600, y 0..700 of a
    /// 1000-unit em; at `100 Tf` from `20 50 Td` on the 200-unit page it
    /// covers user x 30..80, y 50..120, so its interior is device (55, 115),
    /// its left edge device column 30 and its top edge device row 80.
    // Covers ISO 32000-1 §9.3.6.
    #[test]
    fn stroke_render_modes_paint_the_outline_in_the_stroke_colour() {
        const BLUE: [u8; 4] = [0, 0, 255, 255];
        let show = |mode: &str| {
            let content =
                format!("1 0 0 RG 0 0 1 rg 4 w BT /F0 100 Tf {mode} Tr 20 50 Td <41> Tj ET");
            render(doc_with_incomplete_truetype_font(content.as_bytes()), 1.0)
        };
        let pix = show("1");
        assert_eq!(px(&pix, 55, 115), WHITE, "mode 1 leaves the interior");
        assert_eq!(px(&pix, 30, 115), RED, "mode 1 strokes the left edge");
        assert_eq!(px(&pix, 55, 80), RED, "mode 1 strokes the top edge");
        assert_eq!(px(&pix, 26, 115), WHITE, "the 4-unit band ends 2 units out");
        let pix = show("2");
        assert_eq!(px(&pix, 55, 115), BLUE, "mode 2 fills the interior");
        assert_eq!(px(&pix, 30, 115), RED, "mode 2 strokes over the fill");
        let pix = show("0");
        assert_eq!(px(&pix, 55, 115), BLUE, "mode 0 fills");
        assert_eq!(px(&pix, 30, 115), BLUE, "mode 0 does not stroke");
        assert_eq!(px(&pix, 28, 115), WHITE);
        // An operand outside the table is read by its bits, as pdf.js reads
        // it: 8 has neither the stroke bit nor the clip bit, so it fills.
        let pix = show("8");
        assert_eq!(px(&pix, 55, 115), BLUE, "mode 8 fills");
    }

    /// Modes 4 to 7 add the glyph outlines to the clipping path when the text
    /// object ends; the clip stays until `Q`, and no glyph means no clip.
    // Covers ISO 32000-1 §9.2.3 and §9.3.6.
    #[test]
    fn clip_render_modes_intersect_the_clip_when_the_text_object_ends() {
        const BLUE: [u8; 4] = [0, 0, 255, 255];
        let page =
            |content: &str| render_reporting(doc_with_incomplete_truetype_font(content.as_bytes()));
        let (pix, report) = page("BT /F0 100 Tf 7 Tr 20 50 Td <41> Tj ET 0 0 200 200 re f");
        assert_eq!(drops(&report), vec![], "mode 7 is no approximation");
        assert_eq!(px(&pix, 55, 115), BLACK, "inside the glyph");
        assert_eq!(px(&pix, 10, 10), WHITE, "outside the glyph");
        assert_eq!(px(&pix, 100, 115), WHITE, "beside the glyph");
        // Mode 4 fills the glyph, then the clip narrows what follows.
        let (pix, _) =
            page("1 0 0 rg BT /F0 100 Tf 4 Tr 20 50 Td <41> Tj ET 0 0 1 rg 0 0 200 200 re f");
        assert_eq!(px(&pix, 55, 115), BLUE);
        assert_eq!(px(&pix, 10, 10), WHITE);
        // Mode 5 strokes the glyph in the stroke colour, then clips: the
        // outer half of the stroke band stays, the inner half is painted
        // over by the fill the clip lets through.
        let (pix, _) =
            page("1 0 0 RG 4 w BT /F0 100 Tf 5 Tr 20 50 Td <41> Tj ET 0 0 1 rg 0 0 200 200 re f");
        assert_eq!(px(&pix, 28, 115), RED, "mode 5 strokes");
        assert_eq!(
            px(&pix, 55, 95),
            BLUE,
            "the later fill paints inside the glyph"
        );
        assert_eq!(px(&pix, 150, 50), WHITE, "and nowhere else");
        // The clip is graphics state: Q restores the page.
        let (pix, _) = page("q BT /F0 100 Tf 7 Tr 20 50 Td <41> Tj ET Q 0 0 200 200 re f");
        assert_eq!(px(&pix, 10, 10), BLACK, "Q restored the clip");
        // No glyph outlines, no clip: an empty text object and a space.
        let (pix, _) = page("BT /F0 100 Tf 7 Tr ET 0 0 200 200 re f");
        assert_eq!(px(&pix, 10, 10), BLACK, "empty text object");
        let (pix, _) = page("BT /F0 100 Tf 7 Tr 20 50 Td <20> Tj ET 0 0 200 200 re f");
        assert_eq!(px(&pix, 10, 10), BLACK, "a space has no outline");
        // A clipping mode set inside the text object accumulates from there,
        // and the clip applies only after the object's own painting.
        let (pix, _) = page("BT /F0 100 Tf 20 50 Td 0 Tr <41> Tj 7 Tr <41> Tj ET 0 0 200 200 re f");
        assert_eq!(
            px(&pix, 55, 115),
            BLACK,
            "the first glyph was filled before the clip"
        );
        assert_eq!(px(&pix, 105, 115), BLACK, "the second glyph is the clip");
        assert_eq!(px(&pix, 10, 10), WHITE);
    }

    /// The rendering mode is graphics state (ISO 32000-1 §9.3.1, Table 104),
    /// so `Q` must restore it: producers write `q … 3 Tr … Q` and rely on
    /// the restore instead of issuing `0 Tr`. A mode that leaked past `Q`
    /// would blank every glyph after the OCR block — worse than the
    /// double-print it was hiding.
    // Covers ISO 32000-1 §8.4.2 and §9.3.6.
    #[test]
    fn text_render_mode_is_restored_by_q() {
        let bytes = small_doc(
            "/Font << /T3 5 0 R >>",
            b"q BT /T3 100 Tf 3 Tr ET Q BT /T3 100 Tf 0 20 Td <41> Tj ET",
            |b| {
                b.object(
                    5,
                    "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
                     /FontMatrix [0.001 0 0 0.001 0 0] \
                     /Encoding << /Differences [65 /box] >> \
                     /CharProcs << /box 6 0 R >> /FirstChar 65 /Widths [500] >>",
                );
                b.stream(6, "", b"500 0 d0 0 0 500 500 re f");
            },
        );
        let pix = render(bytes, 1.0);
        assert_eq!(px(&pix, 25, 50), BLACK, "text after Q must paint");
    }

    /// A one-page 100x100 document like [`small_doc`], with two optional
    /// content groups: object 8 stays on and object 9 is off in the default
    /// configuration, reachable from content as `/Properties` entries `/V`
    /// (visible) and `/H` (hidden).
    fn oc_doc(resources: &str, content: &[u8], extra: impl FnOnce(&mut PdfBuilder)) -> Vec<u8> {
        let mut b = PdfBuilder::new();
        b.object(
            1,
            "<< /Type /Catalog /Pages 2 0 R /OCProperties \
             << /OCGs [8 0 R 9 0 R] /D << /OFF [9 0 R] >> >> >>",
        );
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            &format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] \
                 /Resources << /Properties << /V 8 0 R /H 9 0 R >> {resources} >> \
                 /Contents 4 0 R >>"
            ),
        );
        b.stream(4, "", content);
        b.object(8, "<< /Type /OCG /Name (shown) >>");
        b.object(9, "<< /Type /OCG /Name (hidden) >>");
        extra(&mut b);
        b.build(1)
    }

    /// A `BDC /OC` span whose group the default configuration turns off
    /// paints nothing; a span whose group stays on paints normally. Hidden
    /// content is configured behavior: one count on the dedicated counter,
    /// nothing in the drop list, and the report still reads empty.
    // Covers ISO 32000-1 §8.11.2.1 and §8.11.3.2.
    #[test]
    fn hidden_span_suppresses_marks_and_counts() {
        let bytes = oc_doc(
            "",
            b"1 0 0 rg /OC /H BDC 10 10 30 30 re f EMC /OC /V BDC 60 60 30 30 re f EMC",
            |_| {},
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 25, 75), WHITE, "the hidden span must not paint");
        assert_eq!(px(&pix, 75, 25), RED, "the visible span paints");
        assert_eq!(report.hidden, 1);
        assert_eq!(drops(&report), vec![], "hidden is not a drop");
        assert!(report.is_empty(), "hidden does not dirty the report");
    }

    /// Suppression nests as a stack: a visible span inside a hidden one
    /// stays suppressed, and a hidden span inside a visible one suppresses
    /// only itself. State set inside a hidden span (here the fill color)
    /// still executes and survives the span.
    // Covers ISO 32000-1 §8.11.3.2.
    #[test]
    fn suppression_nests_and_state_survives() {
        let bytes = oc_doc(
            "",
            b"/OC /H BDC 1 0 0 rg /OC /V BDC 10 10 30 30 re f EMC EMC 60 60 30 30 re f",
            |_| {},
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 25, 75), WHITE, "visible-in-hidden is suppressed");
        assert_eq!(px(&pix, 75, 25), RED, "after EMC the red state persists");
        assert_eq!(report.hidden, 1);

        let bytes = oc_doc(
            "",
            b"1 0 0 rg /OC /V BDC 10 10 30 30 re f /OC /H BDC 60 60 30 30 re f EMC EMC",
            |_| {},
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 25, 75), RED, "the visible outer span paints");
        assert_eq!(px(&pix, 75, 25), WHITE, "hidden-in-visible is suppressed");
        assert_eq!(report.hidden, 1);
    }

    /// A stray `EMC` pops nothing, and a hidden span left open at the end
    /// of the stream suppresses to the end without leaking anywhere else.
    // Covers ISO 32000-1 §8.11.3.2.
    #[test]
    fn stray_emc_clamps_and_open_spans_end_with_the_stream() {
        let bytes = oc_doc(
            "",
            b"EMC 1 0 0 rg 10 10 30 30 re f /OC /H BDC 60 60 30 30 re f",
            |_| {},
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 25, 75), RED, "a stray EMC must not suppress");
        assert_eq!(px(&pix, 75, 25), WHITE, "the open hidden span suppresses");
        assert_eq!(report.hidden, 1);
    }

    /// The properties name may resolve to a membership dictionary; its
    /// `/OCGs` groups keep their reference identity through the raw
    /// `/Properties` lookup, so the off group hides the span. With no
    /// `/OCProperties` at all the same span paints — nothing to be off.
    // Covers ISO 32000-1 §8.11.2.2 and §8.11.4.5.
    #[test]
    fn membership_properties_and_absent_configuration() {
        let bytes = oc_doc(
            "/Properties << /M 30 0 R >>",
            b"1 0 0 rg /OC /M BDC 10 10 30 30 re f EMC",
            |b| {
                b.object(30, "<< /Type /OCMD /OCGs [9 0 R] >>");
            },
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 25, 75), WHITE, "the membership hides the span");
        assert_eq!(report.hidden, 1);

        let bytes = small_doc(
            "/Properties << /H 8 0 R >>",
            b"1 0 0 rg /OC /H BDC 10 10 30 30 re f EMC",
            |b| {
                b.object(8, "<< /Type /OCG /Name (loose) >>");
            },
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 25, 75), RED, "no configuration, every layer on");
        assert_eq!(report.hidden, 0);
    }

    /// Text in a hidden span paints nothing but still advances — a visible
    /// run after `EMC` lands where the hidden one left off (the same
    /// contract as `3 Tr`), with no no-glyph noise from the hidden run.
    // Covers ISO 32000-1 §8.11.3.2.
    #[test]
    fn hidden_span_text_advances_without_painting() {
        let bytes = oc_doc(
            "/Font << /T3 5 0 R >>",
            b"BT /T3 100 Tf 0 20 Td /OC /H BDC <41> Tj EMC <41> Tj ET",
            |b| {
                b.object(
                    5,
                    "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
                     /FontMatrix [0.001 0 0 0.001 0 0] \
                     /Encoding << /Differences [65 /box] >> \
                     /CharProcs << /box 6 0 R >> /FirstChar 65 /Widths [500] >>",
                );
                b.stream(6, "", b"500 0 d0 0 0 500 500 re f");
            },
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 25, 50), WHITE, "hidden glyph painted");
        assert_eq!(px(&pix, 75, 50), BLACK, "visible glyph after the advance");
        assert_eq!(report.hidden, 1);
        assert!(report.is_empty(), "no reports from the hidden run");
    }

    /// `W n` inside a hidden span still narrows the clip: clipping is
    /// graphics state carried past `EMC`, not a mark on the page.
    // Covers ISO 32000-1 §8.11.3.2 and §14.6.3.
    #[test]
    fn clip_from_hidden_span_still_applies() {
        let bytes = oc_doc(
            "",
            b"/OC /H BDC 20 20 40 40 re W n EMC 0 0 100 100 re f",
            |_| {},
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 40, 60), BLACK, "inside the hidden span's clip");
        assert_eq!(px(&pix, 10, 10), WHITE, "outside it");
        assert_eq!(report.hidden, 1);
    }

    /// No paint-bearing child runs out of a hidden span: a form `Do` is not
    /// scheduled (and reports nothing, not even a missing resource), and a
    /// pattern fill neither loads nor reports its pattern.
    #[test]
    fn hidden_span_schedules_no_children_and_reports_nothing() {
        let bytes = oc_doc(
            "/XObject << /Fx 5 0 R >>",
            b"/OC /H BDC /Fx Do /Nope Do /Pattern cs /P1 scn 10 10 30 30 re f EMC",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Form /BBox [0 0 100 100]",
                    b"1 0 0 rg 0 0 100 100 re f",
                );
            },
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 50, 50), WHITE, "the form must not run");
        assert_eq!(drops(&report), vec![], "a hidden span reports nothing");
        assert_eq!(report.hidden, 1);
    }

    /// A `gs` inside a hidden span leaves the soft-mask machinery alone: no
    /// offscreen group runs, and the paint after `EMC` composites unmasked.
    // Covers ISO 32000-1 §11.6.5.2.
    #[test]
    fn hidden_span_skips_soft_mask_groups() {
        let bytes = oc_doc(
            "/ExtGState << /GS1 << /SMask << /S /Luminosity /G 5 0 R >> >> >>",
            b"/OC /H BDC /GS1 gs EMC 1 0 0 rg 10 10 30 30 re f",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
                     /Group << /S /Transparency >>",
                    b"",
                );
            },
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 25, 75), RED, "no mask was harvested");
        assert_eq!(drops(&report), vec![]);
        assert_eq!(report.hidden, 1);
    }

    /// An `/OC` entry on the XObject itself gates both arms: a hidden form
    /// and a hidden image draw nothing and count once each; the same form
    /// under the on group draws.
    // Covers ISO 32000-1 §8.11.3.3 and §8.9.5.1.
    #[test]
    fn xobject_oc_entry_gates_forms_and_images() {
        let form = |oc: &str| {
            oc_doc("/XObject << /Fx 5 0 R >>", b"/Fx Do", |b| {
                b.stream(
                    5,
                    &format!("/Type /XObject /Subtype /Form /BBox [0 0 100 100] /OC {oc}"),
                    b"1 0 0 rg 0 0 100 100 re f",
                );
            })
        };
        let (pix, report) = render_reporting(form("9 0 R"));
        assert_eq!(px(&pix, 50, 50), WHITE, "the off form must not draw");
        assert_eq!(report.hidden, 1);
        assert_eq!(drops(&report), vec![]);
        let (pix, report) = render_reporting(form("8 0 R"));
        assert_eq!(px(&pix, 50, 50), RED, "the on form draws");
        assert_eq!(report.hidden, 0);

        let bytes = oc_doc(
            "/XObject << /Im 5 0 R >>",
            b"q 100 0 0 100 0 0 cm /Im Do Q",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Image /Width 1 /Height 1 \
                     /ColorSpace /DeviceGray /BitsPerComponent 8 /OC 9 0 R",
                    &[0x00],
                );
            },
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 50, 50), WHITE, "the off image must not draw");
        assert_eq!(report.hidden, 1);
        assert_eq!(drops(&report), vec![]);
    }

    /// An annotation's `/OC` entry hides it like the Hidden flag — silent
    /// in the drop list, counted on the dedicated counter — and an on-group
    /// annotation paints exactly as without the entry.
    // Covers ISO 32000-1 §12.5.3, §12.5.6.12 and §8.11.3.3.
    #[test]
    fn annotation_oc_entry_gates_the_appearance() {
        let stamp = |oc: &str, extra: &mut PdfBuilder| {
            extra.object(
                10,
                &format!(
                    "<< /Type /Annot /Subtype /Stamp /Rect [20 20 60 60] \
                     /OC {oc} /AP << /N 20 0 R >> >>"
                ),
            );
            extra.stream(
                20,
                "/Type /XObject /Subtype /Form /BBox [0 0 10 10]",
                b"1 0 0 rg 0 0 10 10 re f",
            );
        };
        let with = |oc: &'static str| {
            let mut b = PdfBuilder::new();
            b.object(
                1,
                "<< /Type /Catalog /Pages 2 0 R /OCProperties \
                 << /OCGs [8 0 R 9 0 R] /D << /OFF [9 0 R] >> >> >>",
            );
            b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
            b.object(
                3,
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] \
                 /Contents 4 0 R /Annots [10 0 R] >>",
            );
            b.stream(4, "", b"");
            b.object(8, "<< /Type /OCG /Name (shown) >>");
            b.object(9, "<< /Type /OCG /Name (hidden) >>");
            stamp(oc, &mut b);
            render_reporting(b.build(1))
        };
        let (pix, report) = with("9 0 R");
        assert_eq!(px(&pix, 40, 60), WHITE, "the off annotation must not paint");
        assert_eq!(report.hidden, 1);
        assert_eq!(drops(&report), vec![]);
        let (pix, report) = with("8 0 R");
        assert_eq!(px(&pix, 40, 60), RED, "the on annotation paints");
        assert_eq!(report.hidden, 0);
    }

    /// The default render is the viewer's state: a print-only layer, whose
    /// `/Usage` View state the configuration's `/AS` array applies, does not
    /// paint, while a Design-intent group the `/OFF` array names paints
    /// anyway, having no effect on visibility under a View configuration.
    /// A state built for the Print event paints the print-only layer.
    // Covers ISO 32000-1 §8.11.2.3, §8.11.4.4 and §8.11.4.5.
    #[test]
    fn usage_application_and_intent_decide_what_paints() {
        let mut b = PdfBuilder::new();
        b.object(
            1,
            "<< /Type /Catalog /Pages 2 0 R /OCProperties \
             << /OCGs [8 0 R 9 0 R] /D << /OFF [9 0 R] \
             /AS [ << /Event /View /OCGs [8 0 R] /Category [/View] >> \
             << /Event /Print /OCGs [8 0 R] /Category [/Print] >> ] >> >> >>",
        );
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] \
             /Resources << /Properties << /P 8 0 R /D 9 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(
            4,
            "",
            b"1 0 0 rg /OC /P BDC 10 10 30 30 re f EMC /OC /D BDC 60 60 30 30 re f EMC",
        );
        b.object(
            8,
            "<< /Type /OCG /Name (print only) \
             /Usage << /View << /ViewState /OFF >> /Print << /PrintState /ON >> >> >>",
        );
        b.object(9, "<< /Type /OCG /Name (guides) /Intent /Design >>");
        let bytes = b.build(1);
        let (pix, report) = render_reporting(bytes.clone());
        assert_eq!(
            px(&pix, 25, 75),
            WHITE,
            "the print-only layer is off on screen"
        );
        assert_eq!(px(&pix, 75, 25), RED, "a Design group cannot hide content");
        assert_eq!(report.hidden, 1);

        let doc = Document::load(bytes).expect("load");
        let page = doc.page(0).expect("page 0");
        let opts = RenderOptions {
            oc: doc
                .oc_state_for(Some(pdfboss_core::OcEvent::Print))
                .map(Arc::new),
            ..RenderOptions::default()
        };
        let (pix, report) = render_page_reporting(&doc, &page, 1.0, &opts).expect("render");
        assert_eq!(px(&pix, 25, 75), RED, "the print-only layer prints");
        assert_eq!(report.hidden, 0);
    }

    /// An inline image inside a hidden span is a mark like any other.
    // Covers ISO 32000-1 §8.11.3.2.
    #[test]
    fn hidden_span_suppresses_inline_images() {
        let bytes = oc_doc(
            "",
            b"/OC /H BDC q 100 0 0 100 0 0 cm \
              BI /W 1 /H 1 /CS /G /BPC 8 ID \x00 EI Q EMC",
            |_| {},
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 50, 50), WHITE, "the inline image must not draw");
        assert_eq!(report.hidden, 1);
        assert_eq!(drops(&report), vec![]);
    }

    // Covers ISO 32000-1 §8.3.2.2 and §8.5.3.3.1.
    #[test]
    fn red_rect_fills_at_yflipped_device_location() {
        // 612x792 page; user rect [100,300]x[100,250] -> device rows
        // [542,692] after the y-flip.
        let pix = render(doc_with_graphics("1 0 0 rg 100 100 200 150 re f"), 1.0);
        assert_eq!((pix.width, pix.height), (612, 792));
        assert_eq!(px(&pix, 200, 600), RED, "interior");
        assert_eq!(px(&pix, 101, 543), RED, "top-left corner inside");
        assert_eq!(px(&pix, 298, 690), RED, "bottom-right corner inside");
        assert_eq!(px(&pix, 200, 530), WHITE, "above rect (device)");
        assert_eq!(px(&pix, 200, 700), WHITE, "below rect (device)");
        assert_eq!(px(&pix, 95, 600), WHITE, "left of rect");
        assert_eq!(px(&pix, 305, 600), WHITE, "right of rect");
        assert_eq!(
            px(&pix, 200, 100),
            WHITE,
            "user-space y kept would paint here"
        );
    }

    // Covers ISO 32000-1 §8.5.4.
    #[test]
    fn clip_limits_full_page_fill() {
        let content = "20 20 40 40 re W n 0 0 612 792 re f";
        let pix = render(doc_with_graphics(content), 1.0);
        // Clip rect [20,60]^2 user -> device rows [732,772].
        assert_eq!(px(&pix, 40, 750), BLACK, "inside clip");
        assert_eq!(px(&pix, 40, 700), WHITE, "above clip");
        assert_eq!(px(&pix, 70, 750), WHITE, "right of clip");
        assert_eq!(px(&pix, 300, 400), WHITE, "page center untouched");
    }

    // Covers ISO 32000-1 §14.6.3 and §8.5.4.
    #[test]
    fn marked_content_clip_survives_emc_until_graphics_restore() {
        let content = b"20 0 80 100 re W n q \
                        /Figure BMC /Span <<>> BDC 0 0 60 100 re W n EMC EMC \
                        0 50 100 50 re f Q \
                        1 0 0 rg 0 0 100 50 re f";
        let pix = render(small_doc("", content, |_| {}), 1.0);
        assert_eq!(px(&pix, 10, 25), WHITE, "outside the original clip");
        assert_eq!(px(&pix, 40, 25), BLACK, "inside both clips");
        assert_eq!(px(&pix, 80, 25), WHITE, "both EMCs preserve the inner clip");
        assert_eq!(px(&pix, 80, 75), RED, "Q removes the inner clip");
        assert_eq!(px(&pix, 10, 75), WHITE, "Q retains the original clip");
    }

    // Covers ISO 32000-1 §8.3.2.3 and §8.3.2.5.
    #[test]
    fn cm_translate_scale_moves_rect() {
        let content = "1 0 0 rg q 2 0 0 2 50 30 cm 10 10 20 20 re f Q";
        let pix = render(doc_with_graphics(content), 1.0);
        // User rect [10,30]^2 through cm -> [70,110]x[50,90] -> device
        // rows [702,742].
        assert_eq!(px(&pix, 90, 720), RED, "transformed interior");
        assert_eq!(px(&pix, 60, 720), WHITE, "left of transformed rect");
        assert_eq!(px(&pix, 90, 750), WHITE, "below transformed rect");
        assert_eq!(px(&pix, 20, 770), WHITE, "untransformed location clear");
    }

    // Covers ISO 32000-1 §8.3.4, §8.4.1, §8.4.2, §8.4.4 and §8.6.8.
    #[test]
    fn q_restore_resets_color_and_nonfinite_cm_is_skipped() {
        let content = "1 0 0 rg q 0 1 0 rg Q 10 10 20 20 re f";
        let pix = render(doc_with_graphics(content), 1.0);
        assert_eq!(px(&pix, 20, 770), RED, "Q restored the red fill");

        // 1e39 overflows f32 -> non-finite cm must be skipped entirely.
        let content = "1e39 0 0 1e39 0 0 cm 1 0 0 rg 10 10 20 20 re f";
        let pix = render(doc_with_graphics(content), 1.0);
        assert_eq!(px(&pix, 20, 770), RED, "rect painted with identity ctm");
    }

    // Covers ISO 32000-1 §11.2, §11.3.6, §11.3.7.2, §11.6.4.4 and §8.4.5.
    #[test]
    fn extgstate_ca_blends_toward_white() {
        let bytes = small_doc(
            "/ExtGState << /G1 5 0 R >>",
            b"/G1 gs 1 0 0 rg 0 0 100 100 re f",
            |b| {
                b.object(5, "<< /Type /ExtGState /ca 0.5 >>");
            },
        );
        let pix = render(bytes, 1.0);
        let [r, g, b, a] = px(&pix, 50, 50);
        assert_eq!(r, 255);
        assert!((127..=129).contains(&g), "green {g}");
        assert!((127..=129).contains(&b), "blue {b}");
        assert_eq!(a, 255);
    }

    // Covers ISO 32000-1 §8.4.3.2 and §8.5.3.2.
    #[test]
    fn stroke_width_scales_with_ctm() {
        // 4x CTM scale turns a 1pt pen into a ~4px device band; the line
        // at user y=20 lands on device row 792 - 80 = 712.
        let content = "4 0 0 4 0 0 cm 1 w 10 20 m 140 20 l S";
        let pix = render(doc_with_graphics(content), 1.0);
        let dark = (700..725).filter(|&y| px(&pix, 300, y)[0] < 128).count();
        assert!((3..=5).contains(&dark), "band thickness {dark}");

        // Unscaled 1pt pen: ~1px of ink, possibly split across two rows
        // as 50% coverage each.
        let pix = render(doc_with_graphics("1 w 10 80 m 560 80 l S"), 1.0);
        let inked = (700..725).filter(|&y| px(&pix, 300, y)[0] < 200).count();
        assert!((1..=2).contains(&inked), "hairline thickness {inked}");
    }

    // Covers ISO 32000-1 §8.4.3.3 and §8.4.5.
    #[test]
    fn line_caps_follow_j_and_lc() {
        // A 4-unit band from x=20 to x=80 on device row 50; row 48 is the
        // band's top edge, which only a square cap fills past x=20.
        let stroke = |content: &str| {
            render(
                small_doc(
                    "/ExtGState << /G << /LC 2 >> >>",
                    content.as_bytes(),
                    |_| {},
                ),
                1.0,
            )
        };
        let pix = stroke("0 J 4 w 20 50 m 80 50 l S");
        assert_eq!(px(&pix, 18, 50), WHITE, "butt cap stops at the end");
        assert_eq!(px(&pix, 21, 50), BLACK, "band");
        let pix = stroke("1 J 4 w 20 50 m 80 50 l S");
        assert!(
            px(&pix, 18, 50)[0] < 128,
            "round cap extends the centre line"
        );
        assert_ne!(px(&pix, 18, 48), BLACK, "round cap leaves the corner");
        assert_eq!(px(&pix, 16, 50), WHITE);
        let pix = stroke("2 J 4 w 20 50 m 80 50 l S");
        assert_eq!(px(&pix, 18, 48), BLACK, "square cap fills the corner");
        assert_eq!(px(&pix, 81, 51), BLACK, "square cap on the far end");
        assert_eq!(px(&pix, 16, 50), WHITE);
        let pix = stroke("/G gs 4 w 20 50 m 80 50 l S");
        assert_eq!(px(&pix, 18, 48), BLACK, "/LC sets the cap");
    }

    // Covers ISO 32000-1 §8.4.3.4, §8.4.3.5 and §8.4.5.
    #[test]
    fn line_joins_follow_j_lj_m_and_ml() {
        let stroke = |content: &str| {
            render(
                small_doc(
                    "/ExtGState << /Bevel << /LJ 2 >> /Limit << /ML 2 >> >>",
                    content.as_bytes(),
                    |_| {},
                ),
                1.0,
            )
        };
        // An L of width 4 turning at (20, 60): its outer corner, user
        // space x 18..20 and y 60..62, is device pixel (18, 38).
        let l = "4 w 20 20 m 20 60 l 60 60 l S";
        let pix = stroke(&format!("0 j {l}"));
        assert_eq!(px(&pix, 18, 38), BLACK, "miter fills the corner");
        let pix = stroke(&format!("2 j {l}"));
        assert!(px(&pix, 18, 38)[0] > 200, "bevel cuts the corner");
        assert_eq!(px(&pix, 19, 39), BLACK, "bevel fills the notch");
        let pix = stroke(&format!("1 j {l}"));
        assert_ne!(px(&pix, 18, 38), BLACK, "round join leaves the corner");
        let pix = stroke(&format!("/Bevel gs {l}"));
        assert!(px(&pix, 18, 38)[0] > 200, "/LJ sets the join");
        // A V of width 6 meeting at (40, 60) at a miter ratio of ~2.236:
        // the spike covers device pixel (39, 37), a bevel does not.
        let v = "6 w 20 20 m 40 60 l 60 20 l S";
        let pix = stroke(v);
        assert_eq!(px(&pix, 39, 37), BLACK, "default limit 10 keeps the spike");
        let pix = stroke(&format!("2 M {v}"));
        assert_eq!(px(&pix, 39, 37), WHITE, "M 2 cuts it to a bevel");
        let pix = stroke(&format!("2.3 M {v}"));
        assert_eq!(px(&pix, 39, 37), BLACK, "M 2.3 keeps it");
        let pix = stroke(&format!("/Limit gs {v}"));
        assert_eq!(px(&pix, 39, 37), WHITE, "/ML sets the limit");
    }

    // Covers ISO 32000-1 §8.5.3.2.
    #[test]
    fn degenerate_subpaths_paint_a_dot_only_under_round_caps() {
        // Two coincident points, a single-point closed subpath and a
        // zero-size rectangle, each 6 units wide.
        let dots = "20 50 m 20 50 l S 50 50 m h S 80 50 0 0 re S";
        let pix = render(
            small_doc("", format!("1 J 6 w {dots}").as_bytes(), |_| {}),
            1.0,
        );
        assert_eq!(px(&pix, 20, 50), BLACK, "coincident points");
        assert_eq!(px(&pix, 50, 50), BLACK, "closed point");
        assert_eq!(px(&pix, 80, 50), BLACK, "zero-size rectangle");
        for cap in ["0 J", "2 J"] {
            let pix = render(
                small_doc("", format!("{cap} 6 w {dots}").as_bytes(), |_| {}),
                1.0,
            );
            assert_eq!(px(&pix, 20, 50), WHITE, "{cap}");
            assert_eq!(px(&pix, 50, 50), WHITE, "{cap}");
            assert_eq!(px(&pix, 80, 50), WHITE, "{cap}");
        }
        // A single-point open subpath paints nothing, and filling a
        // degenerate subpath paints nothing either.
        let pix = render(
            small_doc("", b"1 J 6 w 20 50 m S 80 50 0 0 re f", |_| {}),
            1.0,
        );
        assert_eq!(px(&pix, 20, 50), WHITE, "open point");
        assert_eq!(px(&pix, 80, 50), WHITE, "filled degenerate rectangle");
    }

    // Covers ISO 32000-1 §8.4.3.6 and §8.5.3.2.
    #[test]
    fn zero_length_dashes_take_the_cap_style() {
        // [0 10] puts a zero-length dash every 10 units from x=10.
        let stroke = |cap: &str| {
            let content = format!("{cap} 4 w [0 10] 0 d 10 50 m 90 50 l S");
            render(small_doc("", content.as_bytes(), |_| {}), 1.0)
        };
        let pix = stroke("1 J");
        assert_eq!(px(&pix, 10, 50), BLACK, "round dot");
        assert_eq!(px(&pix, 20, 50), BLACK, "next round dot");
        assert_eq!(px(&pix, 15, 50), WHITE, "gap");
        assert_ne!(px(&pix, 11, 48), BLACK, "round dot corner");
        let pix = stroke("2 J");
        assert_eq!(px(&pix, 11, 48), BLACK, "square dot corner");
        assert_eq!(px(&pix, 15, 50), WHITE, "gap");
        let pix = stroke("0 J");
        assert_eq!(px(&pix, 10, 50), WHITE, "butt caps paint nothing");
    }

    // Covers ISO 32000-1 §8.4.3.6 and Annex A.2.
    #[test]
    fn dashed_stroke_leaves_gaps() {
        let content = "2 w [6 6] 0 d 10 50 m 90 50 l S";
        let pix = render(small_doc("", content.as_bytes(), |_| {}), 1.0);
        assert_eq!((pix.width, pix.height), (100, 100));
        let mut runs = 0;
        let mut prev_on = false;
        for x in 0..100 {
            let on = px(&pix, x, 50)[0] < 128;
            if on && !prev_on {
                runs += 1;
            }
            prev_on = on;
        }
        assert!(runs >= 4, "expected several dash runs, got {runs}");
    }

    // Covers ISO 32000-1 §8.4.1 and §8.6.6.4.
    #[test]
    fn separation_and_devicen_initial_color_is_full_tint() {
        // ISO 32000-1 8.6.6.4/8.6.6.5: selecting a Separation or DeviceN
        // space with `cs` sets every component to 1.0, so painting before
        // any `scn` must give a full-tint (dark) mark, not white.
        //
        // The tint transform below is what makes "full tint" mean dark:
        // `/C0 [1] /C1 [0]` maps tint 0 to white and tint 1 to black, the
        // usual ink direction. It has to say so explicitly — a transform
        // that defaults to `C0 [0] C1 [1]` legally means the opposite, and
        // this test would then be pinning the transform's direction rather
        // than the initial component value it exists to check.
        for (entry, content) in [
            // Fill: broken initial color paints white-on-white.
            (
                "[/Separation /Spot /DeviceGray 5 0 R]",
                "/T cs 10 10 80 80 re f",
            ),
            (
                "[/DeviceN [/A /B] /DeviceGray 5 0 R]",
                "/T cs 10 10 80 80 re f",
            ),
            // Stroke: a thick line through the page center.
            (
                "[/Separation /Spot /DeviceGray 5 0 R]",
                "/T CS 20 w 10 50 m 90 50 l S",
            ),
        ] {
            let bytes = small_doc("/ColorSpace << /T 6 0 R >>", content.as_bytes(), |b| {
                b.object(
                    5,
                    "<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>",
                );
                b.object(6, entry);
            });
            let pix = render(bytes, 1.0);
            assert_eq!(px(&pix, 50, 50), BLACK, "{entry} via `{content}`");
        }
        // An explicit `0 scn` still overrides the initial color to white.
        let bytes = small_doc(
            "/ColorSpace << /T 6 0 R >>",
            b"/T cs 0 scn 10 10 80 80 re f",
            |b| {
                b.object(
                    5,
                    "<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>",
                );
                b.object(6, "[/Separation /Spot /DeviceGray 5 0 R]");
            },
        );
        assert_eq!(px(&render(bytes, 1.0), 50, 50), WHITE, "0 scn wins");
    }

    // Covers ISO 32000-1 §7.10.3 and §8.6.6.4.
    #[test]
    fn separation_tint_transform_decides_the_color() {
        // A spot colour is whatever its tint transform says, which is not
        // always dark: print-origin files fill page backgrounds with a
        // separation whose transform maps full tint to a pale ink. Painting
        // such a fill as gray `1 - tint` turns the page black.
        let bytes = small_doc(
            "/ColorSpace << /T 6 0 R >>",
            b"/T cs 1 scn 0 0 100 100 re f",
            |b| {
                // tint 1 -> CMYK 0.02 0.012 0.129 0, a pale cream.
                b.object(
                    5,
                    "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0]                      /C1 [0.02 0.012 0.129 0] /N 1 >>",
                );
                b.object(6, "[/Separation /PaleSpot /DeviceCMYK 5 0 R]");
            },
        );
        let [r, g, b_, _] = px(&render(bytes, 1.0), 50, 50);
        assert!(
            r > 240 && g > 240 && b_ > 210 && b_ < 240,
            "expected the transform's pale cream, got {:?}",
            [r, g, b_],
        );
    }

    /// A two-sample gray image, black then white, drawn 80 units wide from
    /// x=10: the sample centres land on device columns 30 and 70, so column
    /// 50 is exactly between them. Without `/Interpolate` it takes the
    /// nearer sample; with it, the blend.
    // Covers ISO 32000-1 §8.9.5.3.
    #[test]
    fn interpolate_blends_a_magnified_image() {
        let page = |interpolate: &str| {
            let dict = format!(
                "/Type /XObject /Subtype /Image /Width 2 /Height 1 \
                 /ColorSpace /DeviceGray /BitsPerComponent 8 {interpolate}"
            );
            small_doc(
                "/XObject << /Im1 5 0 R >>",
                b"q 80 0 0 20 10 40 cm /Im1 Do Q",
                |b| {
                    b.stream(5, &dict, &[0x00, 0xFF]);
                },
            )
        };
        let pix = render(page(""), 1.0);
        assert_eq!(px(&pix, 49, 50), BLACK, "nearest: the black sample");
        assert_eq!(px(&pix, 50, 50), WHITE, "nearest: the white sample");
        let pix = render(page("/Interpolate true"), 1.0);
        let mid = px(&pix, 50, 50)[0];
        assert!(
            (115..=145).contains(&mid),
            "blend between the samples: {mid}"
        );
        assert_eq!(px(&pix, 12, 50), BLACK, "the black sample's own centre");
        assert_eq!(px(&pix, 88, 50), WHITE, "the white sample's own centre");
        // The inline abbreviation /I asks for the same.
        let mut content = b"q 80 0 0 20 10 40 cm BI /W 2 /H 1 /CS /G /BPC 8 /I true ID ".to_vec();
        content.extend_from_slice(&[0x00, 0xFF]);
        content.extend_from_slice(b" EI Q");
        let pix = render(small_doc("", &content, |_| {}), 1.0);
        let mid = px(&pix, 50, 50)[0];
        assert!((115..=145).contains(&mid), "inline /I blends too: {mid}");
    }

    /// An image whose samples were pre-blended with a white `/Matte` at
    /// half coverage is stored as (255, 128, 128); over a black page it must
    /// paint half red, (128, 0, 0), and the matte is no approximation to
    /// report.
    // Covers ISO 32000-1 §11.6.5.3.
    #[test]
    fn matte_samples_are_unblended_before_painting() {
        let (pix, report) = render_reporting(small_doc(
            "/XObject << /Im 5 0 R >>",
            b"0 g 0 0 100 100 re f q 100 0 0 100 0 0 cm /Im Do Q",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Image /Width 1 /Height 1 \
                     /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R",
                    &[255, 128, 128],
                );
                b.stream(
                    6,
                    "/Type /XObject /Subtype /Image /Width 1 /Height 1 \
                     /ColorSpace /DeviceGray /BitsPerComponent 8 /Matte [1 1 1]",
                    &[128],
                );
            },
        ));
        assert_eq!(drops(&report), vec![], "a matte is honoured, not reported");
        let [r, g, b, _] = px(&pix, 50, 50);
        assert!((126..=130).contains(&r), "half red: {r}");
        assert!(g <= 2 && b <= 2, "no matte white left over: ({g}, {b})");
    }

    /// A `/DefaultGray` stands in for DeviceGray wherever a device gray is
    /// selected: here a Separation whose transform maps tint 0 to red and
    /// tint 1 to blue, so `0 g` paints red instead of black.
    // Covers ISO 32000-1 §8.6.5.6.
    #[test]
    fn default_colour_spaces_remap_device_colours() {
        const BLUE: [u8; 4] = [0, 0, 255, 255];
        let page = |content: &[u8]| {
            render(
                small_doc(
                    "/ColorSpace << /DefaultGray [/Separation /Spot /DeviceRGB 6 0 R] >> \
                     /XObject << /Im 8 0 R /Fx 9 0 R >>",
                    content,
                    |b| {
                        b.object(
                            6,
                            "<< /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >>",
                        );
                        b.stream(
                            8,
                            "/Type /XObject /Subtype /Image /Width 1 /Height 1 \
                             /ColorSpace /DeviceGray /BitsPerComponent 8",
                            &[0x00],
                        );
                        b.stream(
                            9,
                            "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << >>",
                            b"0 g 0 0 50 50 re f",
                        );
                    },
                ),
                1.0,
            )
        };
        let pix = page(b"0 g 0 0 50 50 re f 1 g 50 0 50 50 re f 0 G 4 w 25 75 m 75 75 l S");
        assert_eq!(px(&pix, 25, 75), RED, "0 g takes the default");
        assert_eq!(px(&pix, 75, 75), BLUE, "1 g takes the default");
        assert_eq!(px(&pix, 50, 25), RED, "0 G strokes in the default");
        let pix = page(b"/DeviceGray cs 0 sc 0 0 100 100 re f");
        assert_eq!(px(&pix, 50, 50), RED, "cs /DeviceGray takes the default");
        // The initial colour is the device space's, black, passed through:
        // tint 0, not the Separation's own initial tint 1.
        let pix = page(b"/DeviceGray cs 0 0 100 100 re f");
        assert_eq!(px(&pix, 50, 50), RED, "the initial colour passes through");
        let pix = page(b"q 100 0 0 100 0 0 cm /Im Do Q");
        assert_eq!(
            px(&pix, 50, 50),
            RED,
            "an image's DeviceGray takes the default"
        );
        let mut inline = b"q 100 0 0 100 0 0 cm BI /W 1 /H 1 /CS /G /BPC 8 ID ".to_vec();
        inline.push(0x00);
        inline.extend_from_slice(b" EI Q");
        let pix = page(&inline);
        assert_eq!(
            px(&pix, 50, 50),
            RED,
            "an inline image's /G takes the default"
        );
        let pix = page(b"/Fx Do");
        assert_eq!(
            px(&pix, 25, 75),
            RED,
            "a form without its own default inherits the page's"
        );
        let pix = page(b"0 0 0 rg 0 0 100 100 re f");
        assert_eq!(px(&pix, 50, 50), BLACK, "no DefaultRGB, so rg is untouched");
    }

    /// A default must have the device space's component count and may not
    /// be Indexed or Lab; anything else is ignored.
    // Covers ISO 32000-1 §8.6.5.6.
    #[test]
    fn an_unsuitable_default_colour_space_is_ignored() {
        let pix = render(
            small_doc(
                "/ColorSpace << /DefaultGray /DeviceRGB /DefaultRGB [/Indexed /DeviceRGB 0 <ff0000>] >>",
                b"0 g 0 0 50 100 re f 1 1 1 rg 50 0 50 100 re f",
                |_| {},
            ),
            1.0,
        );
        assert_eq!(
            px(&pix, 25, 50),
            BLACK,
            "a three-component DefaultGray is ignored"
        );
        assert_eq!(px(&pix, 75, 50), WHITE, "an Indexed DefaultRGB is ignored");
    }

    // Covers ISO 32000-1 §8.6.6.4.
    #[test]
    fn separation_image_samples_go_through_the_tint_transform() {
        // An image in a Separation space reaches the transform through the
        // reader's per-value table — one entry per distinct sample, not one
        // evaluation per pixel — so this also pins that path.
        let bytes = small_doc(
            "/XObject << /Im1 5 0 R >> /ColorSpace << /T 7 0 R >>",
            b"q 100 0 0 100 0 0 cm /Im1 Do Q",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Image /Width 2 /Height 1 \
                     /ColorSpace 7 0 R /BitsPerComponent 8",
                    // Tint 0 (no ink) then tint 1 (full ink).
                    &[0x00, 0xFF],
                );
                b.object(
                    6,
                    "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] \
                     /C1 [0 0 0 1] /N 1 >>",
                );
                b.object(7, "[/Separation /Spot /DeviceCMYK 6 0 R]");
            },
        );
        let pix = render(bytes, 1.0);
        assert_eq!(px(&pix, 25, 50), WHITE, "tint 0 is no ink");
        assert_eq!(px(&pix, 75, 50), BLACK, "tint 1 is full ink");
    }

    #[test]
    fn separation_without_an_evaluable_transform_keeps_the_ink_approximation() {
        // A transform that fails to load (unbalanced braces); full tint has
        // to stay dark rather than falling back to white.
        let bytes = small_doc(
            "/ColorSpace << /T 6 0 R >>",
            b"/T cs 1 scn 0 0 100 100 re f",
            |b| {
                b.stream(
                    5,
                    "<< /FunctionType 4 /Domain [0 1] /Range [0 1] >>",
                    b"{ 1 exch sub",
                );
                b.object(6, "[/Separation /Spot /DeviceGray 5 0 R]");
            },
        );
        assert_eq!(px(&render(bytes, 1.0), 50, 50), BLACK);
    }

    #[test]
    fn separation_with_a_calculator_transform_evaluates_it() {
        // Tint t paints gray 1-t through the calculator, so full tint is
        // black and the transform, not the ink approximation, decides.
        let bytes = small_doc(
            "/ColorSpace << /T 6 0 R >>",
            b"/T cs 0.25 scn 0 0 100 100 re f",
            |b| {
                b.stream(
                    5,
                    "<< /FunctionType 4 /Domain [0 1] /Range [0 1] >>",
                    b"{ 1 exch sub }",
                );
                b.object(6, "[/Separation /Spot /DeviceGray 5 0 R]");
            },
        );
        let gray = px(&render(bytes, 1.0), 50, 50);
        assert_eq!(gray, [191, 191, 191, 255]);
    }

    // Covers ISO 32000-1 §8.6.6.4: the special colorant None never marks the
    // page, whatever the alternate space and tint transform would paint.
    #[test]
    fn separation_none_never_marks_the_page() {
        // The transform maps every tint to black, so any leak shows on the
        // white page.
        const TRANSFORM: &str = "<< /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [0] /N 1 >>";
        for content in [
            "/N cs 1 scn 10 10 80 80 re f",
            "/N CS 1 SCN 20 w 10 50 m 90 50 l S",
            // A stencil mask paints the fill colour.
            "/N cs 1 scn q 100 0 0 100 0 0 cm /Mask Do Q",
            // An image whose own colour space is the None separation.
            "q 100 0 0 100 0 0 cm /Im Do Q",
            // A shading in the None separation.
            "/Sh sh",
        ] {
            let bytes = small_doc(
                "/ColorSpace << /N 6 0 R >> /XObject << /Mask 7 0 R /Im 8 0 R >> \
                 /Shading << /Sh 9 0 R >>",
                content.as_bytes(),
                |b| {
                    b.object(5, TRANSFORM);
                    b.object(6, "[/Separation /None /DeviceGray 5 0 R]");
                    b.stream(
                        7,
                        "/Type /XObject /Subtype /Image /Width 1 /Height 1 \
                         /ImageMask true /BitsPerComponent 1",
                        &[0x00],
                    );
                    b.stream(
                        8,
                        "/Type /XObject /Subtype /Image /Width 1 /Height 1 \
                         /ColorSpace 6 0 R /BitsPerComponent 8",
                        &[0xFF],
                    );
                    b.object(
                        9,
                        "<< /ShadingType 2 /ColorSpace 6 0 R /Coords [0 0 100 0] \
                         /Extend [true true] /Function 5 0 R >>",
                    );
                },
            );
            assert_eq!(px(&render(bytes, 1.0), 50, 50), WHITE, "`{content}`");
        }
    }

    // Covers ISO 32000-1 §8.6.6.4: the special colorant All puts the tint on
    // every colorant at once and ignores the alternate space and the tint
    // transform.
    #[test]
    fn separation_all_paints_the_tint_on_every_colorant() {
        // The transform maps every tint to white; All must not consult it.
        let doc = |content: &[u8]| {
            small_doc("/ColorSpace << /A 6 0 R >>", content, |b| {
                b.object(
                    5,
                    "<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [1] /N 1 >>",
                );
                b.object(6, "[/Separation /All /DeviceGray 5 0 R]");
            })
        };
        assert_eq!(
            px(&render(doc(b"/A cs 1 scn 0 0 100 100 re f"), 1.0), 50, 50),
            BLACK,
            "full tint is black on every plate"
        );
        assert_eq!(
            px(&render(doc(b"/A cs 0.5 scn 0 0 100 100 re f"), 1.0), 50, 50),
            [128, 128, 128, 255],
            "half tint is mid gray"
        );
        assert_eq!(
            px(&render(doc(b"/A cs 0 0 100 100 re f"), 1.0), 50, 50),
            BLACK,
            "the initial tint is 1.0"
        );
    }

    // Covers ISO 32000-1 §8.6.6.5.
    #[test]
    fn devicen_paints_through_its_tint_transform() {
        // Two tints map straight to red and green; blue stays 0.
        let bytes = small_doc(
            "/ColorSpace << /T 6 0 R >>",
            b"/T cs 0.2 0.6 scn 0 0 100 100 re f",
            |b| {
                b.stream(
                    5,
                    "<< /FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1] >>",
                    b"{ 0 }",
                );
                b.object(6, "[/DeviceN [/A /B] /DeviceRGB 5 0 R]");
            },
        );
        assert_eq!(px(&render(bytes, 1.0), 50, 50), [51, 153, 0, 255]);
    }

    // Covers ISO 32000-1 §8.10.2, §8.3.2.4 and §8.8.1.
    #[test]
    fn form_xobject_matrix_paints_displaced() {
        let bytes = small_doc("/XObject << /Fm1 5 0 R >>", b"/Fm1 Do", |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 50 50] \
                     /Matrix [1 0 0 1 20 30]",
                b"1 0 0 rg 0 0 50 50 re f",
            );
        });
        let pix = render(bytes, 1.0);
        // Form square [0,50]^2 shifted to [20,70]x[30,80] user -> device
        // rows [20,70].
        assert_eq!(px(&pix, 40, 50), RED, "displaced interior");
        assert_eq!(px(&pix, 10, 50), WHITE, "left of form");
        assert_eq!(px(&pix, 40, 80), WHITE, "below form");
        assert_eq!(px(&pix, 40, 10), WHITE, "above form");
    }

    // Covers ISO 32000-1 §8.10.2.
    #[test]
    fn form_bbox_clips_its_content() {
        let bytes = small_doc("/XObject << /Fm1 5 0 R >>", b"/Fm1 Do", |b| {
            // Content paints [0,80]^2 but the BBox stops it at 40.
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 40 40]",
                b"1 0 0 rg 0 0 80 80 re f",
            );
        });
        let pix = render(bytes, 1.0);
        assert_eq!(px(&pix, 20, 80), RED, "inside bbox (device)");
        assert_eq!(px(&pix, 60, 40), WHITE, "outside bbox");
    }

    // Covers ISO 32000-1 §8.9.4, §8.9.7 and Annex A.2.
    #[test]
    fn inline_image_blits_quadrant_colors() {
        // 2x2 RGB hex image over the unit square [25,75]^2 (user): row 0
        // (red, green) lands on top in device space, row 1 (blue, white)
        // below.
        let content = "q 50 0 0 50 25 25 cm \
                       BI /W 2 /H 2 /CS /RGB /BPC 8 /F /AHx ID \
                       ff0000 00ff00 0000ff ffffff> EI Q";
        let pix = render(small_doc("", content.as_bytes(), |_| {}), 1.0);
        assert_eq!(px(&pix, 35, 35), RED, "top-left quadrant");
        assert_eq!(px(&pix, 65, 35), [0, 255, 0, 255], "top-right quadrant");
        assert_eq!(px(&pix, 35, 65), [0, 0, 255, 255], "bottom-left quadrant");
        assert_eq!(px(&pix, 65, 65), WHITE, "bottom-right quadrant");
        assert_eq!(px(&pix, 10, 50), WHITE, "outside image");
    }

    // Covers ISO 32000-1 §8.9.6.2.
    #[test]
    fn image_mask_stencils_fill_color() {
        // Rows: 0b01 (paint, skip) / 0b10 (skip, paint).
        let bytes = small_doc(
            "/XObject << /Im1 5 0 R >>",
            b"0 0 1 rg q 100 0 0 100 0 0 cm /Im1 Do Q",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Image /Width 2 /Height 2 \
                     /ImageMask true /BitsPerComponent 1",
                    &[0x40, 0x80],
                );
            },
        );
        let pix = render(bytes, 1.0);
        let blue = [0, 0, 255, 255];
        assert_eq!(px(&pix, 25, 25), blue, "row 0 sample 0 painted");
        assert_eq!(px(&pix, 75, 25), WHITE, "row 0 sample 1 clear");
        assert_eq!(px(&pix, 25, 75), WHITE, "row 1 sample 0 clear");
        assert_eq!(px(&pix, 75, 75), blue, "row 1 sample 1 painted");
    }

    // Covers ISO 32000-1 §8.9.5.2 and §8.9.6.2.
    #[test]
    fn image_mask_decode_inverts_stencil() {
        let bytes = small_doc(
            "/XObject << /Im1 5 0 R >>",
            b"0 0 1 rg q 100 0 0 100 0 0 cm /Im1 Do Q",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Image /Width 2 /Height 2 \
                     /ImageMask true /BitsPerComponent 1 /Decode [1 0]",
                    &[0x40, 0x80],
                );
            },
        );
        let pix = render(bytes, 1.0);
        let blue = [0, 0, 255, 255];
        assert_eq!(px(&pix, 25, 25), WHITE, "inverted: row 0 sample 0 clear");
        assert_eq!(px(&pix, 75, 25), blue, "inverted: row 0 sample 1 painted");
        assert_eq!(px(&pix, 25, 75), blue, "inverted: row 1 sample 0 painted");
        assert_eq!(px(&pix, 75, 75), WHITE, "inverted: row 1 sample 1 clear");
    }

    /// Wraps `raw` in a zlib stream (RFC 1950) carrying a single stored
    /// (uncompressed) deflate block (RFC 1951 §3.2.4) — genuine
    /// `/FlateDecode` input without a compressor in this crate.
    fn zlib_stored(raw: &[u8]) -> Vec<u8> {
        // CMF 0x78 (deflate, 32K window) with FLG 0x01: no preset dictionary
        // and (0x78 << 8) | 0x01 is the multiple of 31 the header check wants.
        let mut out = vec![0x78, 0x01];
        let len = raw.len() as u16;
        out.push(0x01); // BFINAL = 1, BTYPE = 00 (stored)
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(raw);
        // Adler-32 of the uncompressed data, big-endian.
        let (mut low, mut high) = (1u32, 0u32);
        for &byte in raw {
            low = (low + u32::from(byte)) % 65521;
            high = (high + low) % 65521;
        }
        out.extend_from_slice(&((high << 16) | low).to_be_bytes());
        out
    }

    /// A one-page document whose only content is an 8x8 one-bit gray image
    /// XObject carrying `/Filter /<filter>`. `FlateDecode` gets genuinely
    /// encoded samples; any other name gets bytes that filter never reads.
    fn doc_with_image_filter(filter: &str) -> Vec<u8> {
        let samples = [0b1010_1010u8; 8];
        let data = if filter == "FlateDecode" {
            zlib_stored(&samples)
        } else {
            samples.to_vec()
        };
        small_doc(
            "/XObject << /Im0 5 0 R >>",
            b"q 100 0 0 100 0 0 cm /Im0 Do Q",
            |b| {
                b.stream(
                    5,
                    &format!(
                        "/Type /XObject /Subtype /Image /Width 8 /Height 8 \
                         /BitsPerComponent 1 /ColorSpace /DeviceGray /Filter /{filter}"
                    ),
                    &data,
                );
            },
        )
    }

    /// Renders page 0 of `bytes` with the default options, returning the
    /// pixmap and the report of everything the render had to drop.
    fn render_reporting(bytes: Vec<u8>) -> (Pixmap, RenderReport) {
        let doc = Document::load(bytes).expect("load");
        let page = doc.page(0).expect("page 0");
        render_page_reporting(&doc, &page, 1.0, &RenderOptions::default())
            .expect("render succeeds despite any dropped content")
    }

    /// The report's entries as `(kind, reason, count)` triples, the shape
    /// most of these assertions want to compare against.
    fn drops(report: &RenderReport) -> Vec<(SkippedKind, SkipReason, u64)> {
        report
            .skipped
            .iter()
            .map(|item| (item.kind, item.reason.clone(), item.count))
            .collect()
    }

    /// A one-page 200x200 document showing `content` with `/F0`, a simple
    /// `/Type1` font over the embedded box-glyph program. Only code 128 maps
    /// to a glyph (via `/Differences`); every other code resolves to gid 0.
    fn doc_with_type1_box_font(content: &[u8]) -> Vec<u8> {
        let mut b = PdfBuilder::new().version(1, 5);
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", content);
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /TheBoxFont \
             /FontDescriptor 6 0 R \
             /Encoding << /Differences [128 /theboxglyphname] >> >>",
        );
        b.object(
            6,
            "<< /Type /FontDescriptor /FontName /TheBoxFont /Flags 4 /FontFile 7 0 R >>",
        );
        b.stream(7, "", &build_type1_box_fixture("theboxglyphname"));
        b.build(1)
    }

    #[test]
    fn code_without_a_glyph_in_a_loaded_font_is_reported() {
        // Code 65 maps to no glyph in the box font: the show operator
        // advances but paints nothing, and the report must say so, naming
        // both the code and the font so the warning is actionable.
        let (_, report) = render_reporting(doc_with_type1_box_font(
            b"BT /F0 100 Tf 20 50 Td <41> Tj ET",
        ));
        assert_eq!(
            drops(&report),
            vec![(
                SkippedKind::Glyph,
                SkipReason::NoGlyph {
                    code: 65,
                    font: "TheBoxFont".to_string(),
                },
                1
            )]
        );
        assert_eq!(
            report.warnings(),
            vec!["1 glyph skipped: no glyph for code 65 in /TheBoxFont"]
        );
    }

    #[test]
    fn repeated_unmappable_code_is_one_entry_with_the_count() {
        // The same unmappable code three times must merge into one entry
        // counted 3, not three lines.
        let (_, report) = render_reporting(doc_with_type1_box_font(
            b"BT /F0 100 Tf 20 50 Td <414141> Tj ET",
        ));
        assert_eq!(
            drops(&report),
            vec![(
                SkippedKind::Glyph,
                SkipReason::NoGlyph {
                    code: 65,
                    font: "TheBoxFont".to_string(),
                },
                3
            )]
        );
        assert_eq!(
            report.warnings(),
            vec!["3 glyphs skipped: no glyph for code 65 in /TheBoxFont"]
        );
    }

    #[test]
    fn drawn_glyph_and_single_byte_space_report_nothing() {
        // Code 128 paints the box glyph; the single-byte space (code 32)
        // maps to no glyph but would paint nothing even if the font mapped
        // it, so a warning there would be pure noise.
        let (pix, report) = render_reporting(doc_with_type1_box_font(
            b"BT /F0 100 Tf 20 50 Td <8020> Tj ET",
        ));
        // (55,115) is the known interior point of the box glyph shown at
        // 100pt from origin (20,50) on a 200x200 page.
        let interior = ((115 * pix.width + 55) * 4) as usize;
        assert!(pix.data[interior] < 128, "the mapped box glyph must paint");
        assert!(
            report.is_empty(),
            "a drawn glyph and a bare space are clean: {:?}",
            report.warnings()
        );
    }

    #[test]
    fn unsupported_image_filter_is_reported() {
        // The page's only content is `/Im0 Do`, where Im0 carries a filter
        // the core does not implement. The page must still render (lenient),
        // but the drop must be reported.
        let (pix, report) = render_reporting(doc_with_image_filter("NotAFilterDecode"));

        assert!(pix.width > 0 && pix.height > 0, "page still rasterizes");
        assert_eq!(
            drops(&report),
            vec![(
                SkippedKind::Image,
                SkipReason::UnsupportedFilter("NotAFilterDecode".to_string()),
                1,
            )],
        );
        assert!(!report.is_empty());
        assert_eq!(report.summary().as_deref(), Some("1 image skipped"));
        assert_eq!(
            report.warnings(),
            vec!["1 image skipped: unsupported filter /NotAFilterDecode".to_string()],
        );
    }

    #[test]
    fn clean_page_reports_nothing() {
        let (pix, report) = render_reporting(doc_with_image_filter("FlateDecode"));
        // The 0b10101010 rows alternate white/black across the 8 columns the
        // image stretches over the 100pt page -- proof the image really
        // painted, so the empty report is not vacuous.
        assert_eq!(px(&pix, 6, 50), WHITE, "column 0 sample is white");
        assert_eq!(px(&pix, 18, 50), BLACK, "column 1 sample is black");
        assert!(report.is_empty(), "a decodable image reports no skips");
        assert_eq!(report.summary(), None);
        assert!(report.warnings().is_empty());
    }

    // Covers ISO 32000-1 §8.9.7.
    #[test]
    fn unsupported_inline_image_filter_is_reported() {
        let content = "q 100 0 0 100 0 0 cm BI /W 8 /H 8 /BPC 1 /CS /G \
                       /F /NotAFilterDecode ID 01234567 EI Q";
        let (_, report) = render_reporting(small_doc("", content.as_bytes(), |_| {}));
        assert_eq!(
            drops(&report),
            vec![(
                SkippedKind::Image,
                SkipReason::UnsupportedFilter("NotAFilterDecode".to_string()),
                1,
            )],
        );
    }

    #[test]
    fn image_that_decodes_but_cannot_be_interpreted_is_reported() {
        // Filters apply cleanly (there are none); `/Width 0` makes the
        // samples uninterpretable as an image.
        let bytes = small_doc(
            "/XObject << /Im0 5 0 R >>",
            b"q 100 0 0 100 0 0 cm /Im0 Do Q",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Image /Width 0 /Height 8 \
                     /BitsPerComponent 1 /ColorSpace /DeviceGray",
                    &[0; 8],
                );
            },
        );
        let (_, report) = render_reporting(bytes);
        assert_eq!(
            drops(&report),
            vec![(SkippedKind::Image, SkipReason::Undecodable, 1)],
        );
        assert_eq!(report.summary().as_deref(), Some("1 image skipped"));
    }

    #[test]
    fn a_repeated_drop_costs_one_entry_and_counts_up() {
        // Two draws of the same broken image are one entry with count 2 --
        // the property that keeps a page drawing a million of them from
        // growing the report a million times over.
        let content = "q 100 0 0 100 0 0 cm /Im0 Do /Im0 Do Q";
        let bytes = small_doc("/XObject << /Im0 5 0 R >>", content.as_bytes(), |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Image /Width 8 /Height 8 \
                 /BitsPerComponent 1 /ColorSpace /DeviceGray /Filter /NotAFilterDecode",
                &[0; 8],
            );
        });
        let (_, report) = render_reporting(bytes);
        assert_eq!(report.skipped.len(), 1, "one entry, not one per draw");
        assert_eq!(report.skipped[0].count, 2);
        assert_eq!(report.summary().as_deref(), Some("2 images skipped"));
    }

    #[test]
    fn nested_forms_repeating_a_broken_image_keep_the_report_small() {
        // Four levels of forms with a fanout of ten each draw the same
        // undecodable image, so `/Im0 Do` runs 10,000 times from a document
        // of a few hundred bytes. The report must stay one entry: an entry
        // per draw would let a page amplify a caller's memory use by the
        // fanout, on the plain `render_page` path that throws the report
        // away.
        const LEVELS: u32 = 4;
        const FANOUT: u32 = 10;
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] \
             /Resources << /XObject << /F0 10 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"/F0 Do");
        b.stream(
            5,
            "/Type /XObject /Subtype /Image /Width 8 /Height 8 \
             /BitsPerComponent 1 /ColorSpace /DeviceGray /Filter /NotAFilterDecode",
            &[0; 8],
        );
        for level in 0..LEVELS {
            let (child, child_obj) = if level + 1 < LEVELS {
                (format!("F{}", level + 1), 11 + level)
            } else {
                ("Im0".to_string(), 5)
            };
            let content = format!("/{child} Do ").repeat(FANOUT as usize);
            b.stream(
                10 + level,
                &format!(
                    "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
                     /Resources << /XObject << /{child} {child_obj} 0 R >> >>"
                ),
                content.as_bytes(),
            );
        }
        let (_, report) = render_reporting(b.build(1));
        assert_eq!(report.skipped.len(), 1, "one entry for 10,000 draws");
        assert_eq!(report.skipped[0].count, u64::from(FANOUT.pow(LEVELS)));
        assert_eq!(report.unlisted, 0);
    }

    #[test]
    fn distinct_drops_stop_at_the_report_cap() {
        // 70 inline images, each naming a different unsupported filter, so
        // every drop is a distinct entry. The list stops at 64 and the rest
        // are counted -- an unbounded `Vec` would have taken all 70.
        let mut content = String::new();
        for i in 0..70 {
            content.push_str(&format!(
                "BI /W 8 /H 8 /BPC 1 /CS /G /F /Bogus{i}Decode ID 01234567 EI\n"
            ));
        }
        let (_, report) = render_reporting(small_doc("", content.as_bytes(), |_| {}));
        assert_eq!(report.skipped.len(), 64, "entry list is capped");
        assert_eq!(report.unlisted, 6, "the rest are counted, not described");
        assert!(report
            .warnings()
            .last()
            .expect("a warning per entry plus the overflow line")
            .starts_with("6 further drops"));
    }

    #[test]
    fn undecodable_page_contents_are_reported() {
        // The page's own `/Contents` names a filter the core cannot run:
        // the page renders blank, which must not look like a clean render.
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>",
        );
        b.stream(4, "/Filter /NotAFilterDecode", b"0 0 100 100 re f");
        let (pix, report) = render_reporting(b.build(1));
        assert_eq!(px(&pix, 50, 50), WHITE, "nothing painted");
        assert_eq!(
            drops(&report),
            vec![(
                SkippedKind::PageContents,
                SkipReason::UnsupportedFilter("NotAFilterDecode".to_string()),
                1,
            )],
        );
        assert_eq!(
            report.summary().as_deref(),
            Some("1 content stream skipped")
        );
    }

    #[test]
    fn undecodable_form_xobject_is_reported() {
        // The form's content -- and everything it would have drawn -- is
        // dropped whole, one level below where an image drop is caught.
        let bytes = small_doc("/XObject << /Fm0 5 0 R >>", b"/Fm0 Do", |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Filter /NotAFilterDecode",
                b"0 0 100 100 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 50, 50), WHITE, "the form painted nothing");
        assert_eq!(
            drops(&report),
            vec![(
                SkippedKind::Form,
                SkipReason::UnsupportedFilter("NotAFilterDecode".to_string()),
                1,
            )],
        );
    }

    #[test]
    fn jpx_labelled_page_contents_are_refused_not_parsed() {
        // The filter chain passes JPXDecode bytes through still encoded for
        // the IMAGE layer (ISO 32000-1 7.4.9); a page /Contents stream so
        // labelled must be refused, never handed to the content parser.
        // The stream below is deliberately valid operator syntax, so a
        // renderer that parses the passthrough WOULD paint the page red:
        // white pixels are the proof the bytes were refused, not chewed.
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>",
        );
        b.stream(4, "/Filter /JPXDecode", b"1 0 0 rg 0 0 100 100 re f");
        let (pix, report) = render_reporting(b.build(1));
        assert_eq!(px(&pix, 50, 50), WHITE, "nothing painted");
        assert_eq!(
            drops(&report),
            vec![(
                SkippedKind::PageContents,
                SkipReason::UnsupportedFilter("JPXDecode".to_string()),
                1,
            )],
        );
    }

    #[test]
    fn dct_labelled_form_content_is_refused_not_parsed() {
        // The same wart with the other passthrough codec, one level down: a
        // form XObject whose trailing filter is DCTDecode holds raw JPEG
        // bytes no content parser may read.
        let bytes = small_doc("/XObject << /Fm0 5 0 R >>", b"/Fm0 Do", |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Filter /DCTDecode",
                b"1 0 0 rg 0 0 100 100 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 50, 50), WHITE, "the form painted nothing");
        assert_eq!(
            drops(&report),
            vec![(
                SkippedKind::Form,
                SkipReason::UnsupportedFilter("DCTDecode".to_string()),
                1,
            )],
        );
    }

    #[test]
    fn jpx_labelled_charproc_is_skipped_not_parsed() {
        // A Type3 CharProc is the third content consumer. Its failures are
        // silent by contract (the glyph advances unpainted, like every other
        // CharProc fetch failure), so the proof is pixels alone: the box the
        // ops would paint stays white.
        let mut b = PdfBuilder::new().version(1, 5);
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F0 100 Tf 20 50 Td <41> Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
             /FontMatrix [0.001 0 0 0.001 0 0] \
             /Encoding << /Differences [65 /boxglyph] >> \
             /CharProcs << /boxglyph 6 0 R >> /FirstChar 65 /Widths [1000] >>",
        );
        b.stream(6, "/Filter /JPXDecode", b"1000 0 d0 100 0 500 700 re f");
        let (pix, _) = render_reporting(b.build(1));
        assert!(
            !dark_at(&pix, 55, 115),
            "the CharProc bytes must not be parsed as content"
        );
    }

    /// `/Subtype` may be indirect like any dictionary value (ISO 32000-1
    /// 7.3.8.1). The XObject dispatch resolves it: a form declared through
    /// a reference paints, rather than being skipped as an unsupported
    /// XObject with its whole content subtree.
    // Covers ISO 32000-1 §8.8.1.
    #[test]
    fn a_form_whose_subtype_is_indirect_still_paints() {
        let bytes = small_doc("/XObject << /Fm0 5 0 R >>", b"/Fm0 Do", |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype 6 0 R /BBox [0 0 100 100]",
                b"1 0 0 rg 0 0 100 100 re f",
            );
            b.object(6, "/Form");
        });
        let (pix, report) = render_reporting(bytes);
        assert_ne!(px(&pix, 50, 50), WHITE, "the form painted");
        assert!(drops(&report).is_empty(), "nothing to report");
    }

    // Covers ISO 32000-1 §8.8.1.
    #[test]
    fn unresolvable_and_untyped_xobjects_are_reported() {
        // `/Im0` is not in the resource dictionary at all; `/X1` is a stream
        // with no `/Subtype`, so nothing knows how to draw it.
        let bytes = small_doc("/XObject << /X1 5 0 R >>", b"/Im0 Do /X1 Do", |b| {
            b.stream(5, "/Width 8 /Height 8", &[0; 8]);
        });
        let (_, report) = render_reporting(bytes);
        assert_eq!(
            drops(&report),
            vec![
                (SkippedKind::XObject, SkipReason::Missing, 1),
                (SkippedKind::XObject, SkipReason::Unsupported, 1),
            ],
        );
    }

    #[test]
    fn a_garbage_jpx_stream_is_reported_instead_of_painted_as_noise() {
        // The filter chain passes JPXDecode through for the image layer to
        // decode (ISO 32000-1 7.4.9). The 0x42 bytes below are no JPEG 2000
        // file, so the decode fails; were they painted as gray samples the
        // render would claim success, so the drop must carry the decoder's
        // reason instead.
        let bytes = small_doc(
            "/XObject << /Im0 5 0 R >>",
            b"q 100 0 0 100 0 0 cm /Im0 Do Q",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Image /Width 8 /Height 8 \
                     /BitsPerComponent 8 /ColorSpace /DeviceRGB /Filter /JPXDecode",
                    &[0x42; 192],
                );
            },
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 50, 50), WHITE, "no noise painted");
        assert_eq!(report.skipped.len(), 1);
        let drop = &report.skipped[0];
        assert_eq!((drop.kind, drop.count), (SkippedKind::Image, 1));
        assert!(
            matches!(&drop.reason, SkipReason::DecodeFailed(msg) if msg.contains("JPXDecode")),
            "the caller can name what went missing: {:?}",
            drop.reason
        );
    }

    // Covers ISO 32000-1 §8.9.2.
    #[test]
    fn image_with_too_few_samples_is_reported() {
        // 8x8 at 8 bits gray needs 64 bytes; 4 are supplied, so 60 pixels
        // come from zero padding rather than from the image.
        let bytes = small_doc(
            "/XObject << /Im0 5 0 R >>",
            b"q 100 0 0 100 0 0 cm /Im0 Do Q",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Image /Width 8 /Height 8 \
                     /BitsPerComponent 8 /ColorSpace /DeviceGray",
                    &[0xFF; 4],
                );
            },
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 6, 6), [255, 255, 255, 255], "real sample painted");
        assert_eq!(px(&pix, 50, 50), BLACK, "padding painted black");
        assert_eq!(
            drops(&report),
            vec![(SkippedKind::Image, SkipReason::Truncated, 1)],
        );
    }

    #[test]
    fn indexed_image_with_undecodable_palette_is_reported() {
        // The palette stream will not decode, so the space has no colors at
        // all and every sample paints black -- a plausible-looking image
        // that is not the page's image.
        let bytes = small_doc(
            "/XObject << /Im0 5 0 R >>",
            b"q 100 0 0 100 0 0 cm /Im0 Do Q",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Image /Width 8 /Height 8 \
                     /BitsPerComponent 8 /ColorSpace [/Indexed /DeviceRGB 255 6 0 R]",
                    &[0; 64],
                );
                b.stream(6, "/Filter /NotAFilterDecode", &[0; 12]);
            },
        );
        let (_, report) = render_reporting(bytes);
        assert_eq!(
            drops(&report),
            vec![(
                SkippedKind::Image,
                SkipReason::UnsupportedFilter("NotAFilterDecode".to_string()),
                1,
            )],
        );
    }

    /// Asserts each channel of `got` is within `tol` of `want` — shading
    /// probes hit interpolated colors, where float-to-u8 rounding wobbles.
    fn assert_near(got: [u8; 4], want: [u8; 4], tol: u8, what: &str) {
        for (g, w) in got.iter().zip(want.iter()) {
            assert!(
                g.abs_diff(*w) <= tol,
                "{what}: got {got:?}, want {want:?} ± {tol}"
            );
        }
    }

    // Covers ISO 32000-1 §7.10.3, §8.7.4.2 and §8.7.4.5.3.
    #[test]
    fn sh_paints_an_axial_gradient() {
        // Red at x=0 to blue at x=100, linear (/N 1), extended both ways.
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"q /Sh0 sh Q", |b| {
            b.object(
                5,
                "<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] \
                     /Extend [true true] /Function << /FunctionType 2 /Domain [0 1] \
                     /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >>",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_near(px(&pix, 5, 50), [241, 0, 14, 255], 4, "left is red");
        assert_near(px(&pix, 50, 50), [126, 0, 129, 255], 4, "middle mixes");
        assert_near(px(&pix, 95, 50), [11, 0, 244, 255], 4, "right is blue");
    }

    // Covers ISO 32000-1 §8.7.4.2 and Annex A.2.
    #[test]
    fn sh_respects_the_active_clip() {
        let bytes = small_doc(
            "/Shading << /Sh0 5 0 R >>",
            b"q 20 20 60 60 re W n /Sh0 sh Q",
            |b| {
                b.object(
                    5,
                    "<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] \
                     /Extend [true true] /Function << /FunctionType 2 /Domain [0 1] \
                     /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >>",
                );
            },
        );
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty());
        assert_near(px(&pix, 50, 50), [126, 0, 129, 255], 4, "inside the clip");
        assert_eq!(px(&pix, 10, 50), WHITE, "outside the clip stays clear");
    }

    // Covers ISO 32000-1 §8.7.4.5.4.
    #[test]
    fn radial_shading_paints_concentric_gradient() {
        // Red at the center of (50,50), green at radius 40, nothing beyond
        // (no /Extend), on the y-flipped 100pt page: device (50,50) is the
        // center, device (50,15) sits at r=35 (t=0.875), corners lie outside.
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"q /Sh0 sh Q", |b| {
            b.object(
                5,
                "<< /ShadingType 3 /ColorSpace /DeviceRGB \
                     /Coords [50 50 0 50 50 40] /Function << /FunctionType 2 \
                     /Domain [0 1] /C0 [1 0 0] /C1 [0 1 0] /N 1 >> >>",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        // The probe pixel's center sits √0.5 user units off the circle
        // center, so t is 0.0177, not exactly 0.
        assert_near(px(&pix, 50, 50), [250, 5, 0, 255], 4, "center is red");
        assert_near(px(&pix, 50, 15), [32, 223, 0, 255], 5, "ring blends");
        assert_eq!(px(&pix, 3, 3), WHITE, "beyond r1 unpainted without extend");
    }

    // Covers ISO 32000-1 §7.10.4, §8.7.4.4 and §8.7.4.5.3.
    #[test]
    fn stitching_function_selects_and_remaps_subfunctions() {
        // Red→green over the first half of the axis, green→blue over the
        // second: x=25 is halfway through the first subfunction.
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"q /Sh0 sh Q", |b| {
            b.object(
                5,
                "<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] \
                     /Extend [true true] /Function << /FunctionType 3 /Domain [0 1] \
                     /Bounds [0.5] /Encode [0 1 0 1] /Functions [ \
                     << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 1 0] /N 1 >> \
                     << /FunctionType 2 /Domain [0 1] /C0 [0 1 0] /C1 [0 0 1] /N 1 >> ] >> >>",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_near(px(&pix, 25, 50), [126, 129, 0, 255], 4, "first half");
        assert_near(px(&pix, 75, 50), [0, 126, 129, 255], 4, "second half");
    }

    // Covers ISO 32000-1 §7.10.2 and §8.7.4.5.3.
    #[test]
    fn sampled_function_interpolates_its_samples() {
        // Three RGB8 samples — red, green, blue — across the axis: x=25
        // lands halfway between samples 0 and 1.
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"q /Sh0 sh Q", |b| {
            b.stream(
                5,
                "/ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] \
                     /Extend [true true] /Function 6 0 R",
                b"",
            );
            b.stream(
                6,
                "/FunctionType 0 /Domain [0 1] /Range [0 1 0 1 0 1] \
                     /Size [3] /BitsPerSample 8",
                &[0xff, 0, 0, 0, 0xff, 0, 0, 0, 0xff],
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_near(px(&pix, 25, 50), [126, 129, 0, 255], 4, "between samples");
        assert_near(px(&pix, 95, 50), [0, 23, 232, 255], 5, "near the last");
    }

    // Covers ISO 32000-1 §8.6.6.2, §8.7.3.1 and §8.7.3.2.
    #[test]
    fn tiling_pattern_fill_repeats_its_cell() {
        // A 10x10 cell whose lower-left 5x5 quarter is red, tiled over the
        // whole page: user (2.5,2.5) and (12.5,12.5) land in painted
        // quarters, user (7.5,2.5) in an unpainted one. The report stays
        // empty — a painted pattern is not a drop.
        let resources = "/Pattern << /P0 5 0 R >>";
        let content = b"/Pattern cs /P0 scn 0 0 100 100 re f";
        let bytes = small_doc(resources, content, |b| {
            b.stream(
                5,
                "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] \
                 /XStep 10 /YStep 10 /Resources << >>",
                b"1 0 0 rg 0 0 5 5 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 2, 97), RED, "first tile's quarter");
        assert_eq!(px(&pix, 12, 87), RED, "the diagonal neighbor's quarter");
        assert_eq!(
            px(&pix, 7, 97),
            WHITE,
            "outside the quarter, inside the cell"
        );
        assert_eq!(px(&pix, 2, 82), WHITE, "the tile above's empty upper half");
    }

    // Covers ISO 32000-1 §8.7.3.1.
    #[test]
    fn tiling_pattern_is_clipped_to_the_fill_path() {
        // The same pattern through a small rect: tiles outside the path
        // must not paint.
        let resources = "/Pattern << /P0 5 0 R >>";
        let content = b"/Pattern cs /P0 scn 40 40 20 20 re f";
        let bytes = small_doc(resources, content, |b| {
            b.stream(
                5,
                "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] \
                 /XStep 10 /YStep 10 /Resources << >>",
                b"1 0 0 rg 0 0 10 10 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 50, 50), RED, "inside the fill rect");
        assert_eq!(px(&pix, 30, 50), WHITE, "outside the fill rect");
        assert_eq!(px(&pix, 50, 25), WHITE, "outside the fill rect below");
    }

    // Covers ISO 32000-1 §8.6.6.2 and §8.7.3.3.
    #[test]
    fn uncolored_tiling_pattern_paints_in_the_scn_color() {
        // /PaintType 2: the cell has no color of its own — the fill paints
        // in the color scn supplied through the pattern space's underlying
        // /DeviceRGB, and the cell's own color operators are ignored (the
        // second cell op tries to turn red and must not win).
        let resources = "/Pattern << /P0 5 0 R >> \
                         /ColorSpace << /CS0 [/Pattern /DeviceRGB] >>";
        let content = b"/CS0 cs 0 1 0 /P0 scn 0 0 100 100 re f";
        let bytes = small_doc(resources, content, |b| {
            b.stream(
                5,
                "/PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 10 10] \
                 /XStep 10 /YStep 10 /Resources << >>",
                b"0 0 5 5 re f 1 0 0 rg 5 5 5 5 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(
            px(&pix, 2, 97),
            [0, 255, 0, 255],
            "scn green, lower quarter"
        );
        assert_eq!(
            px(&pix, 7, 92),
            [0, 255, 0, 255],
            "still green: cell color locked"
        );
        assert_eq!(px(&pix, 7, 97), WHITE, "unpainted cell corner");
    }

    // Covers ISO 32000-1 §8.7.2.
    #[test]
    fn repeated_pattern_paints_under_each_use_site_matrix() {
        // The same indirect pattern fills twice: once from the page content
        // and once from inside a form invoked under a translated CTM. The
        // pattern anchors to each stream's own base (§8.7.3.1), so the
        // form's tiles sit 53pt right of the page's — red quarters at page
        // x [0,5), [10,15)... and at x [53,58), [63,68)... If a reused
        // pattern kept the first paint's matrix, the form's quarters would
        // land at [50,55), [60,65) instead.
        let resources = "/Pattern << /P0 5 0 R >> /XObject << /Fm0 6 0 R >>";
        let content = b"/Pattern cs /P0 scn 0 0 40 40 re f q 1 0 0 1 53 0 cm /Fm0 Do Q";
        let bytes = small_doc(resources, content, |b| {
            b.stream(
                5,
                "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] \
                 /XStep 10 /YStep 10 /Resources << >>",
                b"1 0 0 rg 0 0 5 5 re f",
            );
            b.stream(
                6,
                "/Type /XObject /Subtype /Form /BBox [0 0 40 40] \
                 /Resources << /Pattern << /P0 5 0 R >> >>",
                b"/Pattern cs /P0 scn 0 0 40 40 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 2, 97), RED, "page fill, first tile's quarter");
        assert_eq!(px(&pix, 7, 97), WHITE, "page fill, outside the quarter");
        assert_eq!(px(&pix, 56, 97), RED, "form fill, tiles anchor at x=53");
        assert_eq!(px(&pix, 61, 97), WHITE, "form fill, between its quarters");
        assert_eq!(px(&pix, 50, 97), WHITE, "left of the form's fill path");
    }

    // Covers ISO 32000-1 §8.7.2.
    #[test]
    fn repeated_shading_pattern_paints_under_each_use_site_matrix() {
        // The tiling test's shading twin: the same indirect axial pattern
        // (red at x=0 to blue at x=100 in pattern space) fills from the
        // page and from a form invoked 40pt right. The form's gradient
        // anchors to the form's own base, so device x=60 is pattern x=20
        // (t=0.20); a reused pattern keeping the first paint's matrix
        // would put t=0.60 there.
        let resources = "/Pattern << /P0 5 0 R >> /XObject << /Fm0 6 0 R >>";
        let content = b"/Pattern cs /P0 scn 0 20 30 30 re f q 1 0 0 1 40 0 cm /Fm0 Do Q";
        let bytes = small_doc(resources, content, |b| {
            b.object(
                5,
                "<< /PatternType 2 /Shading << /ShadingType 2 \
                 /ColorSpace /DeviceRGB /Coords [0 0 100 0] \
                 /Extend [true true] /Function << /FunctionType 2 \
                 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >> >>",
            );
            b.stream(
                6,
                "/Type /XObject /Subtype /Form /BBox [0 0 40 40] \
                 /Resources << /Pattern << /P0 5 0 R >> >>",
                b"/Pattern cs /P0 scn 0 0 40 40 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_near(px(&pix, 25, 65), [191, 0, 64, 255], 4, "page fill t=0.25");
        assert_near(px(&pix, 60, 80), [204, 0, 51, 255], 4, "form fill t=0.20");
        assert_eq!(px(&pix, 35, 65), WHITE, "between the two fills");
    }

    #[test]
    fn failing_pattern_reports_every_paint() {
        // An indirect pattern with no /BBox fails to load; two fills through
        // it must produce two reports — a reused failure would collapse the
        // multiplicity the report contract promises.
        let resources = "/Pattern << /P0 5 0 R >>";
        let content = b"/Pattern cs /P0 scn 0 0 40 40 re f 60 60 30 30 re f";
        let bytes = small_doc(resources, content, |b| {
            b.stream(
                5,
                "/PatternType 1 /PaintType 1 /TilingType 1 \
                 /XStep 10 /YStep 10 /Resources << >>",
                b"1 0 0 rg 0 0 5 5 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 20, 80), [128, 128, 128, 255], "stand-in gray");
        assert_eq!(
            drops(&report),
            vec![(SkippedKind::Pattern, SkipReason::Missing, 2)],
        );
    }

    // Covers ISO 32000-1 §8.7.3.1.
    #[test]
    fn hostile_tile_step_hits_the_cap_and_reports() {
        // An XStep small enough to demand millions of tiles must stop at
        // the cap with a report instead of running forever.
        let resources = "/Pattern << /P0 5 0 R >>";
        let content = b"/Pattern cs /P0 scn 0 0 100 100 re f";
        let bytes = small_doc(resources, content, |b| {
            b.stream(
                5,
                "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] \
                 /XStep 0.001 /YStep 0.001 /Resources << >>",
                b"1 0 0 rg 0 0 10 10 re f",
            );
        });
        let (_, report) = render_reporting(bytes);
        assert_eq!(
            drops(&report),
            vec![(SkippedKind::Pattern, SkipReason::LimitExceeded, 1)],
        );
    }

    // Covers ISO 32000-1 §8.7.3.1.
    #[test]
    fn tile_cell_gstate_stays_inside_its_tile() {
        // A cell that pushes `q`, scales the CTM and never pops: every tile
        // must paint the identical scaled quarter, and content after the
        // pattern fill must land where the page's own CTM puts it. A tile
        // frame that bled its graphics state into a sibling or its parent
        // fails one of these probes.
        let resources = "/Pattern << /P0 5 0 R >>";
        let content = b"/Pattern cs /P0 scn 0 0 100 100 re f \
                        /DeviceRGB cs 0 0 1 scn 90 90 8 8 re f";
        let bytes = small_doc(resources, content, |b| {
            b.stream(
                5,
                "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] \
                 /XStep 10 /YStep 10 /Resources << >>",
                b"q 0.5 0 0 0.5 0 0 cm 1 0 0 rg 0 0 10 10 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 2, 97), RED, "first tile's scaled quarter");
        assert_eq!(px(&pix, 12, 87), RED, "diagonal neighbor, identical cell");
        assert_eq!(px(&pix, 7, 97), WHITE, "outside the scaled quarter");
        assert_eq!(
            px(&pix, 94, 5),
            [0, 0, 255, 255],
            "content after the pattern paints at page scale"
        );
    }

    // Covers ISO 32000-1 §8.7.3.1.
    #[test]
    fn tile_cell_clip_stays_inside_its_tile() {
        // A cell that clips itself down to 3x3 before filling: the clip
        // must not survive into the next tile or into the content painted
        // after the pattern.
        let resources = "/Pattern << /P0 5 0 R >>";
        let content = b"/Pattern cs /P0 scn 0 0 100 100 re f \
                        /DeviceRGB cs 0 0 1 scn 60 60 10 10 re f";
        let bytes = small_doc(resources, content, |b| {
            b.stream(
                5,
                "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] \
                 /XStep 10 /YStep 10 /Resources << >>",
                b"0 0 3 3 re W n 1 0 0 rg 0 0 10 10 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 1, 98), RED, "first tile's clipped fill");
        assert_eq!(px(&pix, 11, 88), RED, "next tile clips independently");
        assert_eq!(px(&pix, 6, 95), WHITE, "the cell outside its own clip");
        assert_eq!(
            px(&pix, 64, 34),
            [0, 0, 255, 255],
            "content after the pattern is not clipped"
        );
    }

    // Covers ISO 32000-1 §8.7.3.3.
    #[test]
    fn uncolored_pattern_color_lock_ends_with_the_fill() {
        // /PaintType 2 tiles run under the color lock. Once the pattern
        // fill is done the page's own color operators must work again — a
        // leaked lock would ignore the scn and repaint in the pattern.
        let resources = "/Pattern << /P0 5 0 R >> \
                         /ColorSpace << /CS0 [/Pattern /DeviceRGB] >>";
        let content = b"/CS0 cs 0 1 0 /P0 scn 0 0 40 40 re f \
                        /DeviceRGB cs 1 0 0 scn 60 60 10 10 re f";
        let bytes = small_doc(resources, content, |b| {
            b.stream(
                5,
                "/PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 10 10] \
                 /XStep 10 /YStep 10 /Resources << >>",
                b"0 0 5 5 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 2, 97), [0, 255, 0, 255], "uncolored tile in scn");
        assert_eq!(
            px(&pix, 64, 34),
            RED,
            "color operators work again after the pattern"
        );
    }

    /// A type 4 mesh over DeviceRGB with 8-bit fields whose /Decode maps
    /// raw values straight to user-space coordinates and unit components.
    const MESH4_DICT: &str = "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 \
         /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 255 0 255 0 1 0 1 0 1]";

    /// The type 5 twin: no flags, two vertices per row.
    const MESH5_DICT: &str = "/ShadingType 5 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 \
         /BitsPerComponent 8 /VerticesPerRow 2 /Decode [0 255 0 255 0 1 0 1 0 1]";

    /// Coons patches over DeviceRGB with the same raw-value /Decode.
    const MESH6_DICT: &str = "/ShadingType 6 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 \
         /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 255 0 255 0 1 0 1 0 1]";

    /// One patch record: the edge flag, then (x, y) pairs, then RGB corner
    /// colors — 12 points and 4 colors for flag 0, 8 and 2 otherwise.
    fn patch(flag: u8, pts: &[(u8, u8)], colors: &[[u8; 3]]) -> Vec<u8> {
        let mut d = vec![flag];
        for &(x, y) in pts {
            d.push(x);
            d.push(y);
        }
        for c in colors {
            d.extend_from_slice(c);
        }
        d
    }

    // Covers ISO 32000-1 §8.7.4.5.5.
    #[test]
    fn type4_mesh_interpolates_vertex_colors() {
        // Triangle (0,0)R (99,0)G (0,99)B, then flag 1 adds (99,99)W on the
        // shared v_b v_c edge (§8.7.4.5.5). The flags of a new triangle's
        // second and third vertices are read and ignored, so they carry
        // junk. Expected pixels are hand-computed barycentric blends: the
        // device pixel (x, y) samples user space at (x+0.5, 99.5-y).
        let data: [u8; 24] = [
            0, 0, 0, 255, 0, 0, //
            1, 99, 0, 0, 255, 0, //
            2, 0, 99, 0, 0, 255, //
            1, 99, 99, 255, 255, 255,
        ];
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"/Sh0 sh", |b| {
            b.stream(5, MESH4_DICT, &data);
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        // user (25.5, 39.5): weights R 0.3434, G 0.2576, B 0.3990.
        assert_near(px(&pix, 25, 60), [88, 66, 102, 255], 1, "first triangle");
        // user (75.5, 69.5): weights G 0.2980, B 0.2374, W 0.4646.
        assert_near(px(&pix, 75, 30), [118, 194, 179, 255], 1, "strip triangle");
        assert_eq!(px(&pix, 99, 50), WHITE, "outside both triangles");
    }

    // Covers ISO 32000-1 §8.7.4.5.5.
    #[test]
    fn type4_mesh_flag2_shares_the_va_vc_edge() {
        // After (0,0)R (0,99)G (99,0)B, flag 2 forms (v_a, v_c, v_d) with
        // (99,99)W — the new triangle hangs off the (0,0)-(99,0) edge.
        let data: [u8; 24] = [
            0, 0, 0, 255, 0, 0, //
            3, 0, 99, 0, 255, 0, //
            1, 99, 0, 0, 0, 255, //
            2, 99, 99, 255, 255, 255,
        ];
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"/Sh0 sh", |b| {
            b.stream(5, MESH4_DICT, &data);
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        // user (25.5, 39.5): weights R 0.3434, G 0.3990, B 0.2576.
        assert_near(px(&pix, 25, 60), [88, 102, 66, 255], 1, "first triangle");
        // user (80.5, 29.5): weights R 0.1869, B 0.5152, W 0.2980.
        assert_near(px(&pix, 80, 70), [124, 76, 207, 255], 1, "fan triangle");
    }

    // Covers ISO 32000-1 §8.7.4.5.6.
    #[test]
    fn type5_lattice_triangulates_row_pairs() {
        // A 2x2 lattice: rows (0,0)R (99,0)G and (0,99)B (99,99)W split
        // into (V00,V01,V10) and (V01,V10,V11) per §8.7.4.5.6 — the same
        // two triangles as the type 4 strip test, so the same pixels.
        let data: [u8; 20] = [
            0, 0, 255, 0, 0, //
            99, 0, 0, 255, 0, //
            0, 99, 0, 0, 255, //
            99, 99, 255, 255, 255,
        ];
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"/Sh0 sh", |b| {
            b.stream(5, MESH5_DICT, &data);
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_near(px(&pix, 25, 60), [88, 66, 102, 255], 1, "upper-left half");
        assert_near(
            px(&pix, 75, 30),
            [118, 194, 179, 255],
            1,
            "lower-right half",
        );
    }

    // Covers ISO 32000-1 §8.7.4.5.7.
    #[test]
    fn type6_straight_coons_patch_degenerates_to_bilinear() {
        // A square patch with every control point at exact thirds of its
        // straight edges: S(u,v) = (99u, 99v), so the corner colors blend
        // bilinearly in user space — hand-computable at any pixel.
        let pts = [
            (0, 0),
            (0, 33),
            (0, 66),
            (0, 99),
            (33, 99),
            (66, 99),
            (99, 99),
            (99, 66),
            (99, 33),
            (99, 0),
            (66, 0),
            (33, 0),
        ];
        let colors = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
        let data = patch(0, &pts, &colors);
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"/Sh0 sh", |b| {
            b.stream(5, MESH6_DICT, &data);
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        // user (25.5, 74.5): u 0.2576, v 0.7525.
        assert_near(px(&pix, 25, 25), [63, 159, 66, 255], 3, "upper left");
        // user (75.5, 24.5): u 0.7626, v 0.2475.
        assert_near(px(&pix, 75, 75), [192, 162, 195, 255], 3, "lower right");
    }

    // Covers ISO 32000-1 §8.7.4.5.8.
    #[test]
    fn type7_tensor_patch_paints_like_the_matching_coons() {
        // The same square with the four interior points given explicitly at
        // their bilinear positions: identical surface, identical pixels.
        let pts = [
            (0, 0),
            (0, 33),
            (0, 66),
            (0, 99),
            (33, 99),
            (66, 99),
            (99, 99),
            (99, 66),
            (99, 33),
            (99, 0),
            (66, 0),
            (33, 0),
            (33, 33),
            (33, 66),
            (66, 66),
            (66, 33),
        ];
        let colors = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
        let data = patch(0, &pts, &colors);
        let dict = "/ShadingType 7 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 \
             /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 255 0 255 0 1 0 1 0 1]";
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"/Sh0 sh", |b| {
            b.stream(5, dict, &data);
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_near(px(&pix, 25, 25), [63, 159, 66, 255], 3, "upper left");
        assert_near(px(&pix, 75, 75), [192, 162, 195, 255], 3, "lower right");
    }

    // Covers ISO 32000-1 §8.7.4.5.7.
    #[test]
    fn type6_flag2_reuses_the_previous_patch_edge() {
        // Patch one covers x 0..48; a flag-2 patch shares its p7..p10 edge
        // (x = 48) and covers x 48..96, inheriting c1 = previous c3 (blue)
        // and c2 = previous c4 (white) — Table 85.
        let first = patch(
            0,
            &[
                (0, 0),
                (0, 33),
                (0, 66),
                (0, 99),
                (16, 99),
                (32, 99),
                (48, 99),
                (48, 66),
                (48, 33),
                (48, 0),
                (32, 0),
                (16, 0),
            ],
            &[[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]],
        );
        let second = patch(
            2,
            &[
                (64, 0),
                (80, 0),
                (96, 0),
                (96, 33),
                (96, 66),
                (96, 99),
                (80, 99),
                (64, 99),
            ],
            &[[255, 0, 0], [0, 255, 0]],
        );
        let data = [first, second].concat();
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"/Sh0 sh", |b| {
            b.stream(5, MESH6_DICT, &data);
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        // First patch, user (24.5, 49.5): u 0.5104 along x/48, v 0.5.
        assert_near(px(&pix, 24, 50), [128, 128, 130, 255], 3, "first patch");
        // Second patch, user (72.5, 49.5): shared blue/white edge at x=48.
        assert_near(px(&pix, 72, 50), [128, 128, 125, 255], 3, "second patch");
    }

    // Covers ISO 32000-1 §8.7.4.5.7.
    #[test]
    fn type6_flag3_reuses_the_previous_patch_edge() {
        // Patch one covers y 51..99; a flag-3 patch shares its p10..p1 edge
        // (y = 51) and covers y 3..51, inheriting c1 = previous c4 (white)
        // and c2 = previous c1 (red) — Table 85.
        let first = patch(
            0,
            &[
                (0, 51),
                (0, 67),
                (0, 83),
                (0, 99),
                (16, 99),
                (32, 99),
                (48, 99),
                (48, 83),
                (48, 67),
                (48, 51),
                (32, 51),
                (16, 51),
            ],
            &[[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]],
        );
        let second = patch(
            3,
            &[
                (0, 35),
                (0, 19),
                (0, 3),
                (16, 3),
                (32, 3),
                (48, 3),
                (48, 19),
                (48, 35),
            ],
            &[[0, 255, 0], [0, 0, 255]],
        );
        let data = [first, second].concat();
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"/Sh0 sh", |b| {
            b.stream(5, MESH6_DICT, &data);
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        // First patch, user (24.5, 74.5): u 0.5104, v 0.4896.
        assert_near(px(&pix, 24, 25), [130, 128, 130, 255], 3, "first patch");
        // Second patch, user (24.5, 27.5): u 0.4896, v 0.4896 in its frame.
        assert_near(px(&pix, 24, 72), [130, 128, 130, 255], 3, "second patch");
    }

    // Covers ISO 32000-1 §8.7.4.5.5.
    #[test]
    fn truncated_mesh_paints_what_decoded() {
        // The stream ends one byte into the fourth vertex: the complete
        // first triangle paints, the partial record is dropped, and nothing
        // is reported — the same leniency truncated images get.
        let data: [u8; 22] = [
            0, 0, 0, 255, 0, 0, //
            0, 99, 0, 0, 255, 0, //
            0, 0, 99, 0, 0, 255, //
            1, 99, 99, 255,
        ];
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"/Sh0 sh", |b| {
            b.stream(5, MESH4_DICT, &data);
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_near(px(&pix, 25, 60), [88, 66, 102, 255], 1, "decoded triangle");
        assert_eq!(px(&pix, 75, 30), WHITE, "truncated triangle absent");
    }

    #[test]
    fn mesh_vertex_budget_reports_limit() {
        // 70k one-byte vertices exceed the mesh budget: the shading drops
        // with a report instead of decoding unbounded geometry.
        let dict = "/ShadingType 5 /ColorSpace /DeviceGray /BitsPerCoordinate 1 \
             /BitsPerComponent 1 /VerticesPerRow 2 /Decode [0 99 0 99 0 1]";
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"/Sh0 sh", |b| {
            b.stream(5, dict, &vec![0u8; 70_000]);
        });
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 50, 50), WHITE, "nothing painted");
        let d = drops(&report);
        assert_eq!(d.len(), 1, "one drop: {d:?}");
        assert_eq!(d[0].0, SkippedKind::Shading);
        assert!(
            matches!(&d[0].1, SkipReason::DecodeFailed(m) if m.contains("mesh")),
            "reason names the mesh budget: {:?}",
            d[0].1
        );
    }

    // Covers ISO 32000-1 §8.7.4.4 and §8.7.4.5.5.
    #[test]
    fn type4_mesh_function_maps_vertex_t() {
        // With /Function, each vertex carries one t instead of components:
        // t=0 paints C0 red, t=1 paints C1 blue, blended across the face.
        let dict = "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 \
             /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 255 0 255 0 1] \
             /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >>";
        let data: [u8; 12] = [
            0, 0, 0, 0, //
            0, 99, 0, 255, //
            0, 0, 99, 0,
        ];
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"/Sh0 sh", |b| {
            b.stream(5, dict, &data);
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        // user (25.5, 39.5): weight of the blue vertex is x/99 = 0.2576.
        assert_near(px(&pix, 25, 60), [189, 0, 66, 255], 1, "blend of C0/C1");
    }

    // Covers ISO 32000-1 §8.7.4.5.2.
    #[test]
    fn function_based_shading_paints_per_pixel() {
        // Type 1: a 2-in calculator turns the x coordinate into a gray
        // ramp over the whole /Domain square (§8.7.4.5.2).
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"/Sh0 sh", |b| {
            b.object(
                5,
                "<< /ShadingType 1 /ColorSpace /DeviceRGB /Domain [0 100 0 100] \
                 /Function 6 0 R >>",
            );
            b.stream(
                6,
                "/FunctionType 4 /Domain [0 100 0 100] /Range [0 1 0 1 0 1]",
                b"{ pop 0.01 mul dup dup }",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_near(px(&pix, 30, 50), [78, 78, 78, 255], 1, "x = 30.5 gray");
        assert_near(px(&pix, 80, 20), [205, 205, 205, 255], 1, "x = 80.5 gray");
    }

    // Covers ISO 32000-1 §8.7.4.3 and §8.7.4.5.2.
    #[test]
    fn function_based_shading_clips_to_domain_and_matrix() {
        // /Matrix maps the unit /Domain square onto x 0..50, y 0..100;
        // points outside the transformed rectangle stay unpainted.
        let bytes = small_doc("/Shading << /Sh0 5 0 R >>", b"/Sh0 sh", |b| {
            b.object(
                5,
                "<< /ShadingType 1 /ColorSpace /DeviceRGB \
                 /Matrix [50 0 0 100 0 0] /Function 6 0 R >>",
            );
            b.stream(
                6,
                "/FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1]",
                b"{ pop pop 1 0 0 }",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 25, 50), RED, "inside the mapped domain");
        assert_eq!(px(&pix, 60, 50), WHITE, "outside the mapped domain");
        assert_eq!(px(&pix, 75, 50), WHITE, "far outside");
    }

    // Covers ISO 32000-1 §7.8.3, §8.7.4.2 and §8.7.4.3.
    #[test]
    fn missing_shading_resource_reports_missing() {
        let (pix, report) = render_reporting(small_doc("", b"q /Sh0 sh Q", |_| {}));
        assert_eq!(px(&pix, 50, 50), WHITE, "nothing to paint");
        assert_eq!(
            drops(&report),
            vec![(SkippedKind::Shading, SkipReason::Missing, 1)],
        );
    }

    // Covers ISO 32000-1 §8.6.6.2.
    #[test]
    fn missing_pattern_fill_paints_gray_and_reports() {
        // /P0 resolves to nothing: the stand-in gray with a report.
        let content = b"/Pattern cs /P0 scn 0 0 100 100 re f";
        let (pix, report) = render_reporting(small_doc("", content, |_| {}));
        assert_eq!(px(&pix, 50, 50), [128, 128, 128, 255], "stand-in gray");
        assert_eq!(
            drops(&report),
            vec![(SkippedKind::Pattern, SkipReason::Missing, 1)],
        );
    }

    /// Resources declaring `/P0` as a PatternType 2 axial shading pattern,
    /// red at x=0 to blue at x=100 in pattern (= page) space.
    const AXIAL_PATTERN: &str = "/Pattern << /P0 << /PatternType 2 /Shading \
         << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] \
         /Extend [true true] /Function << /FunctionType 2 /Domain [0 1] \
         /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >> >> >>";

    // Covers ISO 32000-1 §8.6.6.2 and §8.7.4.1.
    #[test]
    fn shading_pattern_fill_paints_through_the_path() {
        let content = b"/Pattern cs /P0 scn 20 20 60 60 re f";
        let (pix, report) = render_reporting(small_doc(AXIAL_PATTERN, content, |_| {}));
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_near(px(&pix, 25, 50), [191, 0, 64, 255], 4, "left of the rect");
        assert_near(px(&pix, 75, 50), [64, 0, 191, 255], 4, "right of the rect");
        assert_eq!(px(&pix, 10, 50), WHITE, "outside the path stays clear");
    }

    // Covers ISO 32000-1 §8.3.2.4, §8.7.2 and §8.7.3.1.
    #[test]
    fn pattern_space_is_anchored_to_the_page_not_the_cm() {
        // The same pattern under a translated CTM: the path moves with the
        // cm, the gradient must NOT — pattern space maps to the page
        // (§8.7.3.1). At device x=60 the color is t=0.6 regardless of the
        // 30pt translation; a gs.ctm-anchored gradient would paint t=0.3.
        let content = b"q 1 0 0 1 30 0 cm /Pattern cs /P0 scn 20 20 40 40 re f Q";
        let (pix, report) = render_reporting(small_doc(AXIAL_PATTERN, content, |_| {}));
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_near(px(&pix, 60, 50), [102, 0, 153, 255], 4, "page-anchored t");
        assert_eq!(px(&pix, 40, 50), WHITE, "the path itself did move");
    }

    /// A constant-green shading (C0 = C1, extended both ways) so blend and
    /// mask probes read one exact color everywhere the shading paints.
    const GREEN_SHADING: &str = "<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] \
         /Extend [true true] /Function << /FunctionType 2 /Domain [0 1] \
         /C0 [0 1 0] /C1 [0 1 0] /N 1 >> >>";

    // Covers ISO 32000-2 §11.3.5.2, §11.6.7 and §8.7.4.2.
    #[test]
    fn sh_honors_the_blend_mode() {
        // Multiply over a mid-gray backdrop keeps half of each source
        // channel (§11.3.5.2): 0.5 × green = (0, 128, 0) exactly.
        let resources = "/Shading << /Sh0 5 0 R >> /ExtGState << /GS0 << /BM /Multiply >> >>";
        let content = b"0.5 0.5 0.5 rg 0 0 100 100 re f /GS0 gs /Sh0 sh";
        let bytes = small_doc(resources, content, |b| {
            b.object(5, GREEN_SHADING);
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 50, 50), [0, 128, 0, 255], "multiply with backdrop");
    }

    // Covers ISO 32000-1 §11.6.4.3 and §11.6.7.
    #[test]
    fn sh_composites_through_the_group_soft_mask() {
        // The group paints white over the left half: the shading may only
        // reach those pixels, exactly like any other paint under the mask.
        let resources = "/Shading << /Sh0 6 0 R >> \
             /ExtGState << /GS0 << /SMask << /S /Luminosity /G 5 0 R >> >> >>";
        let bytes = small_doc(resources, b"/GS0 gs /Sh0 sh", |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100]",
                b"1 1 1 rg 0 0 50 100 re f",
            );
            b.object(6, GREEN_SHADING);
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 25, 50), [0, 255, 0, 255], "unmasked half paints");
        assert_eq!(px(&pix, 75, 50), WHITE, "masked half shows the page");
    }

    // Covers ISO 32000-1 §11.6.2, §11.6.7 and §8.7.4.1.
    #[test]
    fn shading_pattern_fill_honors_the_blend_mode() {
        let resources = "/Pattern << /P0 << /PatternType 2 /Shading 5 0 R >> >> \
             /ExtGState << /GS0 << /BM /Multiply >> >>";
        let content = b"0.5 0.5 0.5 rg 0 0 100 100 re f \
                        /GS0 gs /Pattern cs /P0 scn 20 20 60 60 re f";
        let bytes = small_doc(resources, content, |b| {
            b.object(5, GREEN_SHADING);
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 50, 50), [0, 128, 0, 255], "multiply inside path");
        assert_eq!(px(&pix, 10, 50), [128, 128, 128, 255], "outside untouched");
    }

    // Covers ISO 32000-1 §11.6.7.
    #[test]
    fn shading_pattern_fill_composites_through_the_group_soft_mask() {
        let resources = "/Pattern << /P0 << /PatternType 2 /Shading 6 0 R >> >> \
             /ExtGState << /GS0 << /SMask << /S /Luminosity /G 5 0 R >> >> >>";
        let content = b"/GS0 gs /Pattern cs /P0 scn 0 0 100 100 re f";
        let bytes = small_doc(resources, content, |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100]",
                b"1 1 1 rg 0 0 50 100 re f",
            );
            b.object(6, GREEN_SHADING);
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 25, 50), [0, 255, 0, 255], "unmasked half paints");
        assert_eq!(px(&pix, 75, 50), WHITE, "masked half shows the page");
    }

    // Covers ISO 32000-1 §8.7.4.1 and §8.7.4.3.
    #[test]
    fn pattern_background_respects_the_shading_bbox() {
        // /Background obeys /BBox exactly as the gradient does — both are
        // painting the shading (ISO 32000-1 Table 78, temporary clipping
        // boundary). The axis spans x 30..50 with no extension, so inside
        // the BBox the strips beside the gradient show the background and
        // everything outside the BBox stays untouched even though the
        // filled path covers the whole page.
        let resources = "/Pattern << /P0 << /PatternType 2 /Shading 5 0 R >> >>";
        let content = b"/Pattern cs /P0 scn 0 0 100 100 re f";
        let bytes = small_doc(resources, content, |b| {
            b.object(
                5,
                "<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [30 0 50 0] \
                 /BBox [20 20 60 60] /Background [0 1 0] \
                 /Function << /FunctionType 2 /Domain [0 1] \
                 /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >>",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 10, 50), WHITE, "left of the BBox");
        assert_eq!(px(&pix, 25, 50), [0, 255, 0, 255], "background strip");
        assert_near(px(&pix, 40, 50), [121, 0, 134, 255], 2, "gradient");
        assert_eq!(px(&pix, 55, 50), [0, 255, 0, 255], "background strip");
        assert_eq!(px(&pix, 70, 50), WHITE, "right of the BBox");
        assert_eq!(px(&pix, 40, 10), WHITE, "above the BBox");
    }

    // Covers ISO 32000-1 §11.6.7 and §8.7.3.2.
    #[test]
    fn tiles_inherit_the_blend_mode() {
        // The Multiply set before the pattern fill must reach the tile
        // frames: green cells over the mid-gray backdrop keep half the
        // green channel instead of reverting to Normal inside each tile.
        let resources = "/Pattern << /P0 5 0 R >> /ExtGState << /GS0 << /BM /Multiply >> >>";
        let content = b"0.5 0.5 0.5 rg 0 0 100 100 re f \
                        /GS0 gs /Pattern cs /P0 scn 0 0 100 100 re f";
        let bytes = small_doc(resources, content, |b| {
            b.stream(
                5,
                "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] \
                 /XStep 10 /YStep 10 /Resources << >>",
                b"0 1 0 rg 0 0 10 10 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 50, 50), [0, 128, 0, 255], "tile multiplies");
    }

    // Covers ISO 32000-1 §11.6.4.3, §11.6.7 and §8.7.3.2.
    #[test]
    fn tiles_inherit_the_group_soft_mask() {
        let resources = "/Pattern << /P0 6 0 R >> \
             /ExtGState << /GS0 << /SMask << /S /Luminosity /G 5 0 R >> >> >>";
        let content = b"/GS0 gs /Pattern cs /P0 scn 0 0 100 100 re f";
        let bytes = small_doc(resources, content, |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100]",
                b"1 1 1 rg 0 0 50 100 re f",
            );
            b.stream(
                6,
                "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] \
                 /XStep 10 /YStep 10 /Resources << >>",
                b"1 0 0 rg 0 0 10 10 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 25, 50), RED, "unmasked half tiles");
        assert_eq!(px(&pix, 75, 50), WHITE, "masked half shows the page");
    }

    // Covers ISO 32000-1 §11.3.5.
    #[test]
    fn hue_blend_paints_the_overlap() {
        // Blue huemixed over red: SetLum(blue, Lum(red) = 0.3) clips to
        // [0.213483, 0.213483, 1.0] → [54, 54, 255] (§11.3.5.3, see the
        // raster vectors). Blue over white keeps the white: Sat(white) = 0
        // zeroes the source and SetLum lifts it back to Lum(white) = 1.
        let resources = "/ExtGState << /GS0 << /BM /Hue >> >>";
        let content = b"1 0 0 rg 0 0 60 60 re f /GS0 gs 0 0 1 rg 30 30 60 60 re f";
        let (pix, report) = render_reporting(small_doc(resources, content, |_| {}));
        assert!(report.is_empty(), "non-separable blends are not drops");
        assert_eq!(
            px(&pix, 45, 55),
            [54, 54, 255, 255],
            "overlap takes the hue"
        );
        assert_eq!(px(&pix, 75, 15), WHITE, "blue over white stays white");
        assert_eq!(px(&pix, 10, 89), RED, "red-only region untouched");
    }

    // Covers ISO 32000-1 §11.3.5.
    #[test]
    fn luminosity_blend_paints_the_overlap() {
        // Mid-gray (128) luminosity onto red: SetLum(red, 128/255) clips to
        // [1.0, 0.288515, 0.288515] → [255, 74, 74] (see the raster
        // vectors).
        let resources = "/ExtGState << /GS0 << /BM /Luminosity >> >>";
        let content = b"1 0 0 rg 0 0 60 60 re f /GS0 gs 0.5 0.5 0.5 rg 30 30 60 60 re f";
        let (pix, report) = render_reporting(small_doc(resources, content, |_| {}));
        assert!(report.is_empty(), "non-separable blends are not drops");
        assert_eq!(px(&pix, 45, 55), [255, 74, 74, 255], "overlap relit red");
        assert_eq!(px(&pix, 10, 89), RED, "red-only region untouched");
    }

    /// Resources declaring `/GS0` with a Luminosity soft-mask group whose
    /// form paints `group_content` inside `bbox`.
    fn smask_resources() -> &'static str {
        "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 5 0 R >> >> >>"
    }

    // Covers ISO 32000-1 §10.3.2, §11.3.7.2, §11.5.3, §11.6.4, §11.6.4.3, §11.6.5, §11.6.5.2, §8.10.3 and §8.4.5.
    #[test]
    fn luminosity_soft_mask_gates_painting() {
        // The group paints white over the left half of the page: luminosity
        // 1 there, the black backdrop elsewhere. A black fill through that
        // mask covers only the left half, and nothing is a drop.
        let bytes = small_doc(smask_resources(), b"/GS0 gs 0 0 100 100 re f", |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100]",
                b"1 1 1 rg 0 0 50 100 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "an applied group mask is not a drop");
        assert_eq!(px(&pix, 25, 50), [0, 0, 0, 255], "unmasked half paints");
        assert_eq!(px(&pix, 75, 50), WHITE, "masked half shows the page");
    }

    // Covers ISO 32000-1 §11.5.2, §11.6.5.2 and §8.10.3.
    #[test]
    fn alpha_soft_mask_uses_the_group_alpha() {
        // /S /Alpha: coverage comes from the group's alpha channel — the
        // left half is painted (opaque), the right is untouched
        // (transparent backdrop).
        let resources = "/ExtGState << /GS0 << /SMask << /S /Alpha /G 5 0 R >> >> >>";
        let bytes = small_doc(resources, b"/GS0 gs 0 0 100 100 re f", |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100]",
                b"0 0 1 rg 0 0 50 100 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "painted: {:?}", report.warnings());
        assert_eq!(px(&pix, 25, 50), [0, 0, 0, 255], "opaque half paints");
        assert_eq!(px(&pix, 75, 50), WHITE, "transparent half is masked");
    }

    // Covers ISO 32000-1 §11.6.5.2.
    #[test]
    fn smask_none_resets_the_mask() {
        let resources = "/ExtGState << /GS0 << /SMask << /S /Luminosity /G 5 0 R >> >> \
                         /GS1 << /SMask /None >> >>";
        let bytes = small_doc(resources, b"/GS0 gs /GS1 gs 0 0 100 100 re f", |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100]",
                b"1 1 1 rg 0 0 50 100 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty());
        assert_eq!(px(&pix, 75, 50), [0, 0, 0, 255], "/SMask /None unmasks");
    }

    // Covers ISO 32000-1 §11.6.4.3 and §8.4.2.
    #[test]
    fn soft_mask_restores_with_grestore() {
        let bytes = small_doc(smask_resources(), b"q /GS0 gs Q 0 0 100 100 re f", |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100]",
                b"1 1 1 rg 0 0 50 100 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty());
        assert_eq!(px(&pix, 75, 50), [0, 0, 0, 255], "Q drops the mask");
    }

    /// A page painting form 5 under `/ca <outer>`; the form is a
    /// transparency group with the given extra `/Group` entries and its
    /// own `/GS0` (`/ca 1 /CA 1`) resource.
    fn group_doc(outer: &str, group: &str, content: &[u8]) -> Vec<u8> {
        let resources = format!("/ExtGState << /GO << /ca {outer} >> >> /XObject << /Fx 5 0 R >>");
        small_doc(&resources, b"/GO gs /Fx Do", |b| {
            b.stream(
                5,
                &format!(
                    "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
                     /Group << /S /Transparency /CS /DeviceRGB {group} >> \
                     /Resources << /ExtGState << /GS0 << /ca 1 /CA 1 >> >> >>"
                ),
                content,
            );
        })
    }

    /// The group's own `gs` starts from alpha 1 (§11.6.6) and the `/ca` in
    /// force at the `Do` applies once to the composited group (§11.6.4.4):
    /// black at a quarter over white is 191.
    // Covers ISO 32000-1 §11.6.6, §11.6.4.4, §11.4.7 and §11.4.4.
    #[test]
    fn transparency_group_composites_with_the_outer_alpha() {
        let bytes = group_doc("0.25", "", b"/GS0 gs 0 g 0 0 100 100 re f");
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "{:?}", report.warnings());
        assert_eq!(px(&pix, 50, 50), [191, 191, 191, 255]);
    }

    // Covers ISO 32000-1 §11.6.6 and §11.6.4.4.
    #[test]
    fn transparency_group_under_zero_alpha_paints_nothing() {
        let bytes = group_doc("0", "", b"/GS0 gs 0 g 0 0 100 100 re f");
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "{:?}", report.warnings());
        assert_eq!(px(&pix, 50, 50), WHITE);
    }

    /// Nested groups: the inner group's own alpha reset does not undo the
    /// alpha its enclosing group was painted with, and the inner `/ca`
    /// applies to the inner group: black at 0.5 x 0.5 over white is 191.
    // Covers ISO 32000-1 §11.6.6, §11.6.4.4 and §11.4.3.
    #[test]
    fn nested_transparency_groups_multiply_their_alphas() {
        let resources = "/ExtGState << /GO << /ca 0.5 >> >> /XObject << /Fx 5 0 R >>";
        let bytes = small_doc(resources, b"/GO gs /Fx Do", |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
                 /Group << /S /Transparency /CS /DeviceRGB >> \
                 /Resources << /ExtGState << /GI << /ca 0.5 >> >> \
                 /XObject << /Fy 6 0 R >> >>",
                b"/GI gs /Fy Do",
            );
            b.stream(
                6,
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
                 /Group << /S /Transparency /CS /DeviceRGB >> \
                 /Resources << /ExtGState << /GS0 << /ca 1 >> >> >>",
                b"/GS0 gs 0 g 0 0 100 100 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "{:?}", report.warnings());
        let [r, g, b, a] = px(&pix, 50, 50);
        assert!((191..=192).contains(&r), "red {r}");
        assert_eq!([g, b, a], [r, r, 255]);
    }

    /// A non-isolated group blends against the page it sits on: a Multiply
    /// inside it over the page's blue paints black. An isolated group
    /// starts from a transparent backdrop and passes the yellow through.
    // Covers ISO 32000-1 §11.6.6, §11.4.7, §11.3.5, §11.4.4, §11.4.5 and §8.10.3.
    #[test]
    fn non_isolated_group_blends_with_the_page_and_isolated_does_not() {
        let doc = |group: &str| {
            small_doc(
                "/XObject << /Fx 5 0 R >>",
                b"0 0 1 rg 0 0 100 100 re f /Fx Do",
                |b| {
                    b.stream(
                        5,
                        &format!(
                            "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
                             /Group << /S /Transparency {group} >> \
                             /Resources << /ExtGState << /GM << /BM /Multiply >> >> >>"
                        ),
                        b"/GM gs 1 1 0 rg 0 0 100 100 re f",
                    );
                },
            )
        };
        let (pix, report) = render_reporting(doc(""));
        assert!(report.is_empty(), "{:?}", report.warnings());
        assert_eq!(px(&pix, 50, 50), BLACK, "multiplied against the page");
        let (pix, report) = render_reporting(doc("/I true"));
        assert!(report.is_empty(), "{:?}", report.warnings());
        assert_eq!(
            px(&pix, 50, 50),
            [255, 255, 0, 255],
            "nothing to multiply against"
        );
    }

    /// An annotation appearance stream with `/Group` is a transparency
    /// group too, non-isolated over the page: its Multiply sees the page.
    // Covers ISO 32000-1 §11.6.6 and §12.5.5.
    #[test]
    fn annotation_appearance_group_blends_with_the_page() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] \
             /Contents 4 0 R /Annots [10 0 R] >>",
        );
        b.stream(4, "", b"0 0 1 rg 0 0 100 100 re f");
        b.object(
            10,
            "<< /Type /Annot /Subtype /Stamp /Rect [0 0 100 100] /AP << /N 20 0 R >> >>",
        );
        b.stream(
            20,
            "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
             /Group << /S /Transparency >> \
             /Resources << /ExtGState << /GM << /BM /Multiply >> >> >>",
            b"/GM gs 1 1 0 rg 0 0 100 100 re f",
        );
        let (pix, report) = render_reporting(b.build(1));
        assert!(report.is_empty(), "{:?}", report.warnings());
        assert_eq!(px(&pix, 50, 50), BLACK);
    }

    /// `/K true` is not implemented: the group paints as a plain group and
    /// the report says so. `/I true` is exact (the group renders onto a
    /// transparent backdrop) and reports nothing.
    // Covers ISO 32000-1 §11.6.6, §11.4.6 and §11.4.5.
    #[test]
    fn knockout_group_reports_and_isolated_group_does_not() {
        let bytes = group_doc("1", "/K true", b"0 g 0 0 100 100 re f");
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 50, 50), BLACK);
        assert_eq!(
            drops(&report),
            vec![(SkippedKind::Knockout, SkipReason::Unsupported, 1)]
        );

        let bytes = group_doc("1", "/I true", b"0 g 0 0 100 100 re f");
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 50, 50), BLACK);
        assert!(report.is_empty(), "{:?}", report.warnings());
    }

    /// A form without `/Group` is not a group: alpha stays per primitive,
    /// so its own `gs` back to 1 paints solid.
    // Covers ISO 32000-1 §11.6.4.4.
    #[test]
    fn plain_form_keeps_alpha_per_primitive() {
        let resources = "/ExtGState << /GO << /ca 0.25 >> >> /XObject << /Fx 5 0 R >>";
        let bytes = small_doc(resources, b"/GO gs /Fx Do", |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
                 /Resources << /ExtGState << /GS0 << /ca 1 >> >> >>",
                b"/GS0 gs 0 g 0 0 100 100 re f",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "{:?}", report.warnings());
        assert_eq!(px(&pix, 50, 50), BLACK);
    }

    /// Only the Transparency group subtype is defined: a `/Group` whose
    /// `/S` names anything else is a plain form, so the outer `/ca 0.25`
    /// is overridden per primitive by the form's own `gs` back to 1.
    // Covers ISO 32000-1 §8.10.3.
    #[test]
    fn group_with_an_unknown_subtype_is_a_plain_form() {
        let bytes = small_doc(
            "/ExtGState << /GO << /ca 0.25 >> >> /XObject << /Fx 5 0 R >>",
            b"/GO gs /Fx Do",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
                     /Group << /S /Other >> \
                     /Resources << /ExtGState << /GS0 << /ca 1 >> >> >>",
                    b"/GS0 gs 0 g 0 0 100 100 re f",
                );
            },
        );
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "{:?}", report.warnings());
        assert_eq!(px(&pix, 50, 50), BLACK);
    }

    /// A Luminosity group painting white over the left half of the page
    /// (black backdrop right), with the given `/TR` entry ("" for none).
    fn smask_transfer_doc(tr: &str, extra: impl FnOnce(&mut PdfBuilder)) -> Vec<u8> {
        let resources =
            format!("/ExtGState << /GS0 << /SMask << /S /Luminosity /G 5 0 R {tr} >> >> >>");
        small_doc(&resources, b"/GS0 gs 0 0 100 100 re f", |b| {
            b.stream(
                5,
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100]",
                b"1 1 1 rg 0 0 50 100 re f",
            );
            extra(b);
        })
    }

    // Covers ISO 32000-1 §11.5.3 and §11.6.5.2.
    #[test]
    fn inverting_exponential_transfer_flips_the_mask() {
        // /TR is 1 − x (type 2): the white half's mask byte 255 maps to 0
        // (shows the page), the black backdrop's 0 maps to 255 (paints).
        // Exactly the un-transferred test with the halves swapped.
        let tr = "/TR << /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>";
        let (pix, report) = render_reporting(smask_transfer_doc(tr, |_| {}));
        assert!(report.is_empty(), "an applied transfer is not a drop");
        assert_eq!(px(&pix, 25, 50), WHITE, "inverted mask hides the fill");
        assert_eq!(px(&pix, 75, 50), BLACK, "inverted backdrop paints");
    }

    // Covers ISO 32000-1 §11.6.5.2.
    #[test]
    fn inverting_calculator_transfer_flips_the_mask() {
        // The same inversion as a type-4 program.
        let bytes = smask_transfer_doc("/TR 6 0 R", |b| {
            b.stream(
                6,
                "/FunctionType 4 /Domain [0 1] /Range [0 1]",
                b"{ 1 exch sub }",
            );
        });
        let (pix, report) = render_reporting(bytes);
        assert!(report.is_empty(), "an applied transfer is not a drop");
        assert_eq!(px(&pix, 25, 50), WHITE, "inverted mask hides the fill");
        assert_eq!(px(&pix, 75, 50), BLACK, "inverted backdrop paints");
    }

    // Covers ISO 32000-1 §11.6.5.2.
    #[test]
    fn identity_and_default_transfers_match_an_absent_one() {
        // /TR /Identity and /TR /Default are byte-for-byte the no-/TR
        // render, and none of the three is a drop.
        let (base, report) = render_reporting(smask_transfer_doc("", |_| {}));
        assert!(report.is_empty());
        assert_eq!(px(&base, 25, 50), BLACK, "unmasked half paints");
        assert_eq!(px(&base, 75, 50), WHITE, "masked half shows the page");
        for tr in ["/TR /Identity", "/TR /Default"] {
            let (pix, report) = render_reporting(smask_transfer_doc(tr, |_| {}));
            assert!(report.is_empty(), "{tr} is not a drop");
            assert_eq!(pix, base, "{tr} must render byte-for-byte as absent");
        }
    }

    // Covers ISO 32000-1 §11.6.5.2.
    #[test]
    fn unloadable_transfer_stays_reported_as_identity() {
        // A /TR that is no function still reports a dropped soft-mask
        // feature and the mask applies un-transferred.
        let (pix, report) = render_reporting(smask_transfer_doc("/TR /Bogus", |_| {}));
        assert_eq!(
            drops(&report),
            vec![(SkippedKind::SoftMask, SkipReason::Unsupported, 1)],
        );
        assert_eq!(px(&pix, 25, 50), BLACK, "mask still applies as identity");
        assert_eq!(px(&pix, 75, 50), WHITE, "masked half shows the page");
    }

    // Covers ISO 32000-1 §8.9.6.1 and §8.9.6.3.
    #[test]
    fn stencil_mask_stream_hides_where_it_is_one() {
        // A /Mask stencil whose top half is all ones: those samples of the
        // black base image are not painted (§8.9.6.4).
        let mut mask = [0u8; 8]; // 8 rows x 8 one-BIT samples = 1 byte/row
        mask[..4].fill(0xFF); // stencil rows are top-first
        let bytes = small_doc(
            "/XObject << /Im0 5 0 R >>",
            b"q 100 0 0 100 0 0 cm /Im0 Do Q",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Image /Width 8 /Height 8 \
                     /BitsPerComponent 8 /ColorSpace /DeviceGray /Mask 6 0 R",
                    &[0x00; 64],
                );
                b.stream(
                    6,
                    "/Type /XObject /Subtype /Image /ImageMask true \
                     /Width 8 /Height 8 /BitsPerComponent 1",
                    &mask,
                );
            },
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 50, 25), WHITE, "mask=1 rows stay unpainted");
        assert_eq!(px(&pix, 50, 75), [0, 0, 0, 255], "mask=0 rows paint");
        assert!(report.is_empty(), "an applied stencil mask is not a drop");
    }

    // Covers ISO 32000-1 §8.9.6.1 and §8.9.6.4.
    #[test]
    fn color_key_mask_hides_matching_samples() {
        // /Mask [0 32]: the dark half of a two-tone gray image becomes
        // transparent, the light half paints.
        let mut samples = [0u8; 64];
        for row in samples.chunks_mut(8) {
            row[4..].fill(0xC0);
        }
        let bytes = small_doc(
            "/XObject << /Im0 5 0 R >>",
            b"q 100 0 0 100 0 0 cm /Im0 Do Q",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Image /Width 8 /Height 8 \
                     /BitsPerComponent 8 /ColorSpace /DeviceGray /Mask [0 32]",
                    &samples,
                );
            },
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 25, 50), WHITE, "keyed-out samples are transparent");
        assert_eq!(px(&pix, 75, 50), [192, 192, 192, 255], "others paint");
        assert!(report.is_empty(), "an applied color key is not a drop");
    }

    // Covers ISO 32000-1 §11.2, §11.3.5, §11.6.2, §11.6.3 and §8.4.5.
    #[test]
    fn multiply_blend_darkens_the_overlap() {
        // A red square, then a blue square multiplied over it: the overlap
        // multiplies to black, the blue-only region lands on white where
        // Multiply degenerates to Normal, and the red-only region is
        // untouched. Painting the overlap plain blue is the pre-blend bug.
        let resources = "/ExtGState << /GS0 << /BM /Multiply >> >>";
        let content = b"1 0 0 rg 0 0 60 60 re f /GS0 gs 0 0 1 rg 30 30 60 60 re f";
        let (pix, report) = render_reporting(small_doc(resources, content, |_| {}));
        assert!(report.is_empty(), "separable blends are not drops");
        assert_eq!(
            px(&pix, 45, 55),
            [0, 0, 0, 255],
            "overlap multiplies to black"
        );
        assert_eq!(
            px(&pix, 75, 15),
            [0, 0, 255, 255],
            "blue over white stays blue"
        );
        assert_eq!(px(&pix, 10, 89), RED, "red-only region untouched");
    }

    // Covers ISO 32000-1 §11.3.5, §11.6.3 and §8.4.5.
    #[test]
    fn blend_mode_array_takes_the_first_recognized_name() {
        let resources = "/ExtGState << /GS0 << /BM [/Multiply /Normal] >> >>";
        let content = b"1 0 0 rg 0 0 60 60 re f /GS0 gs 0 0 1 rg 30 30 60 60 re f";
        let (pix, report) = render_reporting(small_doc(resources, content, |_| {}));
        assert!(report.is_empty());
        assert_eq!(px(&pix, 45, 55), [0, 0, 0, 255], "array form blends too");
    }

    // Covers ISO 32000-1 §11.3.5.
    #[test]
    fn screen_blend_lightens_the_overlap() {
        // Screen of red and blue is magenta: 1-(1-r)(1-b) per channel.
        let resources = "/ExtGState << /GS0 << /BM /Screen >> >>";
        let content = b"1 0 0 rg 0 0 60 60 re f /GS0 gs 0 0 1 rg 30 30 60 60 re f";
        let (pix, report) = render_reporting(small_doc(resources, content, |_| {}));
        assert!(report.is_empty());
        assert_eq!(px(&pix, 45, 55), [255, 0, 255, 255], "screen makes magenta");
    }

    // Covers ISO 32000-1 §11.6.4.2, §11.6.5, §11.6.5.3, §8.9.5.1 and §8.9.6.1.
    #[test]
    fn image_soft_mask_applies_per_sample_alpha() {
        // A solid black image whose /SMask is transparent on its left half
        // and opaque on its right: the left half shows the page, the right
        // half paints, and nothing is a drop anymore.
        let mut smask = [0u8; 64];
        for row in smask.chunks_mut(8) {
            row[4..].fill(0xFF);
        }
        let bytes = small_doc(
            "/XObject << /Im0 5 0 R >>",
            b"q 100 0 0 100 0 0 cm /Im0 Do Q",
            |b| {
                b.stream(
                    5,
                    "/Type /XObject /Subtype /Image /Width 8 /Height 8 \
                     /BitsPerComponent 8 /ColorSpace /DeviceGray /SMask 6 0 R",
                    &[0x00; 64],
                );
                b.stream(
                    6,
                    "/Type /XObject /Subtype /Image /Width 8 /Height 8 \
                     /BitsPerComponent 8 /ColorSpace /DeviceGray",
                    &smask,
                );
            },
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 25, 50), WHITE, "masked-out half shows the page");
        assert_eq!(px(&pix, 75, 50), [0, 0, 0, 255], "kept half paints");
        assert!(report.is_empty(), "an applied mask is not a drop");
    }

    // Covers ISO 32000-1 §12.5.2, §12.5.5, §12.5.6 and §12.5.6.12.
    #[test]
    fn annotation_normal_appearance_paints_onto_rect() {
        // A stamp whose /AP /N fills its whole /BBox red must paint the
        // whole /Rect red: BBox [0 0 10 10] scales 4x onto Rect [20 20 60
        // 60], user y 20..60 = device y 40..80 on a 100pt page. The report
        // stays empty — a painted annotation is not a drop.
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R \
             /Annots [5 0 R] >>",
        );
        b.stream(4, "", b"");
        b.object(
            5,
            "<< /Type /Annot /Subtype /Stamp /Rect [20 20 60 60] /AP << /N 8 0 R >> >>",
        );
        b.stream(
            8,
            "/Type /XObject /Subtype /Form /BBox [0 0 10 10]",
            b"1 0 0 rg 0 0 10 10 re f",
        );
        let (pix, report) = render_reporting(b.build(1));
        assert_eq!(px(&pix, 40, 60), RED, "the appearance must fill the rect");
        assert_eq!(px(&pix, 10, 50), WHITE, "outside the rect stays clear");
        assert!(
            report.is_empty(),
            "a painted annotation is not a drop: {:?}",
            report.warnings()
        );
    }

    /// One page, 100pt square, whose `/Annots` array holds `annots` (raw
    /// object bodies added from object number 10 up) — the appearance
    /// streams they reference are given as `(num, dict_extra, content)`.
    fn annots_doc(annots: &[&str], streams: &[(u32, &str, &[u8])]) -> Vec<u8> {
        annots_doc_over(b"", annots, streams)
    }

    /// A one-page document whose page content is `content`, carrying the
    /// annotation dictionaries `annots` as objects 10, 11, ... and the extra
    /// `streams`.
    fn annots_doc_over(content: &[u8], annots: &[&str], streams: &[(u32, &str, &[u8])]) -> Vec<u8> {
        annots_doc_page("", content, annots, streams)
    }

    /// [`annots_doc_over`] with `page_extra` spliced into the page
    /// dictionary, for a `/Rotate` or other page-level entry.
    fn annots_doc_page(
        page_extra: &str,
        content: &[u8],
        annots: &[&str],
        streams: &[(u32, &str, &[u8])],
    ) -> Vec<u8> {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        let refs: Vec<String> = (0..annots.len())
            .map(|i| format!("{} 0 R", 10 + i))
            .collect();
        b.object(
            3,
            &format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R \
                 {page_extra} /Annots [{}] >>",
                refs.join(" ")
            ),
        );
        b.stream(4, "", content);
        for (i, body) in annots.iter().enumerate() {
            b.object(10 + i as u32, body);
        }
        for (num, dict, content) in streams {
            b.stream(*num, dict, content);
        }
        b.build(1)
    }

    // Covers ISO 32000-1 §12.5.3, §12.5.6, §12.5.6.14 and §12.5.6.5.
    #[test]
    fn invisible_and_apless_annotations_stay_silent() {
        // A hidden stamp, a Link with no /AP, and a Popup: none paints,
        // none is a drop.
        let bytes = annots_doc(
            &[
                "<< /Type /Annot /Subtype /Stamp /Rect [20 20 60 60] /F 2 /AP << /N 20 0 R >> >>",
                "<< /Type /Annot /Subtype /Link /Rect [0 0 10 10] >>",
                "<< /Type /Annot /Subtype /Popup /Rect [20 20 60 60] /AP << /N 20 0 R >> >>",
            ],
            &[(
                20,
                "/Type /XObject /Subtype /Form /BBox [0 0 10 10]",
                b"1 0 0 rg 0 0 10 10 re f",
            )],
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 40, 60), WHITE, "nothing may paint");
        assert!(report.is_empty(), "none of these is a drop");
    }

    // Covers ISO 32000-1 §12.5.6.8.
    #[test]
    fn square_and_circle_annotations_without_appearance_are_drawn() {
        // A Square with a red 4-unit /Border and a blue /IC: the border band
        // lies inside the Rect (user x 10..14), the interior is blue, the
        // page outside stays white. A Circle inscribes its ellipse in the
        // Rect: the centre is blue, the Rect's corner stays white, and the
        // 2-unit /BS border band at the bottom edge is red. Neither is a
        // drop: the appearance comes from the annotation's own entries.
        let bytes = annots_doc(
            &[
                "<< /Type /Annot /Subtype /Square /Rect [10 10 50 50] /C [1 0 0] /IC [0 0 1] \
                 /Border [0 0 4] >>",
                "<< /Type /Annot /Subtype /Circle /Rect [60 60 90 90] /C [1 0 0] /IC [0 0 1] \
                 /BS << /W 2 >> >>",
            ],
            &[],
        );
        const BLUE: [u8; 4] = [0, 0, 255, 255];
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 30, 70), BLUE, "square interior");
        assert_eq!(px(&pix, 12, 70), RED, "square border band inside the rect");
        assert_eq!(px(&pix, 5, 70), WHITE, "outside the square's rect");
        assert_eq!(px(&pix, 75, 25), BLUE, "circle centre");
        assert_eq!(
            px(&pix, 62, 38),
            WHITE,
            "the ellipse leaves the rect corner clear"
        );
        assert_eq!(
            px(&pix, 75, 38),
            RED,
            "circle border band at the bottom edge"
        );
        // The band's outer boundary runs through this pixel. The ellipse
        // reaches the rasterizer as the chords `flatten_cubic` produced, and
        // a chord across a near-horizontal arc lies above it, so a sliver of
        // page is left uncovered and shows through the red.
        let [r, g, b, _] = px(&pix, 75, 39);
        assert_eq!(r, 255, "the band's outer pixel is still red");
        assert!(g < 32 && b < 32, "only a sliver of page shows: {g}, {b}");
        assert!(
            report.is_empty(),
            "a synthesized appearance is not a drop: {:?}",
            report.warnings()
        );
    }

    // Covers ISO 32000-1 §12.5.6.7.
    #[test]
    fn line_annotations_without_appearance_are_drawn() {
        // Top: a red 4-unit line along user y 20 paints its band and nothing
        // above it. Middle: a 2-unit line whose /LE ends in a ClosedArrow
        // filled with /IC has a blue interior near the tip and clear page
        // beside the arrow. Bottom: a producer wrote /Rect [0 0 0 0] (pdf.js
        // annotation-line-without-appearance-empty-Rect.pdf); the line is
        // still drawn where /L puts it.
        let bytes = annots_doc(
            &[
                "<< /Type /Annot /Subtype /Line /Rect [0 0 100 100] /L [10 20 90 20] /C [1 0 0] \
                 /Border [0 0 4] >>",
                "<< /Type /Annot /Subtype /Line /Rect [0 0 100 100] /L [10 60 90 60] /C [1 0 0] \
                 /IC [0 0 1] /BS << /W 2 >> /LE [/None /ClosedArrow] >>",
                "<< /Type /Annot /Subtype /Line /Rect [0 0 0 0] /L [10 90 90 90] /C [0 0 1] \
                 /Border [0 0 4] >>",
            ],
            &[],
        );
        const BLUE: [u8; 4] = [0, 0, 255, 255];
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 50, 80), RED, "the line's band");
        assert_eq!(px(&pix, 50, 74), WHITE, "above the band");
        assert_eq!(px(&pix, 80, 40), BLUE, "inside the closed arrowhead");
        assert_eq!(px(&pix, 84, 33), WHITE, "beside the arrowhead");
        assert_eq!(
            px(&pix, 50, 10),
            BLUE,
            "a line with an empty /Rect still paints"
        );
        assert!(
            report.is_empty(),
            "a synthesized appearance is not a drop: {:?}",
            report.warnings()
        );
    }

    // Covers ISO 32000-1 §12.5.6.9.
    #[test]
    fn polygon_and_polyline_annotations_without_appearance_are_drawn() {
        // Left: a Polygon whose /Vertices give a triangle, red 2-unit border,
        // blue /IC interior: the centroid is blue, the closing edge from the
        // last vertex back to the first is red, the page beside it white.
        // Right: a PolyLine through three points with /LE [/None /Square]
        // and no /IC: its second segment paints red, the square ending at
        // the last vertex is outlined, and nothing closes it back to the
        // start.
        let bytes = annots_doc(
            &[
                "<< /Type /Annot /Subtype /Polygon /Rect [0 0 50 100] /Vertices [10 10 40 10 25 40] \
                 /C [1 0 0] /IC [0 0 1] /BS << /W 2 >> >>",
                "<< /Type /Annot /Subtype /PolyLine /Rect [50 0 100 100] \
                 /Vertices [60 60 60 90 90 90] /C [1 0 0] /BS << /W 2 >> /LE [/None /Square] >>",
            ],
            &[],
        );
        const BLUE: [u8; 4] = [0, 0, 255, 255];
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 25, 80), BLUE, "polygon interior");
        assert_eq!(px(&pix, 25, 90), RED, "the closing edge along y 10");
        assert_eq!(px(&pix, 45, 75), WHITE, "beside the polygon");
        assert_eq!(
            px(&pix, 75, 10),
            RED,
            "the polyline's second segment along y 90"
        );
        assert_eq!(px(&pix, 75, 25), WHITE, "the polyline is not closed");
        assert_eq!(
            px(&pix, 96, 10),
            RED,
            "the square ending's right edge at the last vertex"
        );
        assert!(
            report.is_empty(),
            "a synthesized appearance is not a drop: {:?}",
            report.warnings()
        );
    }

    // Covers ISO 32000-1 §12.5.6.13.
    #[test]
    fn ink_annotations_without_appearance_are_drawn() {
        // Three paths in one /InkList: a horizontal stroke along user y 30,
        // one bent like an L, and a single point; the strokes paint in /C at
        // the /BS width, the point becomes a round dot of that width, the
        // page between them stays white, and an unnormalized /Rect (pdf.js
        // annotation-ink-without-appearance.pdf writes x1 < x0) does not
        // matter because the appearance is placed by its own box.
        let bytes = annots_doc(
            &[
                "<< /Type /Annot /Subtype /Ink /Rect [90 90 10 10] /C [1 0 0] /BS << /W 4 >> \
                 /InkList [[10 30 50 30] [60 60 60 90 90 90] [20 80]] >>",
            ],
            &[],
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 30, 70), RED, "the horizontal stroke along y 30");
        assert_eq!(px(&pix, 60, 25), RED, "the L's vertical leg along x 60");
        assert_eq!(px(&pix, 75, 10), RED, "the L's horizontal leg along y 90");
        assert_eq!(px(&pix, 20, 20), RED, "the single point as a dot");
        assert_eq!(px(&pix, 30, 50), WHITE, "between the strokes");
        assert!(
            report.is_empty(),
            "a synthesized appearance is not a drop: {:?}",
            report.warnings()
        );
    }

    // Covers ISO 32000-1 §12.5.6.10.
    #[test]
    fn text_markup_annotations_without_appearance_are_drawn() {
        // Four markups on separate lines of the page, each one /QuadPoints
        // quadrilateral written upper edge first as writers emit it: the
        // Highlight fills its quad in yellow and multiplies over the black
        // page content under it, the Underline strokes along the bottom edge
        // of its quad, the StrikeOut through its middle, the Squiggly
        // zigzags along its bottom; where nothing is drawn the quads stay
        // white.
        let bytes = annots_doc_over(
            b"0 g 20 82 5 6 re f",
            &[
                "<< /Type /Annot /Subtype /Highlight /Rect [10 80 40 90] /C [1 1 0] \
                 /QuadPoints [10 90 40 90 10 80 40 80] >>",
                "<< /Type /Annot /Subtype /Underline /Rect [10 60 40 70] /C [0 0 1] \
                 /QuadPoints [10 70 40 70 10 60 40 60] >>",
                "<< /Type /Annot /Subtype /StrikeOut /Rect [10 40 40 49] /C [1 0 0] \
                 /QuadPoints [10 49 40 49 10 40 40 40] >>",
                "<< /Type /Annot /Subtype /Squiggly /Rect [10 20 40 30] /C [0 1 0] \
                 /QuadPoints [10 30 40 30 10 20 40 20] >>",
            ],
            &[],
        );
        const YELLOW: [u8; 4] = [255, 255, 0, 255];
        const BLACK: [u8; 4] = [0, 0, 0, 255];
        const BLUE: [u8; 4] = [0, 0, 255, 255];
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 15, 15), YELLOW, "the highlight over white");
        assert_eq!(
            px(&pix, 22, 15),
            BLACK,
            "the highlight multiplies over the page content"
        );
        assert_eq!(
            px(&pix, 25, 39),
            BLUE,
            "the underline along the quad's bottom edge"
        );
        assert_eq!(px(&pix, 25, 35), WHITE, "the underlined quad's middle");
        assert_eq!(px(&pix, 25, 55), RED, "the strike-out through the middle");
        assert_eq!(px(&pix, 25, 58), WHITE, "below the strike-out");
        assert_ne!(px(&pix, 11, 78), WHITE, "the squiggle along the bottom");
        assert_eq!(px(&pix, 25, 75), WHITE, "the squiggly quad's middle");
        assert!(
            report.is_empty(),
            "a synthesized appearance is not a drop: {:?}",
            report.warnings()
        );
    }

    // Covers ISO 32000-1 §12.5.6.2.
    #[test]
    fn constant_opacity_applies_to_synthesized_appearances_only() {
        // Table 170's /CA is folded into an appearance pdfboss builds from
        // the annotation's own entries: the borderless red Square without
        // /AP blends half-way into the white page. It shall not be used when
        // the annotation carries an appearance stream, so the Square whose
        // /AP paints solid red stays solid red.
        let bytes = annots_doc(
            &[
                "<< /Type /Annot /Subtype /Square /Rect [10 10 40 40] /IC [1 0 0] \
                 /Border [0 0 0] /CA 0.5 >>",
                "<< /Type /Annot /Subtype /Square /Rect [60 60 90 90] /IC [1 0 0] \
                 /Border [0 0 0] /CA 0.5 /AP << /N 20 0 R >> >>",
            ],
            &[(
                20,
                "/Type /XObject /Subtype /Form /BBox [0 0 30 30]",
                b"1 0 0 rg 0 0 30 30 re f",
            )],
        );
        let (pix, report) = render_reporting(bytes);
        let blended = px(&pix, 25, 75);
        assert_eq!(blended[0], 255, "the synthesized square keeps full red");
        assert!(
            (120..=135).contains(&blended[1]) && blended[1] == blended[2],
            "the synthesized square is half transparent: {blended:?}"
        );
        assert_eq!(px(&pix, 75, 25), RED, "the /AP appearance ignores /CA");
        assert!(report.is_empty(), "no drop: {:?}", report.warnings());
    }

    // Covers ISO 32000-1 §12.5.3.
    #[test]
    fn invisible_flag_hides_only_unknown_annotation_types() {
        // Table 165 bit 1 applies to annotations outside the standard types:
        // the /Foo with Invisible set paints nothing, the /Foo without it
        // paints its appearance, and a standard /Stamp paints despite the
        // bit. None is a drop.
        let bytes = annots_doc(
            &[
                "<< /Type /Annot /Subtype /Foo /Rect [10 10 30 30] /F 1 /AP << /N 20 0 R >> >>",
                "<< /Type /Annot /Subtype /Foo /Rect [60 60 80 80] /F 0 /AP << /N 20 0 R >> >>",
                "<< /Type /Annot /Subtype /Stamp /Rect [10 60 30 80] /F 1 /AP << /N 20 0 R >> >>",
            ],
            &[(
                20,
                "/Type /XObject /Subtype /Form /BBox [0 0 20 20]",
                b"1 0 0 rg 0 0 20 20 re f",
            )],
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(
            px(&pix, 20, 80),
            WHITE,
            "an unknown type with Invisible set"
        );
        assert_eq!(
            px(&pix, 70, 30),
            RED,
            "an unknown type with Invisible clear"
        );
        assert_eq!(px(&pix, 20, 30), RED, "a standard type ignores Invisible");
        assert!(report.is_empty(), "no drop: {:?}", report.warnings());
    }

    // Covers ISO 32000-1 §12.5.3.
    #[test]
    fn no_rotate_annotations_stay_upright_on_a_rotated_page() {
        // A /Rotate 90 page turns clockwise, so user (x, y) lands at device
        // (y, x). Both annotations use an appearance that paints only the
        // upper half of its box red. The one with NoRotate (bit 5) keeps its
        // upper-left corner, user (10, 80), at device (80, 10) and stands
        // upright there: red in device x 80..100, y 10..30, nothing below,
        // and nothing where the page rotation would have put it. The one
        // without the flag turns with the page: its red half lies at device
        // x 60..80, y 50..70.
        let bytes = annots_doc_page(
            "/Rotate 90",
            b"",
            &[
                "<< /Type /Annot /Subtype /Stamp /Rect [10 40 30 80] /F 16 /AP << /N 20 0 R >> >>",
                "<< /Type /Annot /Subtype /Stamp /Rect [50 40 70 80] /AP << /N 20 0 R >> >>",
            ],
            &[(
                20,
                "/Type /XObject /Subtype /Form /BBox [0 0 20 40]",
                b"1 0 0 rg 0 20 20 20 re f",
            )],
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(
            px(&pix, 90, 20),
            RED,
            "the NoRotate appearance stands upright"
        );
        assert_eq!(px(&pix, 90, 40), WHITE, "its lower half is unpainted");
        assert_eq!(px(&pix, 70, 20), WHITE, "it did not turn with the page");
        assert_eq!(
            px(&pix, 70, 60),
            RED,
            "the plain annotation turned with the page"
        );
        assert_eq!(px(&pix, 50, 60), WHITE, "its lower half is unpainted");
        assert!(report.is_empty(), "no drop: {:?}", report.warnings());
    }

    // Covers ISO 32000-1 §12.5.4 and §12.5.6.5.
    #[test]
    fn link_borders_without_appearance_follow_the_border_style() {
        // Links carry no appearance of their own; their border comes from
        // /Border or /BS in the /C colour, drawn inside /Rect. Top-left: a
        // 2-unit solid red band inside the rect, white interior. Top-right:
        // /C with neither /Border nor /BS paints nothing, as Acrobat and
        // pdf.js do. Bottom-left: /BS style U is a 2-unit line along the
        // bottom edge and nothing up the sides. Bottom-right: a /Border width
        // wider than half the rect falls back to 1 unit. Middle: the /Border
        // corner radii round the corner away while the edge stays.
        let bytes = annots_doc(
            &[
                "<< /Type /Annot /Subtype /Link /Rect [10 60 40 90] /C [1 0 0] /Border [0 0 2] >>",
                "<< /Type /Annot /Subtype /Link /Rect [60 60 90 90] /C [0 0 1] >>",
                "<< /Type /Annot /Subtype /Link /Rect [10 10 40 40] /C [0 1 0] /BS << /W 2 /S /U >> >>",
                "<< /Type /Annot /Subtype /Link /Rect [60 10 90 40] /C [0 0 1] /Border [0 0 112] >>",
                "<< /Type /Annot /Subtype /Link /Rect [42 44 58 56] /C [1 0 0] /Border [5 5 2] >>",
            ],
            &[],
        );
        const GREEN: [u8; 4] = [0, 255, 0, 255];
        const BLUE: [u8; 4] = [0, 0, 255, 255];
        let (pix, report) = render_reporting(bytes);
        assert_eq!(
            px(&pix, 11, 25),
            RED,
            "the solid border band inside the rect"
        );
        assert_eq!(px(&pix, 25, 25), WHITE, "the solid border's interior");
        assert_eq!(px(&pix, 61, 25), WHITE, "no border entry, no border");
        assert_eq!(px(&pix, 25, 89), GREEN, "the U style along the bottom edge");
        assert_eq!(
            px(&pix, 11, 75),
            WHITE,
            "the U style leaves the sides clear"
        );
        assert_eq!(
            px(&pix, 60, 75),
            BLUE,
            "an oversized width falls back to 1 unit"
        );
        assert_eq!(px(&pix, 75, 75), WHITE, "and leaves the interior clear");
        assert_eq!(px(&pix, 42, 55), WHITE, "the rounded corner is cut away");
        assert_eq!(px(&pix, 50, 55), RED, "the edge between the corners stays");
        assert!(report.is_empty(), "no drop: {:?}", report.warnings());
    }

    // Covers ISO 32000-1 §12.5.5, §12.5.6, §12.5.6.19, §12.7.4, §12.7.4.2, §12.7.4.2.3 and §12.7.4.2.4.
    #[test]
    fn appearance_state_dictionary_selects_by_as() {
        // /N is a dictionary of states: /AS picks /On (red). The /Off
        // stream would paint green — a wrong selection is visible.
        let on = "<< /Type /Annot /Subtype /Widget /Rect [20 20 60 60] /AS /On \
                  /AP << /N << /On 20 0 R /Off 21 0 R >> >> >>";
        let streams: &[(u32, &str, &[u8])] = &[
            (
                20,
                "/Type /XObject /Subtype /Form /BBox [0 0 10 10]",
                b"1 0 0 rg 0 0 10 10 re f",
            ),
            (
                21,
                "/Type /XObject /Subtype /Form /BBox [0 0 10 10]",
                b"0 1 0 rg 0 0 10 10 re f",
            ),
        ];
        let (pix, report) = render_reporting(annots_doc(&[on], streams));
        assert_eq!(px(&pix, 40, 60), RED, "/AS /On must select the red state");
        assert!(report.is_empty());

        // /AS naming a state that does not exist is a declared appearance
        // lost, and must be reported.
        let missing = "<< /Type /Annot /Subtype /Widget /Rect [20 20 60 60] /AS /Nope \
                       /AP << /N << /On 20 0 R /Off 21 0 R >> >> >>";
        let (pix, report) = render_reporting(annots_doc(&[missing], streams));
        assert_eq!(px(&pix, 40, 60), WHITE);
        assert_eq!(
            drops(&report),
            vec![(SkippedKind::Annotation, SkipReason::Missing, 1)],
        );
    }

    // Covers ISO 32000-1 §12.5.5 and §12.5.6.12.
    #[test]
    fn appearance_matrix_is_normalized_by_the_rect_fit() {
        // §12.5.5: the form /Matrix participates in the bbox-to-rect fit,
        // so a pure translation cancels out — the appearance lands exactly
        // where the untranslated one does. An implementation that applied
        // /Matrix as a plain CTM would shift the content out of the rect.
        let bytes = annots_doc(
            &["<< /Type /Annot /Subtype /Stamp /Rect [20 20 60 60] /AP << /N 20 0 R >> >>"],
            &[(
                20,
                "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Matrix [1 0 0 1 500 0]",
                b"1 0 0 rg 0 0 10 10 re f",
            )],
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 40, 60), RED, "translation must cancel in the fit");
        assert!(report.is_empty());
    }

    // Covers ISO 32000-1 §12.5.5 and §12.5.6.12.
    #[test]
    fn unreadable_appearance_stream_is_reported() {
        // The declared appearance names a filter nobody decodes: the
        // annotation is genuinely lost and the report must say so.
        let bytes = annots_doc(
            &["<< /Type /Annot /Subtype /Stamp /Rect [20 20 60 60] /AP << /N 20 0 R >> >>"],
            &[(
                20,
                "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Filter /NoSuchFilter",
                b"1 0 0 rg 0 0 10 10 re f",
            )],
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 40, 60), WHITE);
        assert_eq!(
            drops(&report),
            vec![(
                SkippedKind::Annotation,
                SkipReason::UnsupportedFilter("NoSuchFilter".into()),
                1
            )],
        );
    }

    // Covers ISO 32000-1 §12.5.5 and §12.5.6.12.
    #[test]
    fn non_dictionary_ap_is_reported() {
        // /AP is declared but is not a dictionary: the annotation declared
        // an appearance and lost it, which must be reported — only an
        // absent /AP declares nothing and stays silent.
        let bytes = annots_doc(
            &["<< /Type /Annot /Subtype /Stamp /Rect [20 20 60 60] /AP [1 2 3] >>"],
            &[],
        );
        let (pix, report) = render_reporting(bytes);
        assert_eq!(px(&pix, 40, 60), WHITE);
        assert_eq!(
            drops(&report),
            vec![(SkippedKind::Annotation, SkipReason::Missing, 1)],
        );
    }

    // Covers ISO 32000-1 §8.3.2.2.
    #[test]
    fn rotate_90_swaps_dimensions_and_spins_content() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] \
             /Rotate 90 /Contents 4 0 R >>",
        );
        b.stream(4, "", b"1 0 0 rg 0 0 10 10 re f");
        let pix = render(b.build(1), 1.0);
        assert_eq!((pix.width, pix.height), (200, 100));
        // The page's bottom-left corner rect appears top-left after the
        // clockwise rotation.
        assert_eq!(px(&pix, 5, 5), RED, "rotated corner");
        assert_eq!(px(&pix, 5, 94), WHITE, "old corner clear");
        assert_eq!(px(&pix, 194, 94), WHITE);
    }

    // Covers ISO 32000-1 §8.3.2.2.
    #[test]
    fn scale_doubles_pixel_size_and_coordinates() {
        let content = "1 0 0 rg 10 10 20 20 re f";
        let pix = render(small_doc("", content.as_bytes(), |_| {}), 2.0);
        assert_eq!((pix.width, pix.height), (200, 200));
        // User rect [10,30]^2 -> device [20,60]x[140,180] at 2x.
        assert_eq!(px(&pix, 40, 160), RED, "scaled interior");
        assert_eq!(px(&pix, 40, 120), WHITE, "above scaled rect");
        assert_eq!(px(&pix, 80, 160), WHITE, "right of scaled rect");
    }

    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .join(name)
    }

    // Covers ISO 32000-1 §8.2.
    #[test]
    fn shapes_fixture_renders_expected_colors() {
        let doc = Document::open(fixture("shapes.pdf")).expect("open");
        let page = doc.page(0).expect("page");
        let pix =
            render_page_with_options(&doc, &page, 1.0, &RenderOptions::default()).expect("render");
        assert_eq!((pix.width, pix.height), (612, 792));
        assert!(
            pix.data
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[0] != 255 || p[1] != 255),
            "page must contain non-white pixels"
        );
        // 1 0 0 rg 72 600 100 80 re -> device rows [112,192].
        assert_eq!(px(&pix, 100, 150), RED, "red rect");
        // 0 0.5 1 rg 200 600 120 60 re -> device rows [132,192].
        let [r, g, b, _] = px(&pix, 250, 150);
        assert_eq!((r, b), (0, 255), "blue-ish rect r/b");
        assert!((127..=129).contains(&g), "blue-ish rect g {g}");
        // 0.2 0.8 0.2 rg 340 590 90 90 re -> device rows [112,202].
        assert_eq!(px(&pix, 380, 150), [51, 204, 51, 255], "green rect");
        // q 0.5 0 0 0.5 300 100 cm 0.8 0 0.8 rg 0 0 200 200 re f Q ->
        // user [300,400]x[100,200] -> device rows [592,692].
        assert_eq!(px(&pix, 350, 650), [204, 0, 204, 255], "magenta rect");
        // Black 2pt Bezier stroke passes (200, 417) in device space.
        let dark = (410..425).any(|y| px(&pix, 200, y)[0] < 128);
        assert!(dark, "stroked curve missing");
        // Unpainted margin stays white.
        assert_eq!(px(&pix, 550, 750), WHITE);
    }

    #[test]
    fn hello_fixture_renders_all_white_without_error() {
        // Text is tracked but not painted in v0.1, so the page stays white.
        let doc = Document::open(fixture("hello.pdf")).expect("open");
        let page = doc.page(0).expect("page");
        let pix =
            render_page_with_options(&doc, &page, 1.0, &RenderOptions::default()).expect("render");
        assert_eq!((pix.width, pix.height), (612, 792));
        assert!(pix.data.iter().all(|&b| b == 255), "expected a white page");
    }

    // Covers ISO 32000-1 §8.5.3.1, §8.5.3.3.3 and Annex A.2.
    #[test]
    fn even_odd_fill_and_close_fill_stroke() {
        // f* with two same-winding squares leaves an even-odd hole.
        let content = "1 0 0 rg 10 10 80 80 re 30 30 40 40 re f*";
        let pix = render(small_doc("", content.as_bytes(), |_| {}), 1.0);
        assert_eq!(px(&pix, 50, 50), WHITE, "even-odd hole");
        assert_eq!(px(&pix, 15, 50), RED, "ring");

        // b closes the open triangle, fills it, and strokes the closing
        // edge from (80,10) back to (20,10) -> device row ~90.
        let content = "1 0 0 rg 0 0 0 RG 2 w 20 10 m 80 10 l 50 60 l b";
        let pix = render(small_doc("", content.as_bytes(), |_| {}), 1.0);
        assert_eq!(px(&pix, 50, 70), RED, "triangle interior filled");
        assert!(px(&pix, 50, 90)[0] < 128, "closing edge stroked");
    }

    // --- Type3 glyph painting (re-entering the executor per CharProc) --------
    //
    // Geometry matches the shared box-glyph tests: a 200x200 page, 100pt font,
    // text origin (20,50), CharProc `100 0 500 700 re f` (the (100,0)-(600,700)
    // box in glyph space) under `/FontMatrix [0.001 ...]`. That lands the same
    // interior dark pixel at (55,115); an 800-glyph-unit advance puts a second
    // glyph's interior at (135,115).

    /// Renders page 0 of `bytes` at the given glyph-painting tier.
    fn render_at_tier(bytes: &[u8], tier: GlyphPainting) -> Pixmap {
        let doc = Document::load(bytes.to_vec()).expect("load");
        let page = doc.page(0).expect("page");
        let opts = RenderOptions {
            glyph_painting: tier,
            ..Default::default()
        };
        render_page_with_options(&doc, &page, 1.0, &opts).expect("render")
    }

    /// Every handle the renderer shares has to be shareable across threads: the
    /// asynchronous render path hands its future to a runtime free to move it
    /// between them, and `Arc<T>` is `Send` only when `T` is `Send + Sync`. All
    /// three of these are plain data, so the handle type was the only thing in the
    /// way.
    ///
    /// `Executor` is deliberately absent. It holds `&Document`, which is `!Sync`
    /// through its `Rc` object cache, and stays absent until the executor becomes
    /// generic over an object source.
    #[test]
    fn every_shared_render_handle_is_shareable_across_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Mask>();
        assert_send_sync::<Type3Font>();
        assert_send_sync::<GlyphFont>();
        assert_send_sync::<Arc<Mask>>();
        assert_send_sync::<Arc<Type3Font>>();
        assert_send_sync::<Arc<GlyphFont>>();
        // The two states that carry those handles through the operator loop, and
        // so through a form or CharProc frame.
        assert_send_sync::<GState>();
        assert_send_sync::<TextState>();
    }

    /// True iff the pixel at `(x, y)` is dark on all three channels.
    fn dark_at(pix: &Pixmap, x: u32, y: u32) -> bool {
        let o = ((y * pix.width + x) * 4) as usize;
        pix.data[o] < 128 && pix.data[o + 1] < 128 && pix.data[o + 2] < 128
    }

    /// Builds a one-page 200x200 doc showing a `/Type3` font (object 5) whose
    /// `/boxglyph` CharProc (object 6) is `charproc`. `font_extra` is spliced
    /// into the font dict — `/FirstChar`+`/Widths`, and `/Resources` for the
    /// fixtures that need the font to carry its own. Code 65 maps to `/boxglyph`
    /// via `/Differences`.
    fn type3_doc(charproc: &str, font_extra: &str, content: &[u8]) -> Vec<u8> {
        let mut b = PdfBuilder::new().version(1, 5);
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", content);
        b.object(
            5,
            &format!(
                "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
                 /FontMatrix [0.001 0 0 0.001 0 0] \
                 /Encoding << /Differences [65 /boxglyph] >> \
                 /CharProcs << /boxglyph 6 0 R >> {font_extra} >>"
            ),
        );
        b.stream(6, "", charproc.as_bytes());
        b.build(1)
    }

    /// A Type3 fixture whose `charproc` paints under `/FirstChar 65 /Widths
    /// [1000]`.
    fn type3_page_doc(charproc: &str, content: &[u8]) -> Vec<u8> {
        type3_doc(charproc, "/FirstChar 65 /Widths [1000]", content)
    }

    /// A Type3 fixture painting the standard box glyph with the given
    /// glyph-space `/Widths` entry for code 65.
    fn type3_page_doc_widths(width: i32, content: &[u8]) -> Vec<u8> {
        type3_doc(
            "1000 0 d0 100 0 500 700 re f",
            &format!("/FirstChar 65 /Widths [{width}]"),
            content,
        )
    }

    /// A Type3 fixture whose CharProc paints the box AND shows code 65 in the
    /// same font, via the font's own `/Resources /F0` pointing back at the font
    /// -- self-referential, so it must be depth-bounded.
    ///
    /// The `/Resources` goes on the **font** dictionary because that is where
    /// ISO 32000-1 9.6.5 puts a Type3 glyph's resources; a CharProc is a content
    /// stream, not a form XObject, and has none of its own. This fixture used to
    /// place it on the CharProc stream's dictionary, where `Type3Font::load` never
    /// looks, and still recursed — because `/F0` also resolves through the page's
    /// chain. It passed for a reason this comment misdescribed.
    fn type3_recursive_doc() -> Vec<u8> {
        type3_doc(
            "1000 0 d0 100 0 500 700 re f BT /F0 100 Tf <41> Tj ET",
            "/FirstChar 65 /Widths [1000] /Resources << /Font << /F0 5 0 R >> >>",
            b"BT /F0 100 Tf 20 50 Td <41> Tj ET",
        )
    }

    // Covers ISO 32000-1 §9.6.5 and §9.6.6.3.
    #[test]
    fn type3_glyph_paints_at_all_embedded_not_embedded_truetype_only() {
        let doc = type3_page_doc(
            "1000 0 d0 100 0 500 700 re f",
            b"BT /F0 100 Tf 20 50 Td <41> Tj ET", // code 65 -> /boxglyph
        );
        for tier in [GlyphPainting::AllEmbedded, GlyphPainting::Full] {
            let pix = render_at_tier(&doc, tier);
            assert!(
                dark_at(&pix, 55, 115),
                "Type3 glyph should paint at {tier:?}"
            );
        }
        let pix = render_at_tier(&doc, GlyphPainting::EmbeddedTrueTypeOnly);
        assert!(
            !dark_at(&pix, 55, 115),
            "Type3 must not paint at EmbeddedTrueTypeOnly"
        );
    }

    #[test]
    fn type3_self_referential_glyph_terminates() {
        let doc = type3_recursive_doc();
        let started = std::time::Instant::now();
        let pix = render_at_tier(&doc, GlyphPainting::AllEmbedded);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "self-referential Type3 must be depth-bounded, not hang/overflow"
        );
        assert!(dark_at(&pix, 55, 115), "the box still paints");
    }

    /// A Type3 CharProc resolves names through the **font's** own `/Resources`,
    /// prepended to the surrounding chain (ISO 32000-1 9.6.5). The form XObject
    /// this glyph draws is named nowhere else — the page's `/Resources` carries
    /// only `/Font` — so the box paints only if that prepend happens.
    ///
    /// Nothing covered that before. The one fixture carrying a CharProc
    /// `/Resources` put it on the stream dictionary, which `Type3Font::load` never
    /// reads, and reached its font through the page's chain instead.
    // Covers ISO 32000-1 §7.8.3.
    #[test]
    fn a_char_proc_resolves_names_from_the_fonts_own_resources() {
        let mut b = PdfBuilder::new().version(1, 5);
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        // The page names the font and nothing else, so there is no /XObject entry
        // anywhere in the chain the CharProc would otherwise inherit.
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F0 100 Tf 20 50 Td <41> Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
             /FontMatrix [0.001 0 0 0.001 0 0] \
             /Encoding << /Differences [65 /boxglyph] >> \
             /CharProcs << /boxglyph 6 0 R >> /FirstChar 65 /Widths [1000] \
             /Resources << /XObject << /Fx 7 0 R >> >> >>",
        );
        b.stream(6, "", b"1000 0 d0 /Fx Do");
        b.stream(
            7,
            "/Type /XObject /Subtype /Form /BBox [0 0 1000 1000]",
            b"100 0 500 700 re f",
        );
        let pix = render_at_tier(&b.build(1), GlyphPainting::AllEmbedded);
        assert!(
            dark_at(&pix, 55, 115),
            "the CharProc's form must resolve through the font's own /Resources"
        );
    }

    // Covers ISO 32000-1 §8.3.2.4, §9.2.4 and §9.6.5.
    #[test]
    fn type3_width_governs_second_glyph_origin() {
        let doc = type3_page_doc_widths(800, b"BT /F0 100 Tf 20 50 Td <4141> Tj ET");
        let pix = render_at_tier(&doc, GlyphPainting::AllEmbedded);
        assert!(dark_at(&pix, 55, 115), "first glyph at (55,115)");
        assert!(
            dark_at(&pix, 135, 115),
            "second glyph at the /Widths-implied (135,115)"
        );
    }

    // Covers ISO 32000-1 §9.6.5.
    #[test]
    fn type3_d1_glyph_ignores_its_own_color_and_uses_text_fill() {
        // Page sets fill RED before the text; the d1 CharProc tries to set blue.
        // d1 is uncolored: the box must paint RED.
        let doc = type3_page_doc(
            "1000 0 0 0 1000 1000 d1 0 0 1 rg 100 0 500 700 re f",
            b"1 0 0 rg BT /F0 100 Tf 20 50 Td <41> Tj ET",
        );
        let pix = render_at_tier(&doc, GlyphPainting::AllEmbedded);
        let [r, g, b, _] = px(&pix, 55, 115);
        assert!(
            r > 200 && g < 60 && b < 60,
            "d1 glyph paints in the text fill (red), got {r},{g},{b}"
        );
    }

    #[test]
    fn type3_d0_glyph_honors_its_own_color() {
        // d0 is colored: the CharProc's blue takes effect despite red text fill.
        let doc = type3_page_doc(
            "1000 0 d0 0 0 1 rg 100 0 500 700 re f",
            b"1 0 0 rg BT /F0 100 Tf 20 50 Td <41> Tj ET",
        );
        let pix = render_at_tier(&doc, GlyphPainting::AllEmbedded);
        let [r, g, b, _] = px(&pix, 55, 115);
        assert!(
            b > 200 && r < 60 && g < 60,
            "d0 glyph paints its own color (blue), got {r},{g},{b}"
        );
    }

    // Covers ISO 32000-1 §9.6.5.
    #[test]
    fn type3_d0_nested_in_d1_regains_color() {
        // ISO 32000-1 §9.6.5: a `d1` (uncolored) CharProc must not apply its
        // own color -- it paints in the inherited text fill (red here). But
        // that lock must not leak into a `d0` (colored) CharProc shown *from
        // inside* the `d1` glyph (a Type3 font showing itself, ISO 32000-1
        // 9.6.5): the nested `d0` must regain full color control and paint
        // its own color (blue), because the lock is saved/restored per
        // CharProc frame and set to `is_d1`, not hardcoded on.
        //
        // Geometry: FontMatrix [0.001 0 0 0.001 0 0], 100pt /Tf, page
        // 200x200 -- the shared box-glyph setup used throughout this module.
        // The outer `d1` box "100 0 500 700 re f" lands at device (55,115),
        // same as the other d0/d1 tests above. Its content then shows the
        // nested `d0` glyph via its own BT/Tf/Td/Tj at glyph-space offset
        // (800, 0); working through the nested glyph matrix, that glyph's
        // (deliberately larger, to stay easily samplable) box
        // "1000 0 2000 3000 re f" lands at device x in [110,130], y in
        // [120,150] -- disjoint in x from the outer box's [30,80], so the
        // two boxes cannot overlap on the device.
        let mut b = PdfBuilder::new().version(1, 5);
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R >> >> /Contents 4 0 R >>",
        );
        // Red text fill, then show code 65 -> the outer `d1` glyph.
        b.stream(4, "", b"1 0 0 rg BT /F0 100 Tf 20 50 Td <41> Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
             /FontMatrix [0.001 0 0 0.001 0 0] \
             /Encoding << /Differences [65 /d1glyph 66 /d0glyph] >> \
             /CharProcs << /d1glyph 6 0 R /d0glyph 7 0 R >> \
             /FirstChar 65 /Widths [1000 1000] >>",
        );
        // d1 (uncolored): tries blue on its own box (must be suppressed and
        // paint red instead), then shows the nested d0 glyph (code 66),
        // which must regain color control for its own subtree.
        b.stream(
            6,
            "",
            b"1000 0 0 0 1000 1000 d1 0 0 1 rg 100 0 500 700 re f \
              BT /F0 100 Tf 800 0 Td <42> Tj ET",
        );
        // d0 (colored): paints its own blue, at a glyph-space box that maps
        // to a device location disjoint from the outer one.
        b.stream(7, "", b"1000 0 d0 0 0 1 rg 1000 0 2000 3000 re f");
        let pix = render_at_tier(&b.build(1), GlyphPainting::AllEmbedded);

        let [r, g, bch, _] = px(&pix, 55, 115);
        assert!(
            r > 200 && g < 60 && bch < 60,
            "outer d1 box must paint the inherited text fill (red), got {r},{g},{bch}"
        );
        let [r, g, bch, _] = px(&pix, 120, 135);
        assert!(
            bch > 200 && r < 60 && g < 60,
            "nested d0 box must regain its own color (blue), got {r},{g},{bch}"
        );
    }

    // --- Task 3 review-fix: substitution scoped to simple fonts only --------
    //
    // `GlyphFont::load` used to run `Full`-tier substitution unconditionally
    // once every embedded loader had declined, regardless of `/Subtype`. That
    // let a `/Type3` font (whose `FaceRequest::from_font_dict` resolves fine
    // -- nothing there checks `/Subtype`) reach `load_substitute`, so at
    // `Full` + a provider, `ts.font` came back `Some` and `Executor::run`'s
    // `ts.type3 = if ts.font.is_some() { None } else { ... }` never resolved
    // the Type3 font at all -- the CharProcs were silently replaced by a
    // substitute glyph. The fix chains `substitute_at_full` only onto the
    // `TrueType`/`Type1`/`MMType1` arms of `GlyphFont::load`'s match, leaving
    // `Type0` and the `Type3`/unknown `_` catch-all substitution-free.

    /// Writes `bytes` to `basename` inside a freshly created temp directory,
    /// ready to hand to `SubstituteSource::Dir`/`DirProvider` (mirrors
    /// `glyph::tests::write_temp_face`).
    fn write_temp_face(tag: &str, basename: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pdfboss-executor-{tag}-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        std::fs::write(dir.join(basename), bytes).expect("write fixture face");
        dir
    }

    #[test]
    fn type3_at_full_with_provider_still_paints_via_charprocs() {
        // The critical guard: code 0x80 is deliberately NOT 'A' (0x41) -- the
        // only code point `truetype::tests::build_font` (used here as the
        // SUBSTITUTE face) maps to a paintable glyph. If substitution ever
        // wrongly fired for this Type3 font, gid 0 (.notdef) would leave the
        // page blank; only the real Type3 CharProc path paints the box.
        let mut b = PdfBuilder::new().version(1, 5);
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F0 100 Tf 20 50 Td <80> Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
             /FontMatrix [0.001 0 0 0.001 0 0] \
             /Encoding << /Differences [128 /boxglyph] >> \
             /CharProcs << /boxglyph 6 0 R >> /FirstChar 128 /Widths [1000] >>",
        );
        b.stream(6, "", b"1000 0 d0 100 0 500 700 re f");
        let bytes = b.build(1);

        let dir = write_temp_face(
            "type3-substitute",
            "Arimo[wght].ttf",
            &crate::truetype::tests::build_font(),
        );

        let doc = Document::load(bytes).expect("load");
        let page = doc.page(0).expect("page");
        let opts = RenderOptions {
            glyph_painting: GlyphPainting::Full,
            substitutes: SubstituteSource::Dir(dir.clone()),
            ..Default::default()
        };
        let pix = render_page_with_options(&doc, &page, 1.0, &opts).expect("render");
        assert!(
            dark_at(&pix, 55, 115),
            "Type3 CharProc box must still paint at Full+provider, not be \
             clobbered by wrongly-fired substitution"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn non_embedded_type0_at_full_with_provider_stays_blank() {
        // The important guard: a /Type0 font with no embedded FontFile* at
        // all must never reach substitution -- `load_substitute` builds a
        // 1-byte-per-code table, but Type0 codes under Identity-H are two
        // bytes wide, so if substitution ever fired here, <0041> would
        // mis-split into codes 0x00 and 0x41 (the latter resolving, via
        // StandardEncoding and the substitute's cmap, to the paintable box
        // glyph) and paint stray ink instead of staying blank.
        let mut b = PdfBuilder::new().version(1, 5);
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F0 100 Tf 20 50 Td <0041> Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type0 /BaseFont /Helvetica \
             /Encoding /Identity-H /DescendantFonts [6 0 R] >>",
        );
        b.object(
            6,
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Helvetica >>",
        );
        let bytes = b.build(1);

        let dir = write_temp_face(
            "type0-substitute",
            "Arimo[wght].ttf",
            &crate::truetype::tests::build_font(),
        );

        let doc = Document::load(bytes).expect("load");
        let page = doc.page(0).expect("page");
        let opts = RenderOptions {
            glyph_painting: GlyphPainting::Full,
            substitutes: SubstituteSource::Dir(dir.clone()),
            ..Default::default()
        };
        let pix = render_page_with_options(&doc, &page, 1.0, &opts).expect("render");
        assert!(
            !dark_at(&pix, 55, 115),
            "non-embedded Type0 must not be substituted into mis-split garbage"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// A one-page 200x200 document showing `content` with `/F0`, a simple
    /// EMBEDDED `/TrueType` font over [`crate::truetype::tests::build_font`]
    /// -- whose cmap maps ONLY 'A' (0x41) -- under `/WinAnsiEncoding`, with
    /// `/Widths` giving codes 65..=67 an advance of 500. Every other drawn
    /// code resolves to gid 0 in the font's own program.
    fn doc_with_incomplete_truetype_font(content: &[u8]) -> Vec<u8> {
        let mut b = PdfBuilder::new().version(1, 5);
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", content);
        b.object(
            5,
            "<< /Type /Font /Subtype /TrueType /BaseFont /IncompleteFace \
             /FirstChar 65 /Widths [500 500 500] /Encoding /WinAnsiEncoding \
             /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            "<< /Type /FontDescriptor /FontName /IncompleteFace /Flags 32 \
             /FontFile2 7 0 R >>",
        );
        b.stream(7, "", &crate::truetype::tests::build_font());
        b.build(1)
    }

    /// Renders page 0 of `bytes` at `Full` with a Dir provider whose sans
    /// face (`Arimo[wght].ttf`, the style `/IncompleteFace` requests) is a
    /// 2048-upm fixture mapping ONLY 'B' (0x42) to the rect glyph.
    fn render_full_with_b_only_fallback(tag: &str, bytes: &[u8]) -> (Pixmap, RenderReport) {
        let dir = write_temp_face(
            tag,
            "Arimo[wght].ttf",
            &crate::truetype::tests::build_font_with(2048, 0x42),
        );
        let doc = Document::load(bytes.to_vec()).expect("load");
        let page = doc.page(0).expect("page");
        let opts = RenderOptions {
            glyph_painting: GlyphPainting::Full,
            substitutes: SubstituteSource::Dir(dir.clone()),
            ..Default::default()
        };
        let out = crate::render_page_reporting(&doc, &page, 1.0, &opts).expect("render");
        std::fs::remove_dir_all(&dir).ok();
        out
    }

    #[test]
    fn embedded_font_missing_code_paints_via_per_glyph_fallback() {
        // <4142>: 'A' paints from the embedded program's own cmap; 'B' has
        // no glyph there (gid 0) and must paint from the fallback face
        // instead of being reported. The fallback fixture's 2048 upm pins
        // the device transform to the FALLBACK face's own units-per-em (a
        // primary-upm transform would paint the 2048-unit rect at twice the
        // size). The advance between the two glyphs is the PRIMARY font's
        // /Widths entry (500/1000 em = 50pt at 100pt), so 'A' fills device
        // x in [30,80] and 'B' x in [80,130], both y in [80,150].
        let (pix, report) = render_full_with_b_only_fallback(
            "per-glyph-fallback",
            &doc_with_incomplete_truetype_font(b"BT /F0 100 Tf 20 50 Td <4142> Tj ET"),
        );
        assert!(
            dark_at(&pix, 55, 115),
            "'A' paints from the embedded program"
        );
        assert!(dark_at(&pix, 105, 115), "'B' paints from the fallback face");
        assert!(
            report.is_empty(),
            "a fallback-painted code is not a drop: {:?}",
            report.warnings()
        );
    }

    #[test]
    fn code_missing_from_fallback_too_still_reports_no_glyph() {
        // 'C' (0x43) is in neither the embedded program's cmap nor the
        // fallback face's ('B'-only): today's NoGlyph report must fire
        // exactly as it would with no fallback at all.
        let (pix, report) = render_full_with_b_only_fallback(
            "per-glyph-fallback-miss",
            &doc_with_incomplete_truetype_font(b"BT /F0 100 Tf 20 50 Td <43> Tj ET"),
        );
        assert!(
            !dark_at(&pix, 55, 115),
            "nothing painted for the double miss"
        );
        assert_eq!(
            drops(&report),
            vec![(
                SkippedKind::Glyph,
                SkipReason::NoGlyph {
                    code: 67,
                    font: "IncompleteFace".to_string(),
                },
                1
            )]
        );
    }

    #[test]
    fn single_byte_space_stays_silent_with_fallback_available() {
        // The single-byte space paints nothing whether or not any face maps
        // it: no fallback paint, no report, exactly as without a provider.
        let (pix, report) = render_full_with_b_only_fallback(
            "per-glyph-fallback-space",
            &doc_with_incomplete_truetype_font(b"BT /F0 100 Tf 20 50 Td <20> Tj ET"),
        );
        assert!(!dark_at(&pix, 55, 115), "a space paints nothing");
        assert!(report.is_empty(), "a space is not a drop");
    }

    /// A font load depends on the painting tier and substitute source, so a
    /// shared [`crate::RenderCache`] must scope its entries to them: a
    /// document rendered at `all-embedded` first must still substitute when
    /// the same cache handle is passed to a `full` render.
    #[test]
    fn a_cached_font_load_is_scoped_to_its_options() {
        let mut b = PdfBuilder::new().version(1, 5);
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F0 100 Tf 20 50 Td (A) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding >>",
        );
        let doc = Document::load(b.build(1)).expect("load");
        let page = doc.page(0).expect("page");
        let dir = write_temp_face(
            "cache-tier",
            "Arimo[wght].ttf",
            &crate::truetype::tests::build_font(),
        );
        let cache = Arc::new(crate::RenderCache::default());

        let all_embedded = RenderOptions {
            cache: Some(Arc::clone(&cache)),
            ..Default::default()
        };
        let first = render_page_with_options(&doc, &page, 1.0, &all_embedded).expect("render");
        let full = RenderOptions {
            glyph_painting: GlyphPainting::Full,
            substitutes: SubstituteSource::Dir(dir.clone()),
            cache: Some(cache),
            ..Default::default()
        };
        let second = render_page_with_options(&doc, &page, 1.0, &full).expect("render");

        assert!(
            !dark_at(&first, 55, 115),
            "all-embedded paints no substitute"
        );
        assert!(
            dark_at(&second, 55, 115),
            "a font loaded at all-embedded must not be reused for a full render"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    // Covers ISO 32000-1 §8.4.2, §9.3.1 and §9.3.2.
    #[test]
    fn grestore_restores_char_spacing() {
        // Tc is a graphics-state parameter (ISO 32000-1 §9.3.1, Table 51):
        // the `50 Tc` inside `q`/`Q` must not leak into the show that
        // follows. Quartz-generated pages bracket every run as
        // `q BT ... Tc ... ET Q` and rely on the restore; a leaked Tc=50 at
        // 100pt adds a full 50pt to each advance, so the second 'A' (glyph
        // rect x in [100,600]/1000 em, /Widths 500) would paint at device x
        // in [120,170] instead of [70,120].
        let pix = render_at_tier(
            &doc_with_incomplete_truetype_font(
                b"q BT 50 Tc ET Q BT /F0 100 Tf 10 50 Td (AA) Tj ET",
            ),
            GlyphPainting::AllEmbedded,
        );
        assert!(dark_at(&pix, 45, 115), "first 'A' at the text origin");
        assert!(
            dark_at(&pix, 95, 115),
            "second 'A' advances by /Widths alone once Q restored Tc"
        );
        assert!(
            !dark_at(&pix, 145, 115),
            "the q/Q-scoped Tc must not widen the advance"
        );
    }

    // Covers ISO 32000-1 §9.3.2 and §9.4.1.
    #[test]
    fn char_spacing_persists_across_text_blocks() {
        // The flip side of the q/Q rule: BT/ET reset only the text and line
        // matrices — Tc set in one text block still applies in the next
        // (§9.4.1). With Tc=50 live, the second 'A' advances 100pt.
        let pix = render_at_tier(
            &doc_with_incomplete_truetype_font(b"BT 50 Tc ET BT /F0 100 Tf 10 50 Td (AA) Tj ET"),
            GlyphPainting::AllEmbedded,
        );
        assert!(dark_at(&pix, 45, 115), "first 'A' at the text origin");
        assert!(
            dark_at(&pix, 145, 115),
            "Tc from the previous text block still spaces this one"
        );
        assert!(!dark_at(&pix, 95, 115), "the unspaced position stays blank");
    }

    // Covers ISO 32000-1 §9.7.6.3.
    #[test]
    fn type0_missing_gid_never_falls_back() {
        // An embedded Type0/CIDFontType2 showing CID 0 (gid 0 under the
        // Identity map): composite codes are two bytes wide, so the 1-byte
        // fallback table never applies -- the NoGlyph report fires even at
        // `Full` with a provider face on hand.
        let mut b = PdfBuilder::new().version(1, 5);
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F0 100 Tf 20 50 Td <0000> Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /Identity-H \
             /DescendantFonts [6 0 R] >>",
        );
        b.object(
            6,
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /X \
             /FontDescriptor 7 0 R /DW 1000 >>",
        );
        b.object(
            7,
            "<< /Type /FontDescriptor /FontName /X /Flags 4 /FontFile2 8 0 R >>",
        );
        b.stream(8, "", &crate::truetype::tests::build_font());
        let (pix, report) = render_full_with_b_only_fallback("type0-no-fallback", &b.build(1));
        assert!(!dark_at(&pix, 55, 115), "nothing painted for CID 0");
        assert_eq!(
            drops(&report),
            vec![(
                SkippedKind::Glyph,
                SkipReason::NoGlyph {
                    code: 0,
                    font: "X".to_string(),
                },
                1
            )]
        );
    }

    #[test]
    fn metrics_only_font_never_falls_back() {
        // Non-embedded /Symbol loads metrics-only at every tier (no
        // license-clean substitute), so its unpainted codes are configured
        // tier behavior: no fallback paint and no report, even at `Full`
        // with a provider face that could draw the code.
        let mut b = PdfBuilder::new().version(1, 5);
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F0 100 Tf 20 50 Td <41> Tj ET");
        b.object(5, "<< /Type /Font /Subtype /Type1 /BaseFont /Symbol >>");
        let bytes = b.build(1);

        let dir = write_temp_face(
            "metrics-only-no-fallback",
            "Arimo[wght].ttf",
            &crate::truetype::tests::build_font(),
        );
        let doc = Document::load(bytes).expect("load");
        let page = doc.page(0).expect("page");
        let opts = RenderOptions {
            glyph_painting: GlyphPainting::Full,
            substitutes: SubstituteSource::Dir(dir.clone()),
            ..Default::default()
        };
        let (pix, report) = crate::render_page_reporting(&doc, &page, 1.0, &opts).expect("render");
        std::fs::remove_dir_all(&dir).ok();
        assert!(
            !dark_at(&pix, 55, 115),
            "a metrics-only font paints nothing"
        );
        assert!(
            report.is_empty(),
            "metrics-only codes are configured behavior, not drops: {:?}",
            report.warnings()
        );
    }
}

#[cfg(test)]
mod render_cache_tests {
    use super::*;
    use crate::{RenderCache, RenderOptions};
    use pdfboss_core::{block_on, BoxFuture, Document, Immediate, ObjRef};
    use pdfboss_testkit::PdfBuilder;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Counts each reference resolution by object number while delegating
    /// to the document — loading a font resolves its dictionary's
    /// reference exactly once, so the count makes cross-page cache hits
    /// observable without instrumenting production code (the same trick
    /// pdfboss-text's FontCache tests use).
    struct Counting<'a> {
        inner: Immediate<&'a Document>,
        resolutions: AtomicUsize,
        watched: u32,
    }

    impl AsyncObjectSource for Counting<'_> {
        fn get(&self, r: ObjRef) -> BoxFuture<'_, pdfboss_core::Result<Object>> {
            self.inner.get(r)
        }

        fn stream_data<'b>(
            &'b self,
            s: &'b pdfboss_core::Stream,
        ) -> BoxFuture<'b, pdfboss_core::Result<Vec<u8>>> {
            self.inner.stream_data(s)
        }

        fn resolve<'b>(&'b self, o: &'b Object) -> BoxFuture<'b, pdfboss_core::Result<Object>> {
            if let Object::Ref(r) = o {
                if r.num == self.watched {
                    self.resolutions.fetch_add(1, Ordering::Relaxed);
                }
            }
            self.inner.resolve(o)
        }
    }

    /// Two pages binding the same embedded TrueType font dictionary.
    fn two_page_shared_font_doc() -> Vec<u8> {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 2 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT /F0 100 Tf 30 80 Td (A) Tj ET");
        b.object(
            5,
            "<< /Type /Font /Subtype /TrueType /BaseFont /Shared \
             /FirstChar 65 /Widths [500] /Encoding /WinAnsiEncoding \
             /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            "<< /Type /FontDescriptor /FontName /Shared /Flags 32 \
             /FontFile2 7 0 R >>",
        );
        b.stream(7, "", &crate::truetype::tests::build_font());
        b.object(
            8,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R >> >> /Contents 9 0 R >>",
        );
        b.stream(9, "", b"BT /F0 100 Tf 30 80 Td (A) Tj ET");
        b.build(1)
    }

    fn render_both(cache: Option<Arc<RenderCache>>) -> (usize, Vec<Pixmap>) {
        let doc = Document::load(two_page_shared_font_doc()).expect("load");
        let counting = Counting {
            inner: Immediate(&doc),
            resolutions: AtomicUsize::new(0),
            watched: 5,
        };
        let opts = RenderOptions {
            cache,
            ..Default::default()
        };
        let mut pages = Vec::new();
        for index in 0..2 {
            let page = doc.page(index).expect("page");
            let (pix, report) =
                block_on(render_page_reporting_with(&counting, &page, 1.0, &opts)).expect("render");
            assert!(report.warnings().is_empty(), "unexpected skips: {report:?}");
            pages.push(pix);
        }
        (counting.resolutions.load(Ordering::Relaxed), pages)
    }

    /// One [`RenderCache`] across a document's pages loads the shared font
    /// dictionary once, and the pixels are exactly the uncached render's.
    #[test]
    fn a_shared_font_loads_once_per_document() {
        let (uncached_resolutions, uncached) = render_both(None);
        let (cached_resolutions, cached) = render_both(Some(Arc::new(RenderCache::default())));
        assert_eq!(uncached_resolutions, 2, "one load per page uncached");
        assert_eq!(cached_resolutions, 1, "one load per document cached");
        for (a, b) in cached.iter().zip(&uncached) {
            assert_eq!(a.data, b.data, "pixels must not depend on the cache");
        }
    }

    /// One page binding the same font dictionary under two resource names,
    /// showing four glyphs on one baseline.
    fn two_name_shared_font_doc() -> Vec<u8> {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /Font << /F0 5 0 R /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(
            4,
            "",
            b"BT /F0 40 Tf 10 80.5 Td (AA) Tj /F1 40 Tf (AA) Tj ET",
        );
        b.object(
            5,
            "<< /Type /Font /Subtype /TrueType /BaseFont /Shared \
             /FirstChar 65 /Widths [500] /Encoding /WinAnsiEncoding \
             /FontDescriptor 6 0 R >>",
        );
        b.object(
            6,
            "<< /Type /FontDescriptor /FontName /Shared /Flags 32 \
             /FontFile2 7 0 R >>",
        );
        b.stream(7, "", &crate::truetype::tests::build_font());
        b.build(1)
    }

    /// A glyph's coverage is swept once and replayed from the third sight
    /// on. Whether two resource names for one font dictionary yield one
    /// loaded face or two is what a shared [`RenderCache`] decides, so a
    /// span cache keyed by the outline's allocation counted the sights
    /// differently with and without the cache, and the page came out
    /// differently with it. Keyed by the font's reference, the glyph and
    /// the transform, the sights are the same either way.
    #[test]
    fn glyph_span_reuse_does_not_depend_on_the_font_cache() {
        let doc = Document::load(two_name_shared_font_doc()).expect("load");
        let page = doc.page(0).expect("page");
        let render = |cache: Option<Arc<RenderCache>>| {
            let opts = RenderOptions {
                cache,
                ..Default::default()
            };
            let (pix, report) = block_on(render_page_reporting_with(
                &Immediate(&doc),
                &page,
                1.0,
                &opts,
            ))
            .expect("render");
            assert!(report.warnings().is_empty(), "unexpected skips: {report:?}");
            pix
        };
        let uncached = render(None);
        let cached = render(Some(Arc::new(RenderCache::default())));
        let differing = cached
            .data
            .iter()
            .zip(&uncached.data)
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(
            differing, 0,
            "the pixels must not depend on how the font happened to load"
        );
    }

    /// Two pages whose content sets the same `ICCBased` space twice each:
    /// four `cs` operators over one profile stream (object 6).
    fn two_page_shared_icc_doc() -> Vec<u8> {
        let contents = b"/CS0 cs 1 0 0 sc 10 10 50 50 re f \
                         /CS0 cs 0 1 0 sc 20 20 30 30 re f";
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R 7 0 R] /Count 2 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] \
             /Resources << /ColorSpace << /CS0 5 0 R >> >> /Contents 4 0 R >>",
        );
        b.stream(4, "", contents);
        b.object(5, "[/ICCBased 6 0 R]");
        b.stream(6, "/N 3", &crate::color::tests::gamma18_rgb_profile());
        b.object(
            7,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] \
             /Resources << /ColorSpace << /CS0 5 0 R >> >> /Contents 8 0 R >>",
        );
        b.stream(8, "", contents);
        b.build(1)
    }

    fn render_both_icc(cache: Option<Arc<RenderCache>>) -> (usize, Vec<Pixmap>) {
        let doc = Document::load(two_page_shared_icc_doc()).expect("load");
        let counting = Counting {
            inner: Immediate(&doc),
            resolutions: AtomicUsize::new(0),
            watched: 6,
        };
        let opts = RenderOptions {
            cache,
            ..Default::default()
        };
        let mut pages = Vec::new();
        for index in 0..2 {
            let page = doc.page(index).expect("page");
            let (pix, report) =
                block_on(render_page_reporting_with(&counting, &page, 1.0, &opts)).expect("render");
            assert!(report.warnings().is_empty(), "unexpected skips: {report:?}");
            pages.push(pix);
        }
        (counting.resolutions.load(Ordering::Relaxed), pages)
    }

    /// Two pages that each show the same glyph three times on one baseline
    /// (the first two overprinted), with different early positions: the
    /// third occurrence is a span-cache replay on both pages (admission
    /// happens on the third sight), captured from the same canonical
    /// fractional frame, so the replayed region must be bit-identical
    /// regardless of where the earlier occurrences sat.
    #[test]
    fn a_span_replay_paints_identically_regardless_of_history() {
        fn font_page_doc(contents: &[u8]) -> Vec<u8> {
            let mut b = PdfBuilder::new();
            b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
            b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
            b.object(
                3,
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
                 /Resources << /Font << /F0 5 0 R >> >> /Contents 4 0 R >>",
            );
            b.stream(4, "", contents);
            b.object(
                5,
                "<< /Type /Font /Subtype /TrueType /BaseFont /Shared \
                 /FirstChar 65 /Widths [500] /Encoding /WinAnsiEncoding \
                 /FontDescriptor 6 0 R >>",
            );
            b.object(
                6,
                "<< /Type /FontDescriptor /FontName /Shared /Flags 32 \
                 /FontFile2 7 0 R >>",
            );
            b.stream(7, "", &crate::truetype::tests::build_font());
            b.build(1)
        }
        fn render(doc: &[u8]) -> Pixmap {
            let doc = Document::load(doc.to_vec()).expect("load");
            let page = doc.page(0).expect("page");
            let (pix, report) = block_on(render_page_reporting_with(
                &Immediate(&doc),
                &page,
                1.0,
                &RenderOptions::default(),
            ))
            .expect("render");
            assert!(report.warnings().is_empty(), "unexpected skips: {report:?}");
            pix
        }
        let near = render(&font_page_doc(
            b"BT /F0 100 Tf 10 80 Td (A) Tj 0 0 Td (A) Tj 110 0 Td (A) Tj ET",
        ));
        let far = render(&font_page_doc(
            b"BT /F0 100 Tf 15 80 Td (A) Tj 0 0 Td (A) Tj 105 0 Td (A) Tj ET",
        ));
        let mut painted = false;
        for y in 0..200usize {
            for x in 115..200usize {
                let off = (y * 200 + x) * 4;
                assert_eq!(
                    &near.data[off..off + 4],
                    &far.data[off..off + 4],
                    "pixel ({x}, {y}) differs between two replays of one capture"
                );
                painted |= far.data[off + 3] != 0;
            }
        }
        assert!(painted, "the compared region holds the second glyph");
    }

    /// Repeated `cs` operators naming the same `ICCBased` stream decode and
    /// parse the profile once per page render, not once per operator.
    #[test]
    fn an_icc_profile_parses_once_per_page() {
        let (resolutions, _) = render_both_icc(None);
        assert_eq!(resolutions, 2, "one parse per page, not one per cs op");
    }

    /// One [`RenderCache`] across a document's pages parses the shared
    /// profile once, and the pixels are exactly the uncached render's.
    #[test]
    fn a_shared_icc_profile_parses_once_per_document() {
        let (uncached_resolutions, uncached) = render_both_icc(None);
        let (cached_resolutions, cached) = render_both_icc(Some(Arc::new(RenderCache::default())));
        assert_eq!(cached_resolutions, 1, "one parse per document cached");
        assert!(
            uncached_resolutions > cached_resolutions,
            "the document cache must save work over per-render caches"
        );
        for (a, b) in cached.iter().zip(&uncached) {
            assert_eq!(a.data, b.data, "pixels must not depend on the cache");
        }
    }
}
