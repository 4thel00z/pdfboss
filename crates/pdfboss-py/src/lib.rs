//! Python bindings for pdfboss, compiled as the extension module
//! `pdfboss._pdfboss` and re-exported by the `pdfboss` package shim.
//!
//! `Document` and `Page` are frozen pyclasses usable from any Python
//! thread. Cheap structural access goes through a lock around one shared
//! parsed document; text extraction and rendering release the GIL and run
//! on a private materialization of the document's shareable core
//! ([`DocumentSeed`]), so heavy calls on different threads run truly in
//! parallel instead of serializing on that lock.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use futures_util::{FutureExt, StreamExt};
use pyo3::buffer::PyBuffer;
use pyo3::create_exception;
use pyo3::exceptions::{
    PyException, PyIndexError, PyStopAsyncIteration, PyStopIteration, PyValueError,
};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList, PyType};
use pyo3::IntoPyObjectExt;

use pdfboss_aio::{AsyncDocument as AioDocument, ElementStream};
use pdfboss_core::elements::{Element as CoreElement, ElementOpts, Elements, XrefKind};
use pdfboss_core::object::decode_text_string;
use pdfboss_core::Document as CoreDocument;
use pdfboss_core::Metadata as CoreMetadata;
use pdfboss_core::Page as CorePage;
use pdfboss_core::{Dict, DocumentSeed, ObjRef, Object, OcState};
use pdfboss_output::Output;
use pdfboss_render::RenderCache;
use pdfboss_text::{FontCache, TextSpan};

mod annotations;
mod attributes;
mod catalog;
mod collection;
mod document;
mod forms;
mod layout;
mod signatures;
mod write;

/// The bytes of a buffer-like argument, copied once.
///
/// Extracting `Vec<u8>` walks a `bytes` object one element at a time under
/// the GIL: about 5 ms per MB, paid before any coroutine starts. `bytes`
/// and `bytearray` come through `Cow<[u8]>` and anything else exposing the
/// buffer protocol (`memoryview`) through `PyBuffer`, each a single copy.
/// A plain sequence of ints keeps the element-wise path it always had.
pub(crate) fn byte_arg(data: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
    if let Ok(buffer) = data.extract::<Cow<'_, [u8]>>() {
        return Ok(buffer.into_owned());
    }
    if let Ok(buffer) = PyBuffer::<u8>::get(data) {
        return buffer.to_vec(data.py());
    }
    data.extract::<Vec<u8>>()
}

create_exception!(
    pdfboss,
    PdfError,
    PyException,
    "Raised for any PDF processing error (bad data, encryption, decode failures, I/O)."
);

/// Maps any error from the Rust crates to [`PdfError`] with its display text.
fn pdf_err(e: impl std::fmt::Display) -> PyErr {
    PdfError::new_err(e.to_string())
}

/// Maps a core error to [`PdfError`] with the parse-layer prefix used by
/// the element/async APIs.
fn parse_err(e: pdfboss_core::Error) -> PyErr {
    PdfError::new_err(format!("parse: {e}"))
}

/// Maps an aio error to [`PdfError`], prefixed by the layer it came from
/// ("parse:", "io:" or "http:").
/// A `HeaderMap` from the `headers` dict of `AsyncDocument.open_url`; a name
/// or value that HTTP does not allow is a ValueError naming it.
fn header_map(headers: HashMap<String, String>) -> PyResult<reqwest::header::HeaderMap> {
    let mut map = reqwest::header::HeaderMap::with_capacity(headers.len());
    for (name, value) in headers {
        let name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| PyValueError::new_err(format!("invalid header name: {name:?}")))?;
        let value = reqwest::header::HeaderValue::from_str(&value).map_err(|_| {
            PyValueError::new_err(format!("invalid header value for {name}: {value:?}"))
        })?;
        map.insert(name, value);
    }
    Ok(map)
}

fn aio_err(e: pdfboss_aio::Error) -> PyErr {
    use pdfboss_aio::Error as AioError;
    let msg = match e {
        AioError::Core(e) => format!("parse: {e}"),
        AioError::Io(e) => format!("io: {e}"),
        AioError::Http { status, msg } => match status {
            Some(code) => format!("http: {code}: {msg}"),
            None => format!("http: {msg}"),
        },
        AioError::TruncatedRead {
            offset,
            wanted,
            got,
        } => {
            format!("io: truncated read at offset {offset}: wanted {wanted} bytes, got {got}")
        }
    };
    PdfError::new_err(msg)
}

/// Builds the metadata dict; only keys present in the file are included.
fn metadata_dict(py: Python<'_>, meta: CoreMetadata) -> PyResult<Bound<'_, PyDict>> {
    let dict = PyDict::new(py);
    let entries = [
        ("title", meta.title),
        ("author", meta.author),
        ("subject", meta.subject),
        ("keywords", meta.keywords),
        ("creator", meta.creator),
        ("producer", meta.producer),
        ("creation_date", meta.creation_date),
        ("mod_date", meta.mod_date),
    ];
    for (key, value) in entries {
        if let Some(value) = value {
            dict.set_item(key, value)?;
        }
    }
    Ok(dict)
}

/// The stable Python `kind` string for a core element variant.
fn kind_str(e: &CoreElement) -> &'static str {
    match e {
        CoreElement::Header { .. } => "header",
        CoreElement::IndirectObject { .. } => "object",
        CoreElement::XrefSection { .. } => "xref",
        CoreElement::Trailer { .. } => "trailer",
        CoreElement::StartXref { .. } => "startxref",
        CoreElement::Eof { .. } => "eof",
        CoreElement::Page { .. } => "page",
        CoreElement::Font { .. } => "font",
        CoreElement::Image { .. } => "image",
        CoreElement::Annotation { .. } => "annotation",
        CoreElement::ContentOp { .. } => "content_op",
    }
}

/// Formats a `(major, minor)` header version as `"major.minor"`.
fn version_string(version: (u8, u8)) -> String {
    format!("{}.{}", version.0, version.1)
}

/// Flattens a core [`Rect`](pdfboss_core::Rect) to the `(x0, y0, x1, y1)`
/// tuple the page-box getters return.
fn rect_tuple(r: pdfboss_core::Rect) -> (f32, f32, f32, f32) {
    (r.x0, r.y0, r.x1, r.y1)
}

/// Converts a core [`Object`] to plain Python data: dict/list/str/bytes/
/// int/float/bool/None. Names become `str`; strings decode as UTF-8 where
/// valid, else stay `bytes`; streams become `{"dict": ..., "length": n}`
/// (raw data length in bytes, data not materialized); indirect references
/// become `{"ref": (num, gen)}`.
fn object_to_py<'py>(py: Python<'py>, obj: &Object) -> PyResult<Bound<'py, PyAny>> {
    match obj {
        Object::Null => Ok(py.None().into_bound(py)),
        Object::Bool(b) => (*b).into_bound_py_any(py),
        Object::Int(i) => (*i).into_bound_py_any(py),
        Object::Real(r) => (*r).into_bound_py_any(py),
        Object::String(bytes) => match std::str::from_utf8(bytes) {
            Ok(s) => s.into_bound_py_any(py),
            Err(_) => Ok(PyBytes::new(py, bytes).into_any()),
        },
        Object::Name(name) => name.0.as_str().into_bound_py_any(py),
        Object::Array(items) => {
            let list = PyList::empty(py);
            for item in items {
                list.append(object_to_py(py, item)?)?;
            }
            Ok(list.into_any())
        }
        Object::Dict(dict) => Ok(dict_to_py(py, dict)?.into_any()),
        Object::Stream(stream) => {
            let out = PyDict::new(py);
            out.set_item("dict", dict_to_py(py, &stream.dict)?)?;
            out.set_item("length", stream.data.len())?;
            Ok(out.into_any())
        }
        Object::Ref(r) => {
            let out = PyDict::new(py);
            out.set_item("ref", (r.num, r.gen))?;
            Ok(out.into_any())
        }
    }
}

/// Converts a core [`Dict`] to a Python dict with name-string keys.
fn dict_to_py<'py>(py: Python<'py>, dict: &Dict) -> PyResult<Bound<'py, PyDict>> {
    let out = PyDict::new(py);
    for (key, value) in dict.iter() {
        out.set_item(key.0.as_str(), object_to_py(py, value)?)?;
    }
    Ok(out)
}

/// The object reference a Python `(num, gen)` tuple names.
fn object_ref((num, gen): (u32, u16)) -> ObjRef {
    ObjRef { num, gen }
}

fn trapped_str(trapped: pdfboss_core::Trapped) -> &'static str {
    match trapped {
        pdfboss_core::Trapped::True => "true",
        pdfboss_core::Trapped::False => "false",
        pdfboss_core::Trapped::Unknown => "unknown",
    }
}

fn tab_order_str(order: pdfboss_core::TabOrder) -> &'static str {
    match order {
        pdfboss_core::TabOrder::Row => "row",
        pdfboss_core::TabOrder::Column => "column",
        pdfboss_core::TabOrder::Structure => "structure",
    }
}

/// An object reference as the `(num, gen)` tuple the Python API uses.
pub(crate) fn ref_tuple(r: ObjRef) -> (u32, u16) {
    (r.num, r.gen)
}

/// A `str` as Python's `repr` writes it: single-quoted, with Rust's debug
/// escapes for anything unprintable.
pub(crate) fn repr_str(value: &str) -> String {
    format!("'{}'", value.escape_debug())
}

/// An optional `str` as Python's `repr` writes it.
pub(crate) fn repr_opt_str(value: Option<&str>) -> String {
    value.map_or_else(|| "None".to_owned(), repr_str)
}

/// An optional number as Python's `repr` writes it.
pub(crate) fn repr_opt<T: std::fmt::Display>(value: Option<T>) -> String {
    value.map_or_else(|| "None".to_owned(), |value| value.to_string())
}

/// An optional float, or list of floats, as Python's `repr` writes it:
/// `5.0` rather than `5`, `[1.0, 0.0]` rather than `[1, 0]`.
pub(crate) fn repr_opt_float<T: std::fmt::Debug>(value: Option<T>) -> String {
    value.map_or_else(|| "None".to_owned(), |value| format!("{value:?}"))
}

/// A bool as Python's `repr` writes it.
pub(crate) fn repr_bool(value: bool) -> &'static str {
    if value {
        return "True";
    }
    "False"
}

/// The page-reference index of a sync document, for resolving the pages
/// destinations name.
fn page_index_of(doc: &CoreDocument) -> catalog::PageIndex {
    catalog::page_index(doc.page_count(), |index| {
        doc.page(index).ok().and_then(|page| page.object_ref())
    })
}

/// The page-reference index of an async document; the page tree was
/// flattened at open, so no read happens here.
fn aio_page_index(doc: &AioDocument) -> catalog::PageIndex {
    catalog::page_index(doc.page_count(), |index| {
        doc.page(index).ok().and_then(|page| page.object_ref())
    })
}

/// Decodes each named destination's name as a text string and resolves
/// its page through `pages`.
fn named_destination_pairs(
    found: Vec<(Vec<u8>, pdfboss_core::Destination)>,
    pages: &catalog::PageIndex,
) -> Vec<(String, catalog::Destination)> {
    found
        .into_iter()
        .map(|(name, destination)| {
            (
                decode_text_string(&name),
                catalog::Destination::new(destination, pages),
            )
        })
        .collect()
}

/// Normalizes a possibly-negative sequence index against `count`.
/// Returns `None` when the index is out of range.
fn normalize_index(index: isize, count: usize) -> Option<usize> {
    let count = isize::try_from(count).ok()?;
    let idx = if index < 0 { index + count } else { index };
    if (0..count).contains(&idx) {
        Some(idx as usize)
    } else {
        None
    }
}

/// Maps the Python `fonts=` string to a [`pdfboss_render::GlyphPainting`] tier.
fn glyph_painting_from_str(s: &str) -> PyResult<pdfboss_render::GlyphPainting> {
    use pdfboss_render::GlyphPainting;
    match s {
        "embedded-only" => Ok(GlyphPainting::EmbeddedTrueTypeOnly),
        "all-embedded" => Ok(GlyphPainting::AllEmbedded),
        "full" => Ok(GlyphPainting::Full),
        other => Err(PyValueError::new_err(format!(
            "unknown fonts mode {other:?}: expected 'embedded-only', 'all-embedded' or 'full'"
        ))),
    }
}

/// Maps the Python `reading_order=` string to a
/// [`pdfboss_output::ReadingOrder`]: `"content"`, `"structure-tree"` or
/// `"geometric"`.
fn reading_order_from_str(s: &str) -> PyResult<pdfboss_output::ReadingOrder> {
    s.parse()
        .map_err(|e: pdfboss_core::Error| PyValueError::new_err(e.to_string()))
}

/// The async document's structure tree, loaded only when `order` reads by
/// it.
async fn structure_for(
    doc: &AioDocument,
    order: pdfboss_output::ReadingOrder,
) -> Option<pdfboss_core::StructureTree> {
    match order {
        pdfboss_output::ReadingOrder::StructureTree => doc.structure_tree().await,
        _ => None,
    }
}

/// Maps the Python `compression=` string to a
/// [`pdfboss_render::PngCompression`] level.
fn png_compression_from_str(s: &str) -> PyResult<pdfboss_render::PngCompression> {
    use pdfboss_render::PngCompression;
    match s {
        "none" => Ok(PngCompression::None),
        "fast" => Ok(PngCompression::Fast),
        "default" => Ok(PngCompression::Balanced),
        "best" => Ok(PngCompression::Best),
        other => Err(PyValueError::new_err(format!(
            "unknown compression {other:?}: expected 'none', 'fast', 'default' or 'best'"
        ))),
    }
}

/// Maps the Python `format=`, `compression=` and `quality=` arguments to a
/// [`pdfboss_render::ImageFormat`]; `compression` only shapes PNG and
/// `quality` only shapes JPEG.
fn image_format_from_str(
    format: &str,
    compression: &str,
    quality: i64,
) -> PyResult<pdfboss_render::ImageFormat> {
    use pdfboss_render::ImageFormat;
    let compression = png_compression_from_str(compression)?;
    if !(1..=100).contains(&quality) {
        return Err(PyValueError::new_err(format!(
            "quality must be between 1 and 100, got {quality}"
        )));
    }
    match ImageFormat::from_name(format) {
        Some(ImageFormat::Png(_)) => Ok(ImageFormat::Png(compression)),
        Some(ImageFormat::Jpeg { .. }) => Ok(ImageFormat::Jpeg {
            quality: quality as u8,
        }),
        Some(other) => Ok(other),
        None => Err(PyValueError::new_err(format!(
            "unknown format {format:?}: expected 'png', 'ppm', 'bmp' or 'jpeg'"
        ))),
    }
}

/// The core document behind a lock, shareable across threads.
///
/// [`CoreDocument`] itself is neither `Send` nor `Sync`: its interior
/// object cache uses `RefCell`s holding reference-counted entries. That
/// state is fully encapsulated — no reference-counted pointer or `RefCell`
/// borrow ever escapes the core API (cached objects are handed out as deep
/// clones) — so every touch of it happens inside a method call on the
/// Validates a render request and resolves it to [`RenderOptions`]: the
/// glyph-painting tier from `fonts`, and — at the `full` tier — a substitute
/// face directory from `font_dir` or the optional `pdfboss-fonts` data
/// package. `fonts=None` (the default) resolves to `"full"` when a face
/// source is at hand — an explicit `font_dir`, or the discovered package —
/// and degrades to `"all-embedded"` when neither is; only an explicit
/// `fonts="full"` without a source is an error. The package import needs
/// the GIL, so this runs on the calling thread, before any
/// `allow_threads`/coroutine boundary; both the sync and the async render
/// route through it, so the two cannot diverge in how they read these
/// arguments.
fn resolve_render_options(
    py: Python<'_>,
    scale: f32,
    fonts: Option<&str>,
    font_dir: Option<String>,
) -> PyResult<pdfboss_render::RenderOptions> {
    use pdfboss_render::{GlyphPainting, SubstituteSource};

    if !scale.is_finite() || scale <= 0.0 {
        return Err(PyValueError::new_err(
            "scale must be a positive, finite number",
        ));
    }
    let discovered_dir = |py: Python<'_>| -> PyResult<Option<String>> {
        match py.import("pdfboss_fonts") {
            Ok(module) => Ok(Some(module.getattr("font_dir")?.call0()?.extract()?)),
            Err(_) => Ok(None),
        }
    };
    let (glyph_painting, substitutes) = match fonts {
        None => match font_dir {
            Some(dir) => (GlyphPainting::Full, SubstituteSource::Dir(dir.into())),
            None => match discovered_dir(py)? {
                Some(dir) => (GlyphPainting::Full, SubstituteSource::Dir(dir.into())),
                None => (GlyphPainting::AllEmbedded, SubstituteSource::None),
            },
        },
        Some(s) => {
            let glyph_painting = glyph_painting_from_str(s)?;
            let substitutes = if glyph_painting == GlyphPainting::Full {
                if let Some(dir) = font_dir {
                    SubstituteSource::Dir(dir.into())
                } else {
                    match discovered_dir(py)? {
                        Some(dir) => SubstituteSource::Dir(dir.into()),
                        None => {
                            return Err(PyValueError::new_err(
                                "fonts=\"full\" requires the pdfboss-fonts package; \
                                 install it with `pip install pdfboss[full]`, or pass \
                                 an explicit font_dir=...",
                            ));
                        }
                    }
                }
            } else {
                SubstituteSource::None
            };
            (glyph_painting, substitutes)
        }
    };
    Ok(pdfboss_render::RenderOptions {
        glyph_painting,
        substitutes,
        ..Default::default()
    })
}

/// The one parsed document behind a [`Document`], shared by reference
/// from every handle that needs it. [`CoreDocument`] is single-threaded
/// by design (interior caches), so it never escapes this wrapper except
/// as a [`DocumentSeed`]; all direct access borrows the wrapped value,
/// and the [`Mutex`] serializes those calls. Every caller that takes the
/// lock does so with the GIL released: a render on another thread may
/// hold it for a whole page, and waiting for that must never stall the
/// interpreter.
struct SharedDocument(Mutex<CoreDocument>);

// SAFETY: see the type-level comment — the non-thread-safe interior state
// never escapes `CoreDocument`'s API, and the `Mutex` serializes all access
// to it, so moving or sharing the wrapper between threads is sound.
unsafe impl Send for SharedDocument {}
unsafe impl Sync for SharedDocument {}

impl SharedDocument {
    fn new(core: CoreDocument) -> Arc<Self> {
        Arc::new(SharedDocument(Mutex::new(core)))
    }

    /// Locks the document. A poisoned lock is recovered: the interior
    /// state is a plain object cache with no cross-call invariants.
    fn lock(&self) -> MutexGuard<'_, CoreDocument> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A loaded PDF document.
#[pyclass(frozen)]
struct Document {
    inner: Arc<SharedDocument>,
    /// The document's shareable core, taken from the shared document once
    /// and reused by every page lookup and fan-out after that, so none of
    /// them needs the lock a render on another thread may be holding.
    seed: OnceLock<DocumentSeed>,
    /// Fonts loaded once per document across every page render; handed to
    /// each page and to the `render_pages` fan-out workers.
    render_cache: Arc<RenderCache>,
    /// Fonts loaded once per document across every text extraction, page
    /// by page or whole; handed to each page like `render_cache`.
    text_cache: Arc<pdfboss_output::FontCache>,
}

#[pymethods]
impl Document {
    #[new]
    #[pyo3(signature = (path=None, *, data=None, password=""))]
    fn new(
        path: Option<PathBuf>,
        data: Option<&Bound<'_, PyAny>>,
        password: &str,
    ) -> PyResult<Self> {
        let core = match (path, data) {
            (Some(p), None) => CoreDocument::open_with_password(p, password).map_err(pdf_err)?,
            (None, Some(d)) => {
                CoreDocument::load_with_password(byte_arg(d)?, password).map_err(pdf_err)?
            }
            _ => {
                return Err(PyValueError::new_err(
                    "Document() takes exactly one of `path` or `data`",
                ))
            }
        };
        Ok(Document {
            inner: SharedDocument::new(core),
            seed: OnceLock::new(),
            render_cache: Arc::new(RenderCache::default()),
            text_cache: Arc::new(pdfboss_output::FontCache::default()),
        })
    }

    /// Number of pages in the document.
    #[getter]
    fn page_count(&self, py: Python<'_>) -> usize {
        self.known_page_count(py)
    }

    /// PDF version from the file header, e.g. "1.7".
    #[getter]
    fn version(&self, py: Python<'_>) -> String {
        version_string(self.with_shared(py, |doc| doc.version()))
    }

    /// Document metadata; only keys present in the file are included.
    #[getter]
    fn metadata<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let meta = self.with_shared(py, |doc| doc.metadata());
        metadata_dict(py, meta)
    }

    /// The language the catalog declares for the document's text (ISO
    /// 32000-1 14.9.2), e.g. "en-US"; None when it declares none.
    #[getter]
    fn language(&self, py: Python<'_>) -> Option<String> {
        self.with_shared(py, |doc| doc.language())
    }

    fn __len__(&self, py: Python<'_>) -> usize {
        self.known_page_count(py)
    }

    fn __getitem__(&self, py: Python<'_>, index: &Bound<'_, PyAny>) -> PyResult<Page> {
        // Accept an arbitrary Python object so that an index too large to
        // fit in `isize` surfaces as IndexError (the documented behavior)
        // rather than the OverflowError pyo3 would raise while coercing.
        let requested = index.extract::<isize>().ok();
        let seed = self.shared_seed(py);
        let count = seed.page_count();
        let Some(idx) = requested.and_then(|i| normalize_index(i, count)) else {
            return Err(PyIndexError::new_err(format!(
                "page index {index} out of range ({count} pages)"
            )));
        };
        // The page record comes off the seed's flattened tree through a
        // private materialization, so a render holding the shared document
        // on another thread is never waited for.
        let page = CoreDocument::from_seed(seed.clone())
            .page(idx)
            .map_err(pdf_err)?;
        Ok(Page {
            doc: Arc::clone(&self.inner),
            render_cache: Arc::clone(&self.render_cache),
            text_cache: Arc::clone(&self.text_cache),
            seed,
            page,
        })
    }

    /// Extracts text from all pages, joined by form feed ("\f").
    /// Releases the GIL and fans the pages out across the machine's cores:
    /// each worker thread holds its own fork of the document (shared bytes
    /// and cross-reference table, private caches), pulling page indexes from
    /// a shared counter so a slow page never idles the other cores.
    ///
    /// Per-page lenient like rendering: a page whose content will not
    /// fetch, decode, or parse contributes an empty string rather than
    /// failing the whole document. An error here means the document
    /// itself could not be read. `reading_order` is `"content"` (the
    /// default), `"structure-tree"` or `"geometric"`.
    /// `invisible_text=True` keeps content outside the page box — the
    /// pasteboard text a cropped export leaves in the stream, which no
    /// viewer shows.
    #[pyo3(signature = (*, reading_order = "content", invisible_text=false))]
    fn extract_text(
        &self,
        py: Python<'_>,
        reading_order: &str,
        invisible_text: bool,
    ) -> PyResult<String> {
        let seed = self.shared_seed(py);
        let fonts = Arc::clone(&self.text_cache);
        let order = reading_order_from_str(reading_order)?;
        let opts = pdfboss_output::TextOptions { invisible_text };
        py.allow_threads(move || {
            // The fan-out runs on a private materialization of the seed.
            let doc = CoreDocument::from_seed(seed);
            // `map_pages` visits exactly the materializable pages — the
            // flattened tree, not the declared `/Count`, which on a damaged
            // file can exceed (or fall short of) what the tree yields. The
            // document's font cache serves every worker, so a font loads
            // once per document rather than once per page, and the
            // optional-content state and the structure tree load once too;
            // each worker walks its pages over its own fork of the tree.
            let oc = doc.oc_state();
            let structure = pdfboss_output::structure_for(&doc, order);
            let texts = pdfboss_core::map_pages_forking(
                &doc,
                || structure.clone(),
                |structure, doc, page| {
                    let (text, _) = pdfboss_core::source::block_on(
                        pdfboss_output::extract_text_reporting_cached_with_opts(
                            pdfboss_core::Immediate(doc),
                            page,
                            &fonts,
                            oc.as_ref(),
                            structure.as_ref(),
                            order,
                            opts,
                        ),
                    )?;
                    Ok(text)
                },
            );
            let mut out = String::new();
            for (i, text) in texts.into_iter().enumerate() {
                if i > 0 {
                    out.push('\u{c}');
                }
                out.push_str(&text.map_err(pdf_err)?);
            }
            Ok(out)
        })
    }

    /// Extracts the whole document as markdown: headings, lists and tables
    /// inferred from layout, with font sizes judged across the document.
    /// Same fan-out, per-page leniency and `reading_order` as
    /// `extract_text`.
    /// `invisible_text=True` keeps content outside each page's box, like
    /// `extract_text`.
    #[pyo3(signature = (*, reading_order = "content", invisible_text=false))]
    fn extract_markdown(
        &self,
        py: Python<'_>,
        reading_order: &str,
        invisible_text: bool,
    ) -> PyResult<String> {
        let seed = self.shared_seed(py);
        let order = reading_order_from_str(reading_order)?;
        let opts = pdfboss_output::TextOptions { invisible_text };
        py.allow_threads(move || {
            let doc = CoreDocument::from_seed(seed);
            pdfboss_output::extract_markdown_opts(&doc, order, opts).map_err(pdf_err)
        })
    }

    /// The document's layout: per page, the headings, paragraphs, lists and
    /// tables `extract_markdown` renders, each a `LayoutBlock` with its box.
    /// Heading sizes and running headers and footers are judged across the
    /// whole document; `pages` (0-based, negative from the end) picks which
    /// pages are returned, in the order given. The keyword arguments past
    /// `invisible_text` tune the thresholds the blocks are cut by.
    #[pyo3(signature = (pages=None, *, reading_order = "content", invisible_text=false, **knobs))]
    fn layout(
        &self,
        py: Python<'_>,
        pages: Option<Vec<isize>>,
        reading_order: &str,
        invisible_text: bool,
        knobs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Vec<Vec<layout::LayoutBlock>>> {
        let seed = self.shared_seed(py);
        let order = reading_order_from_str(reading_order)?;
        let opts = pdfboss_output::TextOptions { invisible_text };
        let options = layout::layout_options(knobs)?;
        let layouts = py.allow_threads(move || {
            let doc = CoreDocument::from_seed(seed);
            pdfboss_output::extract_layout_opts(&doc, order, opts, &options).map_err(pdf_err)
        })?;
        layout::selected_pages(&layouts, pages)
    }

    /// Renders every page (or the 0-based `pages` given, in the order given)
    /// to image bytes (PNG unless `format` says otherwise), fanned out
    /// across the machine's cores — same arguments and leniency as
    /// `Page.render`, one image per page. For a multi-page document this is
    /// the convenient fast path: one call renders them all at once, where
    /// per-page `render` calls only parallelize if you run them from your
    /// own threads.
    #[pyo3(signature = (pages=None, scale=1.0, fonts=None, font_dir=None, compression="default", format="png", quality=90))]
    #[allow(clippy::too_many_arguments)]
    fn render_pages<'py>(
        &self,
        py: Python<'py>,
        pages: Option<Vec<usize>>,
        scale: f32,
        fonts: Option<&str>,
        font_dir: Option<String>,
        compression: &str,
        format: &str,
        quality: i64,
    ) -> PyResult<Vec<Bound<'py, PyBytes>>> {
        let mut opts = resolve_render_options(py, scale, fonts, font_dir)?;
        opts.cache = Some(Arc::clone(&self.render_cache));
        let format = image_format_from_str(format, compression, quality)?;
        let seed = self.shared_seed(py);
        let images = py.allow_threads(move || {
            // The fan-out runs on a private materialization of the seed.
            let doc = CoreDocument::from_seed(seed);
            let outcomes = match &pages {
                None => pdfboss_core::map_pages(&doc, |doc, page| {
                    let (pix, _) = pdfboss_render::render_page_reporting(doc, page, scale, &opts)?;
                    pix.encode(format)
                }),
                Some(wanted) => {
                    // An explicit list renders exactly those pages, in the
                    // order given. The fan-out still runs over the whole
                    // selection: each worker resolves its own page index.
                    let selection: Vec<usize> = wanted.clone();
                    let seed = doc.seed();
                    let next = std::sync::atomic::AtomicUsize::new(0);
                    let slots: Vec<std::sync::OnceLock<Result<Vec<u8>, pdfboss_core::Error>>> = (0
                        ..selection.len())
                        .map(|_| std::sync::OnceLock::new())
                        .collect();
                    let workers = std::thread::available_parallelism()
                        .map(std::num::NonZeroUsize::get)
                        .unwrap_or(1)
                        .min(selection.len().max(1));
                    std::thread::scope(|scope| {
                        for _ in 0..workers {
                            let seed = seed.clone();
                            let (next, slots, selection, opts) = (&next, &slots, &selection, &opts);
                            scope.spawn(move || {
                                let worker = pdfboss_core::Document::from_seed(seed);
                                loop {
                                    let s = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                    if s >= selection.len() {
                                        break;
                                    }
                                    let outcome = worker.page(selection[s]).and_then(|page| {
                                        let (pix, _) = pdfboss_render::render_page_reporting(
                                            &worker, &page, scale, opts,
                                        )?;
                                        pix.encode(format)
                                    });
                                    slots[s].set(outcome).ok();
                                }
                            });
                        }
                    });
                    slots
                        .into_iter()
                        .map(|slot| {
                            slot.into_inner().unwrap_or_else(|| {
                                Err(pdfboss_core::Error::Decode(
                                    "render worker produced no output".into(),
                                ))
                            })
                        })
                        .collect()
                }
            };
            outcomes
                .into_iter()
                .map(|image| image.map_err(pdf_err))
                .collect::<PyResult<Vec<Vec<u8>>>>()
        })?;
        Ok(images
            .into_iter()
            .map(|image| PyBytes::new(py, &image))
            .collect())
    }

    /// Lazily iterates the document's elements: physical file structure in
    /// file order, then logical document structure in document order.
    /// Nothing is parsed or decoded before it is yielded. Releases the GIL
    /// while the iterator is set up.
    #[pyo3(signature = (*, physical=true, logical=true, pages=None, content_ops=false))]
    fn elements(
        &self,
        py: Python<'_>,
        physical: bool,
        logical: bool,
        pages: Option<Vec<usize>>,
        content_ops: bool,
    ) -> ElementIter {
        let opts = ElementOpts {
            physical,
            logical,
            pages,
            content_ops,
        };
        let doc = Arc::clone(&self.inner);
        let iter = py.allow_threads(|| {
            let guard = doc.lock();
            let core: &CoreDocument = &guard;
            // SAFETY: the borrow is extended to 'static. The Arc stored in
            // the returned ElementIter keeps the CoreDocument alive at a
            // stable heap address (it lives inside the Arc'd
            // SharedDocument), and ElementIter only advances the iterator
            // while re-holding the document mutex. See SharedElements.
            let core: &'static CoreDocument =
                unsafe { std::mem::transmute::<&CoreDocument, &'static CoreDocument>(core) };
            SharedElements(Mutex::new(core.elements(opts)))
        });
        ElementIter { doc, iter }
    }

    /// Lazily iterates the document's styled text spans, page by page:
    /// every page's, or the 0-based `pages` given, in the order given.
    /// Each step releases the GIL, runs on a private materialization of
    /// the document, and shares one font cache across the walk, so a font
    /// loads once for the document. Each page's spans come in the
    /// `reading_order` given, as `extract_text` reads them.
    #[pyo3(signature = (pages=None, *, reading_order = "content"))]
    fn spans(
        &self,
        py: Python<'_>,
        pages: Option<Vec<usize>>,
        reading_order: &str,
    ) -> PyResult<SpanIter> {
        let order = reading_order_from_str(reading_order)?;
        let seed = self.shared_seed(py);
        let pages = pages.unwrap_or_else(|| (0..seed.page_count()).collect());
        Ok(SpanIter {
            state: Mutex::new(SpanIterState {
                seed,
                fonts: FontCache::default(),
                order,
                pages: pages.into_iter(),
                buffer: Vec::new().into_iter(),
            }),
        })
    }

    /// The interactive form dictionary: the root fields and the defaults
    /// their widgets are drawn with. `None` for a document without a form.
    fn interactive_form(&self, py: Python<'_>) -> Option<forms::InteractiveForm> {
        self.with_shared(py, |doc| {
            doc.interactive_form().map(forms::InteractiveForm::from)
        })
    }

    /// Every field of the interactive form, depth first from the root
    /// fields in the order written, each with the inheritable entries
    /// taken from the nearest ancestor that has them. Empty without a
    /// form. Releases the GIL while the field tree is read.
    fn form_fields(&self, py: Python<'_>) -> Vec<forms::FormField> {
        let inner = Arc::clone(&self.inner);
        py.allow_threads(move || inner.lock().form_fields())
            .into_iter()
            .map(forms::FormField::from)
            .collect()
    }

    /// The outline, the bookmark panel: the top-level items with their
    /// children in panel order, each destination's page resolved to its
    /// 0-based index. Empty without one. Releases the GIL.
    fn outline(&self, py: Python<'_>) -> Vec<catalog::OutlineItem> {
        let inner = Arc::clone(&self.inner);
        py.allow_threads(move || {
            let doc = inner.lock();
            let pages = page_index_of(&doc);
            catalog::outline_items(doc.outline(), &pages)
        })
    }

    /// The named destinations from the catalog's `/Dests` dictionary and
    /// its `/Names` tree, as a dict from the decoded name to its
    /// destination. Releases the GIL while they are read.
    fn named_destinations<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let inner = Arc::clone(&self.inner);
        let found = py.allow_threads(move || {
            let doc = inner.lock();
            let pages = page_index_of(&doc);
            named_destination_pairs(doc.named_destinations(), &pages)
        });
        let out = PyDict::new(py);
        for (name, destination) in found {
            out.set_item(name, destination)?;
        }
        Ok(out)
    }

    /// The page-numbering ranges, sorted by first page; `None` when the
    /// document defines none.
    fn page_labels(&self, py: Python<'_>) -> Option<Vec<catalog::PageLabel>> {
        self.with_shared(py, |doc| {
            let ranges = doc.page_labels()?;
            Some(ranges.into_iter().map(catalog::PageLabel::from).collect())
        })
    }

    /// The label the page at 0-based `index` shows, such as `"iv"` or
    /// `"A-3"`; `None` when the document defines no page labels or has no
    /// such page.
    fn page_label(&self, py: Python<'_>, index: usize) -> Option<String> {
        self.with_shared(py, |doc| doc.page_label(index))
    }

    /// The files embedded at document level, the attachments, in the
    /// order of the catalog's name tree; `embedded_file_data` reads one.
    /// Releases the GIL while they are read.
    fn embedded_files(&self, py: Python<'_>) -> Vec<catalog::EmbeddedFile> {
        self.with_shared(py, |doc| doc.embedded_files())
            .into_iter()
            .map(catalog::EmbeddedFile::from)
            .collect()
    }

    /// The decoded bytes of an embedded file. Releases the GIL. Raises
    /// `PdfError` when the specification embeds no stream or the stream
    /// will not decode.
    fn embedded_file_data<'py>(
        &self,
        py: Python<'py>,
        file: PyRef<'py, catalog::EmbeddedFile>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let inner = Arc::clone(&self.inner);
        let spec = file.inner.clone();
        let bytes = py
            .allow_threads(move || inner.lock().embedded_file_data(&spec))
            .map_err(pdf_err)?;
        Ok(PyBytes::new(py, &bytes))
    }

    /// The decoded bytes of the stream a file specification embeds, such
    /// as a file attachment annotation's `file`. Releases the GIL. Raises
    /// `PdfError` when the specification embeds no stream or the stream
    /// will not decode.
    fn file_spec_data<'py>(
        &self,
        py: Python<'py>,
        spec: PyRef<'py, annotations::FileSpec>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let inner = Arc::clone(&self.inner);
        let spec = spec.inner.clone();
        let bytes = py
            .allow_threads(move || inner.lock().file_spec_data(&spec))
            .map_err(pdf_err)?;
        Ok(PyBytes::new(py, &bytes))
    }

    /// The actions the catalog's `/AA` dictionary fires around closing,
    /// saving and printing the document, in table order; empty without
    /// one. Releases the GIL while they are read.
    fn additional_actions(&self, py: Python<'_>) -> PyResult<Vec<annotations::TriggeredAction>> {
        let inner = Arc::clone(&self.inner);
        let (found, pages) = py.allow_threads(move || {
            let doc = inner.lock();
            (doc.additional_actions(), page_index_of(&doc))
        });
        annotations::triggered_actions(py, found, &pages)
    }

    /// The viewer preferences the catalog declares; `None` without the
    /// dictionary. Releases the GIL while they are read.
    fn viewer_preferences(&self, py: Python<'_>) -> Option<catalog::ViewerPreferences> {
        self.with_shared(py, |doc| doc.viewer_preferences())
            .map(catalog::ViewerPreferences::from)
    }

    /// The developer extensions the catalog declares, sorted by prefix.
    /// Releases the GIL while they are read.
    fn extensions(&self, py: Python<'_>) -> Vec<catalog::DeveloperExtension> {
        self.with_shared(py, |doc| doc.extensions())
            .into_iter()
            .map(catalog::DeveloperExtension::from)
            .collect()
    }

    /// The linearization parameter dictionary, the first object of a
    /// linearized file, as written; `None` when the file has none.
    /// Releases the GIL while it is read.
    fn linearization(&self, py: Python<'_>) -> Option<document::Linearization> {
        self.with_shared(py, |doc| doc.linearization())
            .map(document::Linearization::from)
    }

    /// Whether the file is linearized and its parameter dictionary still
    /// describes it: a stale declared length after an appended update
    /// makes the file ordinary PDF.
    fn is_linearized(&self, py: Python<'_>) -> bool {
        self.with_shared(py, |doc| doc.is_linearized())
    }

    /// The optional content groups (PDF layers) the catalog declares, in
    /// `/OCGs` order, each with its state under `event`: `"view"` (the
    /// default, what a viewer shows on screen and what text extraction and
    /// rendering use), `"print"`, `"export"`, or `None` for the default
    /// configuration alone, without any usage application. Releases the
    /// GIL while they are read.
    #[pyo3(signature = (event="view"))]
    fn optional_content_groups(
        &self,
        py: Python<'_>,
        event: Option<&str>,
    ) -> PyResult<Vec<document::OptionalContentGroup>> {
        let event = document::event_from_py(event)?;
        let inner = Arc::clone(&self.inner);
        Ok(py
            .allow_threads(move || inner.lock().optional_content_groups(event))
            .into_iter()
            .map(document::OptionalContentGroup::from)
            .collect())
    }

    /// The output intents the catalog declares, in array order. Releases
    /// the GIL while they are read.
    fn output_intents(&self, py: Python<'_>) -> Vec<document::OutputIntent> {
        let inner = Arc::clone(&self.inner);
        py.allow_threads(move || inner.lock().output_intents())
            .into_iter()
            .map(document::OutputIntent::from)
            .collect()
    }

    /// The page-piece data the catalog carries, one entry per product
    /// sorted by product name; `Page.piece_info` reads a page's. Releases
    /// the GIL while it is read.
    fn piece_info(&self, py: Python<'_>) -> Vec<document::PagePiece> {
        let inner = Arc::clone(&self.inner);
        py.allow_threads(move || inner.lock().piece_info())
            .into_iter()
            .map(document::PagePiece::from)
            .collect()
    }

    /// The article threads the catalog declares, each with its beads in
    /// reading order and their pages resolved to 0-based indices.
    /// Releases the GIL while they are read.
    fn articles(&self, py: Python<'_>) -> Vec<document::ArticleThread> {
        let inner = Arc::clone(&self.inner);
        py.allow_threads(move || {
            let doc = inner.lock();
            let pages = page_index_of(&doc);
            document::article_threads(doc.articles(), &pages)
        })
    }

    /// The catalog's permission handlers, the certifying and usage
    /// rights signatures read as data; `None` without the dictionary.
    /// Releases the GIL while they are read.
    fn permission_handlers(&self, py: Python<'_>) -> Option<document::PermissionHandlers> {
        self.with_shared(py, |doc| doc.permission_handlers())
            .map(document::PermissionHandlers::from)
    }

    /// The version the file declares: the header's, raised by a later one in
    /// the catalog, e.g. "2.0". Releases the GIL while it is read.
    fn effective_version(&self, py: Python<'_>) -> String {
        version_string(self.with_shared(py, |doc| doc.effective_version()))
    }

    /// Whether the document has been trapped for printing: `"true"`,
    /// `"false"` or `"unknown"`. Releases the GIL while it is read.
    fn trapped(&self, py: Python<'_>) -> &'static str {
        trapped_str(self.with_shared(py, |doc| doc.trapped()))
    }

    /// The catalog's XMP packet, decoded and not interpreted; `None`
    /// without one. Releases the GIL. Raises `PdfError` when the stream
    /// will not decode.
    fn xmp_metadata<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyBytes>>> {
        let packet = self
            .with_shared(py, |doc| doc.xmp_metadata())
            .map_err(pdf_err)?;
        Ok(packet.map(|bytes| PyBytes::new(py, &bytes)))
    }

    /// The pages and invisible page templates the catalog names for use in
    /// forms, pages first. Releases the GIL while they are read.
    fn named_pages(&self, py: Python<'_>) -> Vec<collection::NamedPage> {
        self.with_shared(py, |doc| doc.named_pages())
            .into_iter()
            .map(collection::NamedPage::from)
            .collect()
    }

    /// How the catalog presents the embedded files as a collection; `None`
    /// for an ordinary document. Releases the GIL while it is read.
    fn collection(&self, py: Python<'_>) -> Option<collection::Collection> {
        self.with_shared(py, |doc| doc.collection())
            .map(collection::Collection::from)
    }

    /// The streams of the form's XFA resource in order; empty without one.
    /// Releases the GIL while they are read.
    fn xfa_packets(&self, py: Python<'_>) -> Vec<forms::XfaPacket> {
        self.with_shared(py, |doc| doc.xfa_packets())
            .into_iter()
            .map(forms::XfaPacket::from)
            .collect()
    }

    /// The decoded bytes of one XFA packet, its XML not interpreted.
    /// Releases the GIL. Raises `PdfError` when the stream will not decode.
    fn xfa_packet_data<'py>(
        &self,
        py: Python<'py>,
        packet: PyRef<'py, forms::XfaPacket>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let packet = packet.inner.clone();
        let bytes = self
            .with_shared(py, move |doc| doc.xfa_packet_data(&packet))
            .map_err(pdf_err)?;
        Ok(PyBytes::new(py, &bytes))
    }

    /// What the catalog's permission handlers declare, read as data and
    /// neither verified nor enforced; `None` without the dictionary.
    /// Releases the GIL while it is read.
    fn permission_references(&self, py: Python<'_>) -> Option<signatures::PermissionReferences> {
        self.with_shared(py, |doc| doc.permission_references())
            .map(signatures::PermissionReferences::from)
    }

    /// The references of the signature a field holds; empty for an
    /// unsigned field or one of another type. Releases the GIL.
    fn signature_references<'py>(
        &self,
        py: Python<'py>,
        field: PyRef<'py, forms::FormField>,
    ) -> Vec<signatures::SignatureReference> {
        let field = field.inner.clone();
        let found = self.with_shared(py, move |doc| {
            pdfboss_core::block_on(field.signature_references_with(&pdfboss_core::Immediate(doc)))
        });
        signatures::signature_references(found)
    }

    /// The requirements the catalog lists, in order: the features a reader
    /// needs to show the document as intended, each with the handlers for
    /// a reader that lacks it. Releases the GIL while they are read.
    fn requirements(&self, py: Python<'_>) -> Vec<document::Requirement> {
        let inner = Arc::clone(&self.inner);
        py.allow_threads(move || inner.lock().requirements())
            .into_iter()
            .map(document::Requirement::from)
            .collect()
    }

    /// The catalog's legal attestation: the counts of content a certifying
    /// signature cannot vouch for and the signer's statement about it;
    /// `None` without the dictionary. Releases the GIL.
    fn legal_attestation(&self, py: Python<'_>) -> Option<document::LegalAttestation> {
        let inner = Arc::clone(&self.inner);
        py.allow_threads(move || inner.lock().legal_attestation())
            .map(document::LegalAttestation::from)
    }
}

impl Document {
    /// Reads from the shared document with the GIL released, so a thread
    /// waiting for the lock behind a render never stalls the interpreter.
    fn with_shared<R: Send>(
        &self,
        py: Python<'_>,
        read: impl FnOnce(&CoreDocument) -> R + Send,
    ) -> R {
        let inner = Arc::clone(&self.inner);
        py.allow_threads(move || read(&inner.lock()))
    }

    /// The document's shareable core. The first call takes it from the
    /// shared document (GIL released, page tree forced once); every later
    /// call clones the stored seed without touching the lock. Page lookups,
    /// fan-outs and the `write` submodule's `Update` all build their
    /// private `CoreDocument`s from it.
    pub(crate) fn shared_seed(&self, py: Python<'_>) -> DocumentSeed {
        if let Some(seed) = self.seed.get() {
            return seed.clone();
        }
        let seed = self.with_shared(py, |doc| doc.seed());
        self.seed.get_or_init(|| seed).clone()
    }

    /// The page count: off the stored seed once there is one (the shared
    /// document's tree is flattened by then, so both report the same
    /// length), otherwise the shared document's walked count.
    fn known_page_count(&self, py: Python<'_>) -> usize {
        match self.seed.get() {
            Some(seed) => seed.page_count(),
            None => self.with_shared(py, |doc| doc.page_count()),
        }
    }
}

/// A single page of a document.
/// One embedded image extracted from a page: PNG-encoded pixels at the
/// image's own native dimensions, straight alpha, `/SMask` applied.
#[pyclass(frozen)]
struct PageImage {
    width: u32,
    height: u32,
    data: Py<PyBytes>,
}

#[pymethods]
impl PageImage {
    /// Native pixel width of the embedded image.
    #[getter]
    fn width(&self) -> u32 {
        self.width
    }

    /// Native pixel height of the embedded image.
    #[getter]
    fn height(&self) -> u32 {
        self.height
    }

    /// The image re-encoded as PNG (RGBA8).
    #[getter]
    fn data<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        self.data.bind(py).clone()
    }

    fn __repr__(&self) -> String {
        format!("PageImage(width={}, height={})", self.width, self.height)
    }
}

/// One image a page draws, where it is drawn: the device-space box of
/// image space's unit square under the CTM at its `Do` (or `BI`), plus the
/// native size and stencil flag its dictionary states. Placement, not
/// pixels: `Page.extract_images` decodes the content.
#[pyclass(frozen)]
struct PlacedImage {
    inner: pdfboss_text::PlacedImage,
}

#[pymethods]
impl PlacedImage {
    /// 0-based index of the page the image is drawn on.
    #[getter]
    fn page(&self) -> usize {
        self.inner.page
    }

    /// Device-space box `(x0, y0, x1, y1)`, y-up and normalized: the box
    /// around the image's four corners under the CTM, so a rotated image
    /// reports the box around its outline. Unclipped to the page's boxes.
    #[getter]
    fn bbox(&self) -> (f32, f32, f32, f32) {
        rect_tuple(self.inner.bbox)
    }

    /// Native pixel width (`/Width`); 0 when the dictionary states none.
    #[getter]
    fn width(&self) -> u32 {
        self.inner.width
    }

    /// Native pixel height (`/Height`); 0 when the dictionary states none.
    #[getter]
    fn height(&self) -> u32 {
        self.inner.height
    }

    /// `/ImageMask true`: a 1-bit stencil painting the fill color, which
    /// `extract_images` skips.
    #[getter]
    fn stencil(&self) -> bool {
        self.inner.stencil
    }

    /// Drawn by an inline `BI … ID … EI` sequence rather than a `Do`.
    #[getter]
    fn inline(&self) -> bool {
        self.inner.inline
    }

    fn __repr__(&self) -> String {
        let (x0, y0, x1, y1) = rect_tuple(self.inner.bbox);
        format!(
            "PlacedImage(page={}, bbox=({x0}, {y0}, {x1}, {y1}), width={}, height={})",
            self.inner.page, self.inner.width, self.inner.height
        )
    }
}

/// Builds the `PageImage` list from encoded `(width, height, png)` rows;
/// the shared shape of the sync and async extraction returns.
fn page_images_from(
    py: Python<'_>,
    rows: Vec<(u32, u32, Vec<u8>)>,
) -> PyResult<Vec<Py<PageImage>>> {
    rows.into_iter()
        .map(|(width, height, png)| {
            Py::new(
                py,
                PageImage {
                    width,
                    height,
                    data: PyBytes::new(py, &png).unbind(),
                },
            )
        })
        .collect()
}

/// Encodes extracted pixmaps as `(width, height, png)` rows.
fn encode_page_images(
    pixmaps: Vec<pdfboss_render::Pixmap>,
    compression: pdfboss_render::PngCompression,
) -> PyResult<Vec<(u32, u32, Vec<u8>)>> {
    pixmaps
        .into_iter()
        .map(|pix| {
            let png = pix.encode_png_with(compression).map_err(pdf_err)?;
            Ok((pix.width, pix.height, png))
        })
        .collect()
}

#[pyclass(frozen)]
struct Page {
    /// The parsed document, shared with every other handle. A sequential
    /// caller's renders reuse it uncontended — its object and stream
    /// caches accumulate across the document's pages — while concurrent
    /// callers fall back to a private materialization below.
    doc: Arc<SharedDocument>,
    /// Fonts loaded once per document across every page render
    /// (`RenderOptions::cache`); shared by all of this document's pages.
    render_cache: Arc<RenderCache>,
    /// Fonts loaded once per document across every text extraction; shared
    /// by all of this document's pages the same way.
    text_cache: Arc<pdfboss_output::FontCache>,
    /// The document's shareable core: the fallback that keeps per-page
    /// work lock-free when another thread holds the shared document.
    seed: DocumentSeed,
    page: CorePage,
}

#[pymethods]
impl Page {
    /// 0-based page index.
    #[getter]
    fn number(&self) -> usize {
        self.page.index
    }

    /// Page width in points (after rotation).
    #[getter]
    fn width(&self) -> f32 {
        self.page.size().0
    }

    /// Page height in points (after rotation).
    #[getter]
    fn height(&self) -> f32 {
        self.page.size().1
    }

    /// Page rotation in degrees: 0, 90, 180 or 270.
    #[getter]
    fn rotation(&self) -> i32 {
        self.page.rotate
    }

    /// The media box `(x0, y0, x1, y1)` in unrotated PDF user space;
    /// US Letter (0, 0, 612, 792) when the file declares none.
    #[getter]
    fn media_box(&self) -> (f32, f32, f32, f32) {
        rect_tuple(self.page.media_box)
    }

    /// The crop box, clipped to the media box; defaults to the media box.
    #[getter]
    fn crop_box(&self) -> (f32, f32, f32, f32) {
        rect_tuple(self.page.crop_box)
    }

    /// The bleed box, clipped to the media box; defaults to the crop box.
    #[getter]
    fn bleed_box(&self) -> (f32, f32, f32, f32) {
        rect_tuple(self.page.bleed_box)
    }

    /// The trim box, clipped to the media box; defaults to the crop box.
    #[getter]
    fn trim_box(&self) -> (f32, f32, f32, f32) {
        rect_tuple(self.page.trim_box)
    }

    /// The art box, clipped to the media box; defaults to the crop box.
    #[getter]
    fn art_box(&self) -> (f32, f32, f32, f32) {
        rect_tuple(self.page.art_box)
    }

    /// Extracts the page's text. Releases the GIL and runs on a private
    /// materialization of the document, so extractions of different pages
    /// proceed in parallel when called from multiple Python threads.
    /// `reading_order` is `"content"` (the default), `"structure-tree"` or
    /// `"geometric"`.
    /// `invisible_text=True` keeps content outside the page box — the
    /// pasteboard text a cropped export leaves in the stream, which no
    /// viewer shows.
    #[pyo3(signature = (*, reading_order = "content", invisible_text=false))]
    fn extract_text(
        &self,
        py: Python<'_>,
        reading_order: &str,
        invisible_text: bool,
    ) -> PyResult<String> {
        let order = reading_order_from_str(reading_order)?;
        let opts = pdfboss_output::TextOptions { invisible_text };
        py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            let (text, _) = pdfboss_output::extract_text_reporting_cached_opts(
                &doc,
                &self.page,
                &self.text_cache,
                order,
                opts,
            )
            .map_err(pdf_err)?;
            Ok(text)
        })
    }

    /// Extracts the page's markdown, ranking heading sizes against that page
    /// alone. `Document.extract_markdown` is the better answer whenever the
    /// whole document is at hand. Same `reading_order` as `extract_text`.
    /// `invisible_text=True` keeps content outside the page box, like
    /// `extract_text`.
    #[pyo3(signature = (*, reading_order = "content", invisible_text=false))]
    fn extract_markdown(
        &self,
        py: Python<'_>,
        reading_order: &str,
        invisible_text: bool,
    ) -> PyResult<String> {
        let order = reading_order_from_str(reading_order)?;
        let opts = pdfboss_output::TextOptions { invisible_text };
        py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            pdfboss_output::extract_page_markdown_opts(&doc, &self.page, order, opts)
                .map_err(pdf_err)
        })
    }

    /// The page's layout blocks, ranking heading sizes against that page
    /// alone; `Document.layout` is the better answer whenever the whole
    /// document is at hand. Same keyword arguments as `Document.layout`.
    #[pyo3(signature = (*, reading_order = "content", invisible_text=false, **knobs))]
    fn layout(
        &self,
        py: Python<'_>,
        reading_order: &str,
        invisible_text: bool,
        knobs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Vec<layout::LayoutBlock>> {
        let order = reading_order_from_str(reading_order)?;
        let opts = pdfboss_output::TextOptions { invisible_text };
        let options = layout::layout_options(knobs)?;
        let page_layout = py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            pdfboss_output::extract_page_layout_opts(&doc, &self.page, order, opts, &options)
                .map_err(pdf_err)
        })?;
        Ok(layout::blocks_of(&page_layout))
    }

    /// The page's styled text spans, in the `reading_order` given (the
    /// content stream's emission order by default). Releases the GIL and
    /// runs on a private materialization of the document, like
    /// `extract_text`. Lenient the same way: unreadable content yields no
    /// spans rather than raising.
    #[pyo3(signature = (*, reading_order = "content"))]
    fn spans(&self, py: Python<'_>, reading_order: &str) -> PyResult<Vec<Span>> {
        let order = reading_order_from_str(reading_order)?;
        py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            let (spans, _) = pdfboss_text::extract_spans_reporting_cached(
                &doc,
                &self.page,
                &self.text_cache,
                order,
            )
            .map_err(pdf_err)?;
            Ok(spans.into_iter().map(|inner| Span { inner }).collect())
        })
    }

    /// Every image the page draws, where it draws it: one `PlacedImage` per
    /// draw in drawing order, each with the device-space box of the image's
    /// unit square under the CTM at its `Do` (or `BI`), its native size and
    /// its stencil flag — no pixel decoded. Images in optional-content
    /// layers the document turns off are excluded, like text; stencil masks
    /// are included, unlike `extract_images`. Releases the GIL and runs on a
    /// private materialization of the document, like `spans`; lenient the
    /// same way.
    fn images(&self, py: Python<'_>) -> PyResult<Vec<PlacedImage>> {
        py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            let (images, _) =
                pdfboss_text::placed_images_reporting_cached(&doc, &self.page, &self.text_cache)
                    .map_err(pdf_err)?;
            Ok(images
                .into_iter()
                .map(|inner| PlacedImage { inner })
                .collect())
        })
    }

    /// Renders the page and returns the encoded image: PNG unless `format`
    /// is `"ppm"` or `"bmp"`. Releases the GIL while the
    /// rasterization and encoding run, on a private materialization of
    /// the document — no lock is held, so renders called from multiple
    /// Python threads run truly in parallel (or let
    /// `Document.render_pages` do the fan-out for you).
    ///
    /// `fonts="full"` substitutes replacement faces for non-embedded fonts.
    /// Faces come from an explicit `font_dir=...`, or else are discovered by
    /// importing the optional `pdfboss-fonts` data package; if neither is
    /// available this raises `ValueError` with an actionable install
    /// message rather than silently degrading or leaking a raw import
    /// error.
    ///
    /// `format` picks the file format: `"png"`, `"ppm"` (binary P6, RGB),
    /// `"bmp"` (24-bit) or `"jpeg"` (`"jpg"` is accepted too). PPM and BMP
    /// are a header plus the pixels, dropping alpha; `compression` trades
    /// PNG encode time against file size: `"none"`, `"fast"`, `"default"`
    /// or `"best"`, and only shapes PNG; `quality` (1 to 100) is the JPEG
    /// quality and only shapes JPEG. Apart from JPEG, every choice produces
    /// the same pixels.
    ///
    /// Content pdfboss cannot read is skipped, so a page can come out blank
    /// without raising. Use `render_reporting` to see what was dropped.
    #[pyo3(signature = (scale=1.0, fonts=None, font_dir=None, compression="default", format="png", quality=90))]
    #[allow(clippy::too_many_arguments)]
    fn render<'py>(
        &self,
        py: Python<'py>,
        scale: f32,
        fonts: Option<&str>,
        font_dir: Option<String>,
        compression: &str,
        format: &str,
        quality: i64,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let rendered =
            self.render_reporting(py, scale, fonts, font_dir, compression, format, quality)?;
        Ok(rendered.0)
    }

    /// Renders the page like `render`, returning `(png_bytes, warnings)`.
    ///
    /// `warnings` is one human-readable line per distinct piece of content
    /// the render had to drop or approximate, e.g. `"1 image skipped:
    /// the data could not be interpreted"`. It is empty when the page
    /// rasterized exactly as it describes itself, so a blank page is never
    /// mistaken for a clean render.
    #[pyo3(signature = (scale=1.0, fonts=None, font_dir=None, compression="default", format="png", quality=90))]
    #[allow(clippy::too_many_arguments)]
    fn render_reporting<'py>(
        &self,
        py: Python<'py>,
        scale: f32,
        fonts: Option<&str>,
        font_dir: Option<String>,
        compression: &str,
        format: &str,
        quality: i64,
    ) -> PyResult<(Bound<'py, PyBytes>, Vec<String>)> {
        let mut opts = resolve_render_options(py, scale, fonts, font_dir)?;
        opts.cache = Some(Arc::clone(&self.render_cache));
        let format = image_format_from_str(format, compression, quality)?;
        let (image, warnings) = py.allow_threads(|| {
            // Uncontended, reuse the shared parsed document so fonts,
            // images and decoded streams carry across this document's
            // pages; under contention, render on a private
            // materialization exactly as before.
            let (pixmap, report) = match self.doc.0.try_lock() {
                Ok(doc) => pdfboss_render::render_page_reporting(&doc, &self.page, scale, &opts)
                    .map_err(pdf_err)?,
                Err(_) => {
                    let doc = CoreDocument::from_seed(self.seed.clone());
                    pdfboss_render::render_page_reporting(&doc, &self.page, scale, &opts)
                        .map_err(pdf_err)?
                }
            };
            Ok::<_, PyErr>((pixmap.encode(format).map_err(pdf_err)?, report.warnings()))
        })?;
        Ok((PyBytes::new(py, &image), warnings))
    }

    /// Every image the page draws, each decoded at its native pixel
    /// dimensions and re-encoded as PNG, in drawing order. An image drawn
    /// twice appears twice; stencil masks (`/ImageMask true`) are not
    /// images and are skipped. Lenient like rendering: undecodable
    /// content contributes nothing rather than raising.
    #[pyo3(signature = (compression="default"))]
    fn extract_images(&self, py: Python<'_>, compression: &str) -> PyResult<Vec<Py<PageImage>>> {
        let compression = png_compression_from_str(compression)?;
        let rows = py.allow_threads(|| {
            let pixmaps = match self.doc.0.try_lock() {
                Ok(doc) => {
                    pdfboss_render::extract_page_images(&doc, &self.page).map_err(pdf_err)?
                }
                Err(_) => {
                    let doc = CoreDocument::from_seed(self.seed.clone());
                    pdfboss_render::extract_page_images(&doc, &self.page).map_err(pdf_err)?
                }
            };
            encode_page_images(pixmaps, compression)
        })?;
        page_images_from(py, rows)
    }

    /// The page-piece data the page carries, one entry per product sorted
    /// by product name. Releases the GIL.
    fn piece_info(&self, py: Python<'_>) -> Vec<document::PagePiece> {
        py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            doc.page_piece_info(&self.page)
        })
        .into_iter()
        .map(document::PagePiece::from)
        .collect()
    }

    /// The page's thumbnail image as written: its size, bit depth, colour
    /// space and decode array; `None` for a page without one.
    /// `thumbnail_image` decodes it. Releases the GIL.
    fn thumbnail(&self, py: Python<'_>) -> Option<document::Thumbnail> {
        py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            doc.thumbnail(&self.page)
        })
        .map(document::Thumbnail::from)
    }

    /// The page's thumbnail decoded at its own size and PNG-encoded;
    /// `None` for a page without one or whose thumbnail will not decode.
    /// `compression` trades encode time against size as in
    /// `extract_images`. Releases the GIL.
    #[pyo3(signature = (compression="default"))]
    fn thumbnail_image(
        &self,
        py: Python<'_>,
        compression: &str,
    ) -> PyResult<Option<Py<PageImage>>> {
        let compression = png_compression_from_str(compression)?;
        let rows = py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            let pixmaps = pdfboss_render::page_thumbnail(&doc, &self.page)
                .into_iter()
                .collect();
            encode_page_images(pixmaps, compression)
        })?;
        Ok(page_images_from(py, rows)?.pop())
    }

    /// The beads of article threads on the page as `(num, gen)`
    /// references, in the order written. Releases the GIL.
    fn beads(&self, py: Python<'_>) -> Vec<(u32, u16)> {
        py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            doc.page_beads(&self.page)
        })
        .into_iter()
        .map(ref_tuple)
        .collect()
    }

    /// How the page is shown in a presentation, its display duration and
    /// transition; `None` when the page sets neither. Releases the GIL.
    fn presentation(&self, py: Python<'_>) -> Option<document::Presentation> {
        py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            doc.presentation(&self.page)
        })
        .map(document::Presentation::from)
    }

    /// The page's measurement viewports, in order: each a rectangle with
    /// the scale that maps it to real-world units; empty for a page
    /// without any. Releases the GIL.
    fn viewports(&self, py: Python<'_>) -> Vec<document::Viewport> {
        py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            doc.viewports(&self.page)
        })
        .into_iter()
        .map(document::Viewport::from)
        .collect()
    }

    /// The page's separation dictionary: the colorant a pre-separated page
    /// prints and the pages of its separation set, resolved to 0-based
    /// indices; `None` for a page without one. Releases the GIL.
    fn separation_info(&self, py: Python<'_>) -> Option<document::SeparationInfo> {
        py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            let info = doc.separation_info(&self.page)?;
            let pages = page_index_of(&doc);
            Some(document::SeparationInfo::new(info, &pages))
        })
    }

    /// The size of one unit of the page's space in points, 1.0 unless the
    /// page sets its own. The page boxes are in these units. Releases the
    /// GIL.
    fn user_unit(&self, py: Python<'_>) -> f64 {
        py.allow_threads(|| CoreDocument::from_seed(self.seed.clone()).user_unit(&self.page))
    }

    /// The order the page asks for when tabbing through its annotations:
    /// `"row"`, `"column"` or `"structure"`; `None` when it asks for none.
    /// Releases the GIL.
    fn tab_order(&self, py: Python<'_>) -> Option<&'static str> {
        py.allow_threads(|| CoreDocument::from_seed(self.seed.clone()).tab_order(&self.page))
            .map(tab_order_str)
    }

    /// The page's own XMP packet, decoded and not interpreted; `None`
    /// without one. Releases the GIL. Raises `PdfError` when the stream
    /// will not decode.
    fn xmp_metadata<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyBytes>>> {
        let packet = py
            .allow_threads(|| {
                CoreDocument::from_seed(self.seed.clone()).metadata_stream(self.page.dict())
            })
            .map_err(pdf_err)?;
        Ok(packet.map(|bytes| PyBytes::new(py, &bytes)))
    }

    /// The user properties of `element`, a `(num, gen)` reference from
    /// `item.path`, in file order; empty without any. Releases the
    /// GIL.
    fn user_properties<'py>(
        &self,
        py: Python<'py>,
        item: PyRef<'py, document::ContentItem>,
        element: (u32, u16),
    ) -> Vec<attributes::UserProperty> {
        let placement = item.inner.placement.clone();
        let found = py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            pdfboss_core::block_on(
                placement.user_properties_with(pdfboss_core::Immediate(&doc), object_ref(element)),
            )
        });
        found
            .into_iter()
            .map(attributes::UserProperty::from)
            .collect()
    }

    /// The printed-field attributes of `element`, a `(num, gen)` reference
    /// from `item.path`; `None` unless it is a Form. Releases the
    /// GIL.
    fn print_field<'py>(
        &self,
        py: Python<'py>,
        item: PyRef<'py, document::ContentItem>,
        element: (u32, u16),
    ) -> Option<attributes::PrintField> {
        let placement = item.inner.placement.clone();
        let found = py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            pdfboss_core::block_on(
                placement.print_field_with(pdfboss_core::Immediate(&doc), object_ref(element)),
            )
        });
        found.map(attributes::PrintField::from)
    }

    /// The spans, headers and scope of `element`, a `(num, gen)` reference
    /// from `item.path`; `None` unless it is a TH or TD. Releases the
    /// GIL.
    fn table_cell<'py>(
        &self,
        py: Python<'py>,
        item: PyRef<'py, document::ContentItem>,
        element: (u32, u16),
    ) -> Option<attributes::TableCell> {
        let placement = item.inner.placement.clone();
        let found = py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            pdfboss_core::block_on(
                placement.table_cell_with(pdfboss_core::Immediate(&doc), object_ref(element)),
            )
        });
        found.map(attributes::TableCell::from)
    }

    /// The summary of `element`, a `(num, gen)` reference from `item.path`;
    /// `None` unless it is a Table that has one. Releases the
    /// GIL.
    fn table_summary<'py>(
        &self,
        py: Python<'py>,
        item: PyRef<'py, document::ContentItem>,
        element: (u32, u16),
    ) -> Option<String> {
        let placement = item.inner.placement.clone();
        let found = py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            pdfboss_core::block_on(
                placement.table_summary_with(pdfboss_core::Immediate(&doc), object_ref(element)),
            )
        });
        found
    }

    /// The page's annotations in the order of its `/Annots` array, each
    /// with its markup entries, reply state, link destination, attached
    /// file and actions read as data; empty for a page without any.
    /// Releases the GIL while they are read.
    fn annotations(&self, py: Python<'_>) -> PyResult<Vec<annotations::Annotation>> {
        let (found, pages) = py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            (doc.detailed_annotations(&self.page), page_index_of(&doc))
        });
        annotations::annotations(py, found, &pages)
    }

    /// The actions the page's `/AA` dictionary fires when the page opens
    /// and closes, in that order; empty without one. Releases the GIL
    /// while they are read.
    fn additional_actions(&self, py: Python<'_>) -> PyResult<Vec<annotations::TriggeredAction>> {
        let (found, pages) = py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            (doc.page_additional_actions(&self.page), page_index_of(&doc))
        });
        annotations::triggered_actions(py, found, &pages)
    }

    /// The page's content items in structure-tree order: the
    /// marked-content sequences of its content stream and the annotations
    /// the tree holds through object references, ranked together, so each
    /// annotation sits where the standard puts it in the page's content
    /// order. Empty for a page the tree does not reach. Releases the GIL.
    fn content_items(&self, py: Python<'_>) -> Vec<document::ContentItem> {
        py.allow_threads(|| {
            let doc = CoreDocument::from_seed(self.seed.clone());
            doc.content_items(&self.page)
        })
        .into_iter()
        .map(document::ContentItem::from)
        .collect()
    }
}

/// One styled text span: a positioned run of text with everything the
/// file states about how it is shown: font, size, weight and slant, box
/// metrics, drawn or annotated underline/strikethrough/highlight, fill
/// color, visibility, writing mode.
#[pyclass(frozen)]
struct Span {
    inner: TextSpan,
}

#[pymethods]
impl Span {
    /// The decoded text, in drawing order: right-to-left text comes out
    /// leftmost glyph first, except when `logical` is true, in which case
    /// the text is already in reading order. `extract_text` and the
    /// Markdown put each line in reading order.
    #[getter]
    fn text(&self) -> &str {
        &self.inner.text
    }

    /// Whether `text` is already in reading order: the span came from a
    /// `/ReversedChars` sequence (ISO 32000-1 14.8.2.3.3) or an
    /// `/ActualText` replacement (14.9.4). Such a span must not be
    /// reversed again.
    #[getter]
    fn logical(&self) -> bool {
        self.inner.logical
    }

    /// Device-space x coordinate of the span origin.
    #[getter]
    fn x(&self) -> f32 {
        self.inner.x
    }

    /// Device-space y coordinate of the span baseline.
    #[getter]
    fn y(&self) -> f32 {
        self.inner.y
    }

    /// Device-space x after the last glyph's advance.
    #[getter]
    fn end_x(&self) -> f32 {
        self.inner.end_x
    }

    /// Device-space y after the last glyph's advance: `y` for upright
    /// text, the far end of the run for text drawn turned a quarter.
    #[getter]
    fn end_y(&self) -> f32 {
        self.inner.end_y
    }

    /// The page rotation (0, 90, 180 or 270, clockwise) under which the
    /// span reads upright: text running bottom to top is 90.
    #[getter]
    fn rotation(&self) -> i32 {
        self.inner.rotate
    }

    /// Device-space x where each character's glyph starts, one entry per
    /// character of `text` and in the same order: a code that decodes to
    /// several characters repeats its glyph's x. Each character of an
    /// /ActualText replacement takes the span origin `x`. Empty when the
    /// text has no character at U+0300 or above.
    #[getter]
    fn glyph_x(&self) -> Vec<f32> {
        self.inner.glyph_x.to_vec()
    }

    /// Effective font size.
    #[getter]
    fn size(&self) -> f32 {
        self.inner.size
    }

    /// Font resource name (e.g. "F1").
    #[getter]
    fn font(&self) -> &str {
        &self.inner.font
    }

    /// The font's /BaseFont name verbatim — subset prefix included —
    /// falling back to the FontDescriptor's /FontName; empty when the
    /// file names the font nowhere.
    #[getter]
    fn font_name(&self) -> &str {
        &self.inner.font_name
    }

    /// 0-based index of the page the span came from.
    #[getter]
    fn page(&self) -> usize {
        self.inner.page
    }

    /// Device-space box `(x0, y0, x1, y1)`, y-up: origin to advance
    /// horizontally, the font's descent..ascent vertically.
    #[getter]
    fn bbox(&self) -> (f32, f32, f32, f32) {
        rect_tuple(self.inner.bbox)
    }

    /// Height of the box above the baseline, in device units: bbox y1
    /// minus y. For horizontal text the font's /Ascent scaled by the size.
    #[getter]
    fn ascent(&self) -> f32 {
        self.inner.ascent
    }

    /// Depth of the box below the baseline, in device units, zero or
    /// negative: bbox y0 minus y. For horizontal text the font's /Descent
    /// scaled by the size.
    #[getter]
    fn descent(&self) -> f32 {
        self.inner.descent
    }

    /// Bold, from FontDescriptor evidence with BaseFont-name fallback.
    #[getter]
    fn bold(&self) -> bool {
        self.inner.bold
    }

    /// Italic, from FontDescriptor evidence with BaseFont-name fallback.
    #[getter]
    fn italic(&self) -> bool {
        self.inner.italic
    }

    /// FontDescriptor /Flags FixedPitch.
    #[getter]
    fn monospace(&self) -> bool {
        self.inner.monospace
    }

    /// FontDescriptor /Flags Serif.
    #[getter]
    fn serif(&self) -> bool {
        self.inner.serif
    }

    /// The font family the FontDescriptor /FontFamily states (ISO 32000-1
    /// Table 122); empty when it states none.
    #[getter]
    fn font_family(&self) -> &str {
        &self.inner.font_family
    }

    /// The font width the FontDescriptor /FontStretch states, in lower
    /// case with hyphens ("ultra-condensed" to "ultra-expanded"); None
    /// when it states none or a name outside Table 122.
    #[getter]
    fn font_stretch(&self) -> Option<&'static str> {
        self.inner
            .font_stretch
            .map(pdfboss_text::FontStretch::as_str)
    }

    /// The font weight the FontDescriptor /FontWeight states (100 to
    /// 900); None when it states none. `bold` is the reading of it.
    #[getter]
    fn font_weight(&self) -> Option<f32> {
        self.inner.font_weight
    }

    /// A drawn ruling sits just below the baseline, covers most of the
    /// span and stops within an em of the text it covers, or an /Underline
    /// or /Squiggly annotation covers the span. PDF has no underline
    /// attribute: the drawn case is read from the page's geometry, so a
    /// cell border that ends where the cell's text ends can read as one.
    #[getter]
    fn underline(&self) -> bool {
        self.inner.underline
    }

    /// A drawn ruling crosses the span's x-height band under the same
    /// coverage rules as `underline`, or a /StrikeOut annotation covers
    /// the span.
    #[getter]
    fn strikethrough(&self) -> bool {
        self.inner.strikethrough
    }

    /// A filled rectangle about a line tall lies behind the span: painted
    /// before it, colored (white and gray bands are backgrounds), lighter
    /// than its text, covering most of it and stopping within an em of the
    /// text it covers. Paragraph shading and cell backgrounds run to their
    /// box edges and do not count. A /Highlight annotation covering the
    /// span sets it too.
    #[getter]
    fn highlight(&self) -> bool {
        self.inner.highlight
    }

    /// The highlight's color as RGB in [0, 1]: the rectangle's fill color,
    /// read the way `color` is, or the annotation's /C; None without a
    /// highlight, and for an annotation without a color.
    #[getter]
    fn highlight_color(&self) -> Option<(f32, f32, f32)> {
        self.inner.highlight_color
    }

    /// The text rise (Ts) the span was shown under: positive above the
    /// baseline — a superscript/subscript signal.
    #[getter]
    fn rise(&self) -> f32 {
        self.inner.rise
    }

    /// Writing mode 1: the text advances downward.
    #[getter]
    fn vertical(&self) -> bool {
        self.inner.vertical
    }

    /// Shown under render mode 3 or 7, which paint nothing — the shape of
    /// an OCR text layer under a scanned image.
    #[getter]
    fn invisible(&self) -> bool {
        self.inner.invisible
    }

    /// Fill color as RGB in [0, 1]; None for pattern fills, which have no
    /// single color.
    #[getter]
    fn color(&self) -> Option<(f32, f32, f32)> {
        self.inner.color
    }

    /// The class of the /Artifact sequence the span was shown inside, as
    /// the producer named it: "Pagination", "Layout", "Page", "Background",
    /// or "Artifact" for one without a type; None for real content.
    #[getter]
    fn artifact(&self) -> Option<&'static str> {
        use pdfboss_text::ArtifactKind;
        Some(match self.inner.artifact.as_ref()?.kind {
            ArtifactKind::Pagination => "Pagination",
            ArtifactKind::Layout => "Layout",
            ArtifactKind::Page => "Page",
            ArtifactKind::Background => "Background",
            ArtifactKind::Unspecified => "Artifact",
        })
    }

    /// The /Subtype of a pagination artifact ("Header", "Footer",
    /// "Watermark" or a producer's own name); None otherwise.
    #[getter]
    fn artifact_subtype(&self) -> Option<String> {
        self.inner.artifact.as_ref()?.subtype.clone()
    }

    /// The alternate description that applies to the span (ISO 32000-1
    /// 14.9.3): its marked-content sequence's /Alt, else under
    /// structure-tree order the nearest structure element's; None when
    /// neither gives one.
    #[getter]
    fn alt(&self) -> Option<String> {
        self.inner.alt.clone()
    }

    /// The language of the span's text (ISO 32000-1 14.9.2): its
    /// marked-content sequence's /Lang, else under structure-tree order the
    /// nearest structure element's, then the catalog default. None leaves
    /// it undecided; `Document.language` is the default.
    #[getter]
    fn lang(&self) -> Option<String> {
        self.inner.lang.clone()
    }

    /// The expansion of the abbreviation or acronym the span shows (ISO
    /// 32000-1 14.9.5): its marked-content sequence's /E, else under
    /// structure-tree order the nearest structure element's; None when
    /// neither gives one. Like alt, a description: text stays what was
    /// shown.
    #[getter]
    fn expansion(&self) -> Option<String> {
        self.inner.expansion.clone()
    }

    fn __repr__(&self) -> String {
        format!(
            "Span(page={}, text={:?}, font_name={:?})",
            self.inner.page, self.inner.text, self.inner.font_name
        )
    }
}

/// Lazy sync iterator over a document's styled spans, returned by
/// `Document.spans()`. Buffers one page's spans at a time; each page is
/// extracted with the GIL released on a private materialization of the
/// document, with one font cache shared across the walk.
#[pyclass(frozen)]
struct SpanIter {
    state: Mutex<SpanIterState>,
}

struct SpanIterState {
    seed: DocumentSeed,
    fonts: FontCache,
    order: pdfboss_output::ReadingOrder,
    pages: std::vec::IntoIter<usize>,
    buffer: std::vec::IntoIter<TextSpan>,
}

#[pymethods]
impl SpanIter {
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __next__(&self, py: Python<'_>) -> PyResult<Option<Span>> {
        let state = &self.state;
        py.allow_threads(|| {
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if let Some(span) = state.buffer.next() {
                    return Ok(Some(Span { inner: span }));
                }
                let Some(index) = state.pages.next() else {
                    return Ok(None);
                };
                let doc = CoreDocument::from_seed(state.seed.clone());
                let page = doc.page(index).map_err(pdf_err)?;
                let (spans, _) = pdfboss_text::extract_spans_reporting_cached(
                    &doc,
                    &page,
                    &state.fonts,
                    state.order,
                )
                .map_err(pdf_err)?;
                state.buffer = spans.into_iter();
            }
        })
    }
}

/// One element of a PDF: physical file structure (header, indirect
/// objects, xref sections, trailer, startxref, eof — always with byte
/// spans) or logical document structure (pages, fonts, images,
/// annotations, content ops).
#[pyclass(frozen)]
struct Element {
    inner: CoreElement,
}

#[pymethods]
impl Element {
    /// The element kind: "header", "object", "xref", "trailer",
    /// "startxref", "eof", "page", "font", "image", "annotation" or
    /// "content_op".
    #[getter]
    fn kind(&self) -> &'static str {
        kind_str(&self.inner)
    }

    /// Byte range as `(start, end)`, end-exclusive. Physical elements:
    /// the range in the file. Content ops: the range within the page's
    /// decoded, concatenated content stream. Other logical elements: None.
    #[getter]
    fn span(&self) -> Option<(u64, u64)> {
        match &self.inner {
            CoreElement::Header { span, .. }
            | CoreElement::IndirectObject { span, .. }
            | CoreElement::XrefSection { span, .. }
            | CoreElement::Trailer { span, .. }
            | CoreElement::StartXref { span, .. }
            | CoreElement::Eof { span } => Some((span.start, span.end)),
            CoreElement::ContentOp {
                span_in_content, ..
            } => Some((span_in_content.start, span_in_content.end)),
            CoreElement::Page { .. }
            | CoreElement::Font { .. }
            | CoreElement::Image { .. }
            | CoreElement::Annotation { .. } => None,
        }
    }

    /// The `(num, gen)` object reference, where applicable.
    #[getter]
    fn r#ref(&self) -> Option<(u32, u16)> {
        match &self.inner {
            CoreElement::IndirectObject { r, .. }
            | CoreElement::Page { r, .. }
            | CoreElement::Font { r, .. }
            | CoreElement::Image { r, .. }
            | CoreElement::Annotation { r, .. } => Some((r.num, r.gen)),
            CoreElement::Header { .. }
            | CoreElement::XrefSection { .. }
            | CoreElement::Trailer { .. }
            | CoreElement::StartXref { .. }
            | CoreElement::Eof { .. }
            | CoreElement::ContentOp { .. } => None,
        }
    }

    /// The 0-based page index for logical elements, None otherwise.
    #[getter]
    fn page(&self) -> Option<usize> {
        match &self.inner {
            CoreElement::Page { index, .. } => Some(*index),
            CoreElement::Font { page, .. } | CoreElement::Image { page, .. } => *page,
            CoreElement::Annotation { page, .. } | CoreElement::ContentOp { page, .. } => {
                Some(*page)
            }
            CoreElement::Header { .. }
            | CoreElement::IndirectObject { .. }
            | CoreElement::XrefSection { .. }
            | CoreElement::Trailer { .. }
            | CoreElement::StartXref { .. }
            | CoreElement::Eof { .. } => None,
        }
    }

    /// Lazily converts the element's payload to plain Python data:
    /// dict/list/str/bytes/int/float/bool/None. Objects and the trailer
    /// convert fully (names -> str, strings -> str where UTF-8-valid else
    /// bytes, streams -> {"dict": ..., "length": int}, references ->
    /// {"ref": (num, gen)}). Header -> the version string; xref ->
    /// {"kind": ..., "entries": ...}; startxref -> int; font ->
    /// {"subtype": ..., "base_font": ...}; image -> {"width": ...,
    /// "height": ...}; annotation -> {"subtype": ...}; content ops -> the
    /// operator rendered as a string; eof and page -> None.
    fn value<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        match &self.inner {
            CoreElement::Header { version, .. } => version_string(*version).into_bound_py_any(py),
            CoreElement::IndirectObject { object, .. } => object_to_py(py, object),
            CoreElement::XrefSection { kind, entries, .. } => {
                let out = PyDict::new(py);
                out.set_item(
                    "kind",
                    match kind {
                        XrefKind::Table => "table",
                        XrefKind::Stream => "stream",
                    },
                )?;
                out.set_item("entries", *entries)?;
                Ok(out.into_any())
            }
            CoreElement::Trailer { dict, .. } => Ok(dict_to_py(py, dict)?.into_any()),
            CoreElement::StartXref { offset, .. } => (*offset).into_bound_py_any(py),
            CoreElement::Eof { .. } | CoreElement::Page { .. } => Ok(py.None().into_bound(py)),
            CoreElement::Font {
                subtype, base_font, ..
            } => {
                let out = PyDict::new(py);
                out.set_item("subtype", subtype.0.as_str())?;
                out.set_item("base_font", base_font.as_ref().map(|n| n.0.as_str()))?;
                Ok(out.into_any())
            }
            CoreElement::Image { width, height, .. } => {
                let out = PyDict::new(py);
                out.set_item("width", *width)?;
                out.set_item("height", *height)?;
                Ok(out.into_any())
            }
            CoreElement::Annotation { subtype, .. } => {
                let out = PyDict::new(py);
                out.set_item("subtype", subtype.0.as_str())?;
                Ok(out.into_any())
            }
            CoreElement::ContentOp { op, .. } => format!("{op:?}").into_bound_py_any(py),
        }
    }
}

/// The core element iterator with its document borrow extended to
/// `'static`, lockable for exclusive advancement.
///
/// Safety invariants (upheld by `Document::elements` and `ElementIter`):
///
/// - the `Arc<SharedDocument>` stored next to this in `ElementIter` keeps
///   the borrowed `CoreDocument` alive (at a stable heap address inside
///   the Arc) for the iterator's whole lifetime, and
/// - the iterator is only ever advanced while the document mutex is held,
///   which serializes every touch of the document's interior caches.
struct SharedElements(Mutex<Elements<'static>>);

// SAFETY: `Elements<'static>` embeds a `&CoreDocument`, which is neither
// `Send` nor `Sync` because of the document's interior object cache. Per
// the invariants above, that borrow is only dereferenced under the same
// mutex that makes `SharedDocument` sound, so moving or sharing this
// wrapper across threads cannot race.
unsafe impl Send for SharedElements {}
unsafe impl Sync for SharedElements {}

impl SharedElements {
    /// Locks the iterator state. A poisoned lock is recovered, matching
    /// `SharedDocument::lock`.
    fn lock(&self) -> MutexGuard<'_, Elements<'static>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Sync iterator over a document's elements, returned by
/// `Document.elements()`.
#[pyclass(frozen)]
struct ElementIter {
    // Declared before `doc`: fields drop in declaration order, and `iter`
    // borrows the document (via the 'static-extended `Elements` inside
    // `SharedElements`), so it must drop before the `Arc` that keeps that
    // borrowed document alive.
    iter: SharedElements,
    doc: Arc<SharedDocument>,
}

#[pymethods]
impl ElementIter {
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// Advances the underlying core iterator. Releases the GIL while the
    /// next element is located and parsed. Per-item parse failures raise
    /// PdfError for that item; iteration may be continued afterwards
    /// (salvage semantics).
    fn __next__(&self, py: Python<'_>) -> PyResult<Option<Element>> {
        let item = py.allow_threads(|| {
            let doc = self.doc.lock();
            let next = self.iter.lock().next();
            drop(doc);
            next
        });
        match item {
            None => Ok(None),
            Some(Ok(element)) => Ok(Some(Element { inner: element })),
            Some(Err(e)) => Err(parse_err(e)),
        }
    }
}

/// A PDF document opened for async I/O. Constructors and data-fetching
/// methods are coroutines driven by one global multi-thread tokio
/// runtime; `page_count`/`version` are sync because the open flow already
/// parsed the xref chain and page tree index.
#[pyclass(frozen)]
struct AsyncDocument {
    inner: AioDocument,
}

#[pymethods]
impl AsyncDocument {
    /// Opens a PDF file for async access. Coroutine resolving to an
    /// AsyncDocument. The whole file is never read eagerly. `password`
    /// opens an encrypted file, as the user or the owner password.
    #[staticmethod]
    #[pyo3(signature = (path, *, password=String::new()))]
    fn open(py: Python<'_>, path: PathBuf, password: String) -> PyResult<Bound<'_, PyAny>> {
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let inner = AioDocument::open_with_password(path, &password)
                .await
                .map_err(aio_err)?;
            Ok(AsyncDocument { inner })
        })
    }

    /// Loads a PDF from bytes already in memory. Coroutine resolving to
    /// an AsyncDocument. `password` opens an encrypted file, as the user
    /// or the owner password.
    #[staticmethod]
    #[pyo3(signature = (data, *, password=String::new()))]
    fn from_bytes<'py>(
        py: Python<'py>,
        data: &Bound<'py, PyAny>,
        password: String,
    ) -> PyResult<Bound<'py, PyAny>> {
        let data = byte_arg(data)?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let inner = AioDocument::from_bytes_with_password(data, &password)
                .await
                .map_err(aio_err)?;
            Ok(AsyncDocument { inner })
        })
    }

    /// Opens a PDF over HTTP using range requests; the whole file is
    /// never downloaded. The server must honor `Range` (a server that
    /// ignores it raises PdfError with an "http:" message). Coroutine
    /// resolving to an AsyncDocument. `password` opens an encrypted file,
    /// as the user or the owner password. `headers` go out on every
    /// request, the HEAD that learns the length included; a name or value
    /// that is not a valid HTTP header raises ValueError.
    #[staticmethod]
    #[pyo3(signature = (url, *, password=String::new(), headers=None))]
    fn open_url(
        py: Python<'_>,
        url: String,
        password: String,
        headers: Option<HashMap<String, String>>,
    ) -> PyResult<Bound<'_, PyAny>> {
        let headers = header_map(headers.unwrap_or_default())?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let inner = AioDocument::open_url_with_headers(url, headers, &password)
                .await
                .map_err(aio_err)?;
            Ok(AsyncDocument { inner })
        })
    }

    /// Number of pages in the document. A property, exactly like the sync
    /// `Document.page_count`: the open flow already parsed the page tree, so
    /// nothing here awaits.
    #[getter]
    fn page_count(&self) -> usize {
        self.inner.page_count()
    }

    /// PDF version from the file header, e.g. "1.7". A property, like the
    /// sync `Document.version`.
    #[getter]
    fn version(&self) -> String {
        version_string(self.inner.version())
    }

    fn __len__(&self) -> usize {
        self.inner.page_count()
    }

    fn __getitem__(&self, index: &Bound<'_, PyAny>) -> PyResult<AsyncPage> {
        // Mirrors the sync `Document.__getitem__`: negative indexes count
        // from the end, and anything unrepresentable is IndexError.
        let count = self.inner.page_count();
        let idx = index
            .extract::<isize>()
            .ok()
            .and_then(|i| normalize_index(i, count));
        let Some(idx) = idx else {
            return Err(PyIndexError::new_err(format!(
                "page index {index} out of range ({count} pages)"
            )));
        };
        let page = self.inner.page(idx).map_err(aio_err)?;
        Ok(AsyncPage {
            doc: self.inner.clone(),
            page,
        })
    }

    /// The page at 0-based `index`, a method form of subscription
    /// (`doc[i]`). Synchronous, since the page tree and its inherited
    /// attributes were resolved at open. Negative indexes are NOT accepted
    /// here; use subscription, `doc[-1]`, for those.
    fn page(&self, index: usize) -> PyResult<AsyncPage> {
        let page = self.inner.page(index).map_err(aio_err)?;
        Ok(AsyncPage {
            doc: self.inner.clone(),
            page,
        })
    }

    /// Extracts text from all pages, joined by form feed ("\f"), like the
    /// sync `Document.extract_text` — including its per-page leniency: a
    /// page whose content will not read contributes an empty string, and
    /// an error means the document itself could not be read. Coroutine;
    /// the extraction runs on the tokio runtime, so the asyncio loop is
    /// never blocked. `reading_order` is `"content"` (the default),
    /// `"structure-tree"` or `"geometric"`.
    /// `invisible_text=True` keeps content outside each page's box, like
    /// the sync method.
    #[pyo3(signature = (*, reading_order = "content", invisible_text=false))]
    fn extract_text<'py>(
        &self,
        py: Python<'py>,
        reading_order: &str,
        invisible_text: bool,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        let order = reading_order_from_str(reading_order)?;
        let opts = pdfboss_output::TextOptions { invisible_text };
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let oc = inner.oc_state().await;
            let structure = structure_for(&inner, order).await;
            let mut out = String::new();
            for i in 0..inner.page_count() {
                if i > 0 {
                    out.push('\u{c}');
                }
                let page = inner.page(i).map_err(aio_err)?;
                let (text, _) = pdfboss_output::extract_text_reporting_with_opts(
                    inner.clone(),
                    &page,
                    oc.as_ref(),
                    structure.as_ref(),
                    order,
                    opts,
                )
                .await
                .map_err(pdf_err)?;
                out.push_str(&text);
            }
            Ok(out)
        })
    }

    /// Extracts the whole document as markdown, like the sync
    /// `Document.extract_markdown` — headings, lists and tables inferred
    /// from layout, font sizes judged across the document. Coroutine; runs
    /// on the tokio runtime, so the asyncio loop is never blocked. Same
    /// `reading_order` as `extract_text`.
    /// `invisible_text=True` keeps content outside each page's box, like
    /// the sync method.
    #[pyo3(signature = (*, reading_order = "content", invisible_text=false))]
    fn extract_markdown<'py>(
        &self,
        py: Python<'py>,
        reading_order: &str,
        invisible_text: bool,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        let order = reading_order_from_str(reading_order)?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let oc = inner.oc_state().await;
            let structure = structure_for(&inner, order).await;
            let mut pages = Vec::new();
            for i in 0..inner.page_count() {
                let page = inner.page(i).map_err(aio_err)?;
                let (mut spans, mut rulings, report) =
                    pdfboss_text::extract_spans_and_rulings_reporting_with(
                        inner.clone(),
                        &page,
                        oc.as_ref(),
                        structure.as_ref(),
                        order,
                    )
                    .await
                    .map_err(pdf_err)?;
                if !invisible_text {
                    pdfboss_output::retain_spans_on_page(&mut spans, &page);
                    pdfboss_output::retain_rulings_on_page(&mut rulings, &page);
                }
                pages.push((spans, rulings, report.order));
            }
            Ok(pdfboss_output::Markdown
                .render(&pdfboss_output::document_layout_with_rulings(&pages)))
        })
    }

    /// The document's layout blocks per page, the async twin of
    /// `Document.layout`, same arguments. Coroutine resolving to a list of
    /// lists of `LayoutBlock`.
    #[pyo3(signature = (pages=None, *, reading_order = "content", invisible_text=false, **knobs))]
    fn layout<'py>(
        &self,
        py: Python<'py>,
        pages: Option<Vec<isize>>,
        reading_order: &str,
        invisible_text: bool,
        knobs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        let order = reading_order_from_str(reading_order)?;
        let options = layout::layout_options(knobs)?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let oc = inner.oc_state().await;
            let structure = structure_for(&inner, order).await;
            let mut extracted = Vec::new();
            for i in 0..inner.page_count() {
                let page = inner.page(i).map_err(aio_err)?;
                let (mut spans, mut rulings, report) =
                    pdfboss_text::extract_spans_and_rulings_reporting_with(
                        inner.clone(),
                        &page,
                        oc.as_ref(),
                        structure.as_ref(),
                        order,
                    )
                    .await
                    .map_err(pdf_err)?;
                if !invisible_text {
                    pdfboss_output::retain_spans_on_page(&mut spans, &page);
                    pdfboss_output::retain_rulings_on_page(&mut rulings, &page);
                }
                extracted.push((spans, rulings, report.order));
            }
            let layouts = pdfboss_output::document_layout_opts(&extracted, &options);
            layout::selected_pages(&layouts, pages)
        })
    }

    /// Renders every page (or the 0-based `pages` given, in the order given)
    /// to PNG bytes — the async twin of `Document.render_pages`, same
    /// arguments, same leniency, one PNG per page. Coroutine resolving to a
    /// list of bytes.
    ///
    /// The fan-out shape matches the sync one: one worker per core, each
    /// pulling the next page index from a shared counter so a slow page
    /// never idles the others — except the workers are tokio tasks, so the
    /// asyncio loop stays free and it works over any source, including
    /// `open_url` documents (each worker range-fetches what its page needs).
    #[pyo3(signature = (pages=None, scale=1.0, fonts=None, font_dir=None, compression="default", format="png", quality=90))]
    #[allow(clippy::too_many_arguments)]
    fn render_pages<'py>(
        &self,
        py: Python<'py>,
        pages: Option<Vec<usize>>,
        scale: f32,
        fonts: Option<&str>,
        font_dir: Option<String>,
        compression: &str,
        format: &str,
        quality: i64,
    ) -> PyResult<Bound<'py, PyAny>> {
        let opts = resolve_render_options(py, scale, fonts, font_dir)?;
        let format = image_format_from_str(format, compression, quality)?;
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let selection: Arc<Vec<usize>> = Arc::new(match pages {
                Some(wanted) => wanted,
                None => (0..inner.page_count()).collect(),
            });
            // The document's optional-content configuration, read once and
            // shared by every worker — the async twin of what the sync
            // entry points do per render.
            let mut opts = opts;
            opts.oc = inner.oc_state().await.map(Arc::new);
            let opts = Arc::new(opts);
            let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let workers = std::thread::available_parallelism()
                .map(std::num::NonZeroUsize::get)
                .unwrap_or(1)
                .min(selection.len().max(1));
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let (inner, opts, next, selection) = (
                    inner.clone(),
                    Arc::clone(&opts),
                    Arc::clone(&next),
                    Arc::clone(&selection),
                );
                handles.push(tokio::spawn(async move {
                    let mut done: Vec<(usize, PyResult<Vec<u8>>)> = Vec::new();
                    loop {
                        let s = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if s >= selection.len() {
                            break;
                        }
                        let outcome = match inner.page(selection[s]).map_err(aio_err) {
                            Err(e) => Err(e),
                            Ok(page) => pdfboss_render::render_page_reporting_with(
                                inner.clone(),
                                &page,
                                scale,
                                &opts,
                            )
                            .await
                            .and_then(|(pix, _)| pix.encode(format))
                            .map_err(pdf_err),
                        };
                        done.push((s, outcome));
                    }
                    done
                }));
            }
            let mut images: Vec<Option<Vec<u8>>> = vec![None; selection.len()];
            for handle in handles {
                let done = handle
                    .await
                    .map_err(|e| PdfError::new_err(format!("render worker failed: {e}")))?;
                for (s, outcome) in done {
                    images[s] = Some(outcome?);
                }
            }
            Python::with_gil(|py| {
                images
                    .into_iter()
                    .map(|image| {
                        let image = image
                            .ok_or_else(|| PdfError::new_err("render worker produced no output"))?;
                        Ok(PyBytes::new(py, &image).into_any().unbind())
                    })
                    .collect::<PyResult<Vec<Py<PyAny>>>>()
            })
        })
    }

    /// Document metadata; only keys present in the file are included.
    /// Coroutine resolving to a dict.
    fn metadata<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let meta = inner.metadata().await.map_err(aio_err)?;
            Python::with_gil(|py| {
                Ok::<Py<PyAny>, PyErr>(metadata_dict(py, meta)?.into_any().unbind())
            })
        })
    }

    /// The language the catalog declares for the document's text (ISO
    /// 32000-1 14.9.2); coroutine resolving to a str or None.
    fn language<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Option<String>, PyErr>(inner.language().await)
        })
    }

    /// Fetches and parses the indirect object `num gen`, returning its
    /// converted Python value. Coroutine.
    #[pyo3(signature = (num, gen=0))]
    fn get_object<'py>(&self, py: Python<'py>, num: u32, gen: u16) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let object = inner
                .get_object(ObjRef { num, gen })
                .await
                .map_err(aio_err)?;
            Python::with_gil(|py| object_to_py(py, &object).map(Bound::unbind))
        })
    }

    /// Streams the document's elements; use with `async for`. Same
    /// ordering and salvage semantics as `Document.elements`.
    #[pyo3(signature = (*, physical=true, logical=true, pages=None, content_ops=false))]
    fn elements(
        &self,
        physical: bool,
        logical: bool,
        pages: Option<Vec<usize>>,
        content_ops: bool,
    ) -> AsyncElementIter {
        let opts = ElementOpts {
            physical,
            logical,
            pages,
            content_ops,
        };
        AsyncElementIter {
            source: Arc::new(ElementSource {
                stream: Arc::new(tokio::sync::Mutex::new(self.inner.elements(opts))),
                buffer: Buffered::shared(),
            }),
        }
    }

    /// Streams the document's styled text spans page by page — the async
    /// twin of `Document.spans`, over range-fetching reads; use with
    /// `async for`. Every page's, or the 0-based `pages` given, in the
    /// order given, with one font cache shared across the walk, each
    /// page's spans in the `reading_order` given.
    #[pyo3(signature = (pages=None, *, reading_order = "content"))]
    fn spans(&self, pages: Option<Vec<usize>>, reading_order: &str) -> PyResult<AsyncSpanIter> {
        let order = reading_order_from_str(reading_order)?;
        let doc = self.inner.clone();
        let pages = pages.unwrap_or_else(|| (0..doc.page_count()).collect());
        Ok(AsyncSpanIter {
            source: Arc::new(SpanSource {
                state: Arc::new(tokio::sync::Mutex::new(AsyncSpanIterState {
                    doc,
                    fonts: FontCache::default(),
                    order,
                    oc: None,
                    structure: None,
                    oc_loaded: false,
                    pages: pages.into_iter(),
                })),
                buffer: Buffered::shared(),
            }),
        })
    }

    /// The interactive form dictionary, the async twin of
    /// `Document.interactive_form`; coroutine resolving to an
    /// `InteractiveForm` or None.
    fn interactive_form<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Option<forms::InteractiveForm>, PyErr>(
                inner
                    .interactive_form()
                    .await
                    .map(forms::InteractiveForm::from),
            )
        })
    }

    /// Every field of the interactive form, the async twin of
    /// `Document.form_fields`; coroutine resolving to a list.
    fn form_fields<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let fields = inner.form_fields().await;
            Ok::<Vec<forms::FormField>, PyErr>(
                fields.into_iter().map(forms::FormField::from).collect(),
            )
        })
    }

    /// The outline, the async twin of `Document.outline`; coroutine
    /// resolving to the list of top-level items.
    fn outline<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let pages = aio_page_index(&inner);
            let items = inner.outline().await;
            Ok::<Vec<catalog::OutlineItem>, PyErr>(catalog::outline_items(items, &pages))
        })
    }

    /// The named destinations, the async twin of
    /// `Document.named_destinations`; coroutine resolving to a dict.
    fn named_destinations<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let pages = aio_page_index(&inner);
            let found = named_destination_pairs(inner.named_destinations().await, &pages);
            Python::with_gil(|py| {
                let out = PyDict::new(py);
                for (name, destination) in found {
                    out.set_item(name, destination)?;
                }
                Ok::<Py<PyAny>, PyErr>(out.into_any().unbind())
            })
        })
    }

    /// The page-numbering ranges, the async twin of
    /// `Document.page_labels`; coroutine resolving to a list or None.
    fn page_labels<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let ranges = inner.page_labels().await;
            Ok::<Option<Vec<catalog::PageLabel>>, PyErr>(
                ranges.map(|ranges| ranges.into_iter().map(catalog::PageLabel::from).collect()),
            )
        })
    }

    /// The label of the page at 0-based `index`, the async twin of
    /// `Document.page_label`; coroutine resolving to a str or None.
    fn page_label<'py>(&self, py: Python<'py>, index: usize) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Option<String>, PyErr>(inner.page_label(index).await)
        })
    }

    /// The embedded files, the async twin of `Document.embedded_files`;
    /// coroutine resolving to a list.
    fn embedded_files<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let files = inner.embedded_files().await;
            Ok::<Vec<catalog::EmbeddedFile>, PyErr>(
                files.into_iter().map(catalog::EmbeddedFile::from).collect(),
            )
        })
    }

    /// The decoded bytes of an embedded file, the async twin of
    /// `Document.embedded_file_data`; coroutine resolving to bytes.
    fn embedded_file_data<'py>(
        &self,
        py: Python<'py>,
        file: PyRef<'py, catalog::EmbeddedFile>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        let spec = file.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let bytes = inner.embedded_file_data(&spec).await.map_err(aio_err)?;
            Python::with_gil(|py| {
                Ok::<Py<PyAny>, PyErr>(PyBytes::new(py, &bytes).into_any().unbind())
            })
        })
    }

    /// The decoded bytes of the stream a file specification embeds, the
    /// async twin of `Document.file_spec_data`; coroutine resolving to
    /// bytes.
    fn file_spec_data<'py>(
        &self,
        py: Python<'py>,
        spec: PyRef<'py, annotations::FileSpec>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        let spec = spec.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let bytes = inner.file_spec_data(&spec).await.map_err(aio_err)?;
            Python::with_gil(|py| {
                Ok::<Py<PyAny>, PyErr>(PyBytes::new(py, &bytes).into_any().unbind())
            })
        })
    }

    /// The document's additional actions, the async twin of
    /// `Document.additional_actions`; coroutine resolving to a list.
    fn additional_actions<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let pages = aio_page_index(&inner);
            let found = inner.additional_actions().await;
            Python::with_gil(|py| annotations::triggered_actions(py, found, &pages))
        })
    }

    /// The viewer preferences, the async twin of
    /// `Document.viewer_preferences`; coroutine resolving to
    /// `ViewerPreferences` or None.
    fn viewer_preferences<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Option<catalog::ViewerPreferences>, PyErr>(
                inner
                    .viewer_preferences()
                    .await
                    .map(catalog::ViewerPreferences::from),
            )
        })
    }

    /// The developer extensions, the async twin of `Document.extensions`;
    /// coroutine resolving to a list.
    fn extensions<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let extensions = inner.extensions().await;
            Ok::<Vec<catalog::DeveloperExtension>, PyErr>(
                extensions
                    .into_iter()
                    .map(catalog::DeveloperExtension::from)
                    .collect(),
            )
        })
    }

    /// The linearization parameter dictionary, as `Document.linearization`;
    /// plain, not a coroutine: the file head was read at open.
    fn linearization(&self) -> Option<document::Linearization> {
        self.inner
            .linearization()
            .map(document::Linearization::from)
    }

    /// Whether the file is linearized, as `Document.is_linearized`; plain,
    /// not a coroutine.
    fn is_linearized(&self) -> bool {
        self.inner.is_linearized()
    }

    /// The optional content groups with their state under `event`, the
    /// async twin of `Document.optional_content_groups`.
    #[pyo3(signature = (event="view"))]
    fn optional_content_groups<'py>(
        &self,
        py: Python<'py>,
        event: Option<&str>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let event = document::event_from_py(event)?;
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let groups = inner.optional_content_groups(event).await;
            Ok::<Vec<document::OptionalContentGroup>, PyErr>(
                groups
                    .into_iter()
                    .map(document::OptionalContentGroup::from)
                    .collect(),
            )
        })
    }

    fn output_intents<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let intents = inner.output_intents().await;
            Ok::<Vec<document::OutputIntent>, PyErr>(
                intents
                    .into_iter()
                    .map(document::OutputIntent::from)
                    .collect(),
            )
        })
    }

    fn piece_info<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let pieces = inner.piece_info().await;
            Ok::<Vec<document::PagePiece>, PyErr>(
                pieces.into_iter().map(document::PagePiece::from).collect(),
            )
        })
    }

    fn articles<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let pages = aio_page_index(&inner);
            let threads = inner.articles().await;
            Ok::<Vec<document::ArticleThread>, PyErr>(document::article_threads(threads, &pages))
        })
    }

    fn permission_handlers<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Option<document::PermissionHandlers>, PyErr>(
                inner
                    .permission_handlers()
                    .await
                    .map(document::PermissionHandlers::from),
            )
        })
    }

    /// The async twin of `Document.effective_version`; a coroutine.
    fn effective_version<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<String, PyErr>(version_string(inner.effective_version().await))
        })
    }

    /// The async twin of `Document.trapped`; a coroutine.
    fn trapped<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<&'static str, PyErr>(trapped_str(inner.trapped().await))
        })
    }

    /// The async twin of `Document.xmp_metadata`; a coroutine.
    fn xmp_metadata<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let packet = inner.xmp_metadata().await.map_err(aio_err)?;
            Python::with_gil(|py| {
                Ok::<Option<Py<PyBytes>>, PyErr>(
                    packet.map(|bytes| PyBytes::new(py, &bytes).unbind()),
                )
            })
        })
    }

    /// The async twin of `Document.named_pages`; a coroutine.
    fn named_pages<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Vec<collection::NamedPage>, PyErr>(
                inner
                    .named_pages()
                    .await
                    .into_iter()
                    .map(collection::NamedPage::from)
                    .collect(),
            )
        })
    }

    /// The async twin of `Document.collection`; a coroutine.
    fn collection<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Option<collection::Collection>, PyErr>(
                inner.collection().await.map(collection::Collection::from),
            )
        })
    }

    /// The async twin of `Document.xfa_packets`; a coroutine.
    fn xfa_packets<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Vec<forms::XfaPacket>, PyErr>(
                inner
                    .xfa_packets()
                    .await
                    .into_iter()
                    .map(forms::XfaPacket::from)
                    .collect(),
            )
        })
    }

    /// The async twin of `Document.xfa_packet_data`; a coroutine.
    fn xfa_packet_data<'py>(
        &self,
        py: Python<'py>,
        packet: PyRef<'py, forms::XfaPacket>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        let packet = packet.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let bytes = inner.xfa_packet_data(&packet).await.map_err(aio_err)?;
            Python::with_gil(|py| Ok::<Py<PyBytes>, PyErr>(PyBytes::new(py, &bytes).unbind()))
        })
    }

    /// The async twin of `Document.permission_references`; a coroutine.
    fn permission_references<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Option<signatures::PermissionReferences>, PyErr>(
                inner
                    .permission_references()
                    .await
                    .map(signatures::PermissionReferences::from),
            )
        })
    }

    /// The async twin of `Document.signature_references`; a coroutine.
    fn signature_references<'py>(
        &self,
        py: Python<'py>,
        field: PyRef<'py, forms::FormField>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        let field = field.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Vec<signatures::SignatureReference>, PyErr>(signatures::signature_references(
                field.signature_references_with(&inner).await,
            ))
        })
    }

    fn requirements<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let requirements = inner.requirements().await;
            Ok::<Vec<document::Requirement>, PyErr>(
                requirements
                    .into_iter()
                    .map(document::Requirement::from)
                    .collect(),
            )
        })
    }

    fn legal_attestation<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Option<document::LegalAttestation>, PyErr>(
                inner
                    .legal_attestation()
                    .await
                    .map(document::LegalAttestation::from),
            )
        })
    }
}

/// A single page of an async document. Attributes are synchronous — the
/// page tree and its inherited attributes were resolved at open — while
/// `extract_text` and the render methods are coroutines, driving the SAME
/// shared implementations the sync `Page` drives, over the async document's
/// range-fetching reads.
#[pyclass(frozen)]
struct AsyncPage {
    doc: AioDocument,
    page: CorePage,
}

#[pymethods]
impl AsyncPage {
    /// 0-based page index.
    #[getter]
    fn number(&self) -> usize {
        self.page.index
    }

    /// Page width in points (after rotation).
    #[getter]
    fn width(&self) -> f32 {
        self.page.size().0
    }

    /// Page height in points (after rotation).
    #[getter]
    fn height(&self) -> f32 {
        self.page.size().1
    }

    /// Page rotation in degrees: 0, 90, 180 or 270.
    #[getter]
    fn rotation(&self) -> i32 {
        self.page.rotate
    }

    /// The media box `(x0, y0, x1, y1)` in unrotated PDF user space;
    /// US Letter (0, 0, 612, 792) when the file declares none.
    #[getter]
    fn media_box(&self) -> (f32, f32, f32, f32) {
        rect_tuple(self.page.media_box)
    }

    /// The crop box, clipped to the media box; defaults to the media box.
    #[getter]
    fn crop_box(&self) -> (f32, f32, f32, f32) {
        rect_tuple(self.page.crop_box)
    }

    /// The bleed box, clipped to the media box; defaults to the crop box.
    #[getter]
    fn bleed_box(&self) -> (f32, f32, f32, f32) {
        rect_tuple(self.page.bleed_box)
    }

    /// The trim box, clipped to the media box; defaults to the crop box.
    #[getter]
    fn trim_box(&self) -> (f32, f32, f32, f32) {
        rect_tuple(self.page.trim_box)
    }

    /// The art box, clipped to the media box; defaults to the crop box.
    #[getter]
    fn art_box(&self) -> (f32, f32, f32, f32) {
        rect_tuple(self.page.art_box)
    }

    /// Extracts the page's text in the `reading_order` given (`"content"`,
    /// `"structure-tree"` or `"geometric"`). Coroutine resolving to str.
    /// `invisible_text=True` keeps content outside the page box.
    #[pyo3(signature = (*, reading_order = "content", invisible_text=false))]
    fn extract_text<'py>(
        &self,
        py: Python<'py>,
        reading_order: &str,
        invisible_text: bool,
    ) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        let order = reading_order_from_str(reading_order)?;
        let opts = pdfboss_output::TextOptions { invisible_text };
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let oc = doc.oc_state().await;
            let structure = structure_for(&doc, order).await;
            let (text, _) = pdfboss_output::extract_text_reporting_with_opts(
                &doc,
                &page,
                oc.as_ref(),
                structure.as_ref(),
                order,
                opts,
            )
            .await
            .map_err(pdf_err)?;
            Ok(text)
        })
    }

    /// Extracts the page's markdown, like the sync `Page.extract_markdown`,
    /// ranking heading sizes against that page alone. Same `reading_order`
    /// as `extract_text`. Coroutine.
    /// `invisible_text=True` keeps content outside the page box.
    #[pyo3(signature = (*, reading_order = "content", invisible_text=false))]
    fn extract_markdown<'py>(
        &self,
        py: Python<'py>,
        reading_order: &str,
        invisible_text: bool,
    ) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        let order = reading_order_from_str(reading_order)?;
        let opts = pdfboss_output::TextOptions { invisible_text };
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let oc = doc.oc_state().await;
            let structure = structure_for(&doc, order).await;
            pdfboss_output::extract_page_markdown_with_opts(
                &doc,
                &page,
                oc.as_ref(),
                structure.as_ref(),
                order,
                opts,
            )
            .await
            .map_err(pdf_err)
        })
    }

    /// The page's layout blocks, the async twin of `Page.layout`, same
    /// arguments. Coroutine resolving to a list of `LayoutBlock`.
    #[pyo3(signature = (*, reading_order = "content", invisible_text=false, **knobs))]
    fn layout<'py>(
        &self,
        py: Python<'py>,
        reading_order: &str,
        invisible_text: bool,
        knobs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        let order = reading_order_from_str(reading_order)?;
        let opts = pdfboss_output::TextOptions { invisible_text };
        let options = layout::layout_options(knobs)?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let oc = doc.oc_state().await;
            let structure = structure_for(&doc, order).await;
            let page_layout = pdfboss_output::extract_page_layout_with_opts(
                &doc,
                &page,
                oc.as_ref(),
                structure.as_ref(),
                order,
                opts,
                &options,
            )
            .await
            .map_err(pdf_err)?;
            Ok(layout::blocks_of(&page_layout))
        })
    }

    /// The page's styled text spans, the async twin of `Page.spans`, same
    /// `reading_order`. Coroutine resolving to a list of `Span`.
    #[pyo3(signature = (*, reading_order = "content"))]
    fn spans<'py>(&self, py: Python<'py>, reading_order: &str) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        let order = reading_order_from_str(reading_order)?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let oc = doc.oc_state().await;
            let structure = structure_for(&doc, order).await;
            let spans = pdfboss_text::extract_spans_with(
                &doc,
                &page,
                oc.as_ref(),
                structure.as_ref(),
                order,
            )
            .await
            .map_err(pdf_err)?;
            Ok(spans
                .into_iter()
                .map(|inner| Span { inner })
                .collect::<Vec<Span>>())
        })
    }

    /// Every image the page draws, where it draws it — the async twin of
    /// `Page.images`. Coroutine resolving to a list of `PlacedImage`.
    fn images<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let oc = doc.oc_state().await;
            let images = pdfboss_text::placed_images_with(&doc, &page, oc.as_ref())
                .await
                .map_err(pdf_err)?;
            Ok(images
                .into_iter()
                .map(|inner| PlacedImage { inner })
                .collect::<Vec<PlacedImage>>())
        })
    }

    /// Renders the page and resolves to the encoded image (PNG unless
    /// `format` says otherwise); same arguments and leniency as the sync
    /// `Page.render`. Coroutine.
    #[pyo3(signature = (scale=1.0, fonts=None, font_dir=None, compression="default", format="png", quality=90))]
    #[allow(clippy::too_many_arguments)]
    fn render<'py>(
        &self,
        py: Python<'py>,
        scale: f32,
        fonts: Option<&str>,
        font_dir: Option<String>,
        compression: &str,
        format: &str,
        quality: i64,
    ) -> PyResult<Bound<'py, PyAny>> {
        let opts = resolve_render_options(py, scale, fonts, font_dir)?;
        let format = image_format_from_str(format, compression, quality)?;
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let (pixmap, _) = pdfboss_render::render_page_reporting_with(doc, &page, scale, &opts)
                .await
                .map_err(pdf_err)?;
            let image = pixmap.encode(format).map_err(pdf_err)?;
            Python::with_gil(|py| {
                Ok::<Py<PyAny>, PyErr>(PyBytes::new(py, &image).into_any().unbind())
            })
        })
    }

    /// Renders the page like `render`, resolving to `(png_bytes, warnings)`;
    /// same reporting semantics as the sync `Page.render_reporting`.
    /// Coroutine.
    #[pyo3(signature = (scale=1.0, fonts=None, font_dir=None, compression="default", format="png", quality=90))]
    #[allow(clippy::too_many_arguments)]
    fn render_reporting<'py>(
        &self,
        py: Python<'py>,
        scale: f32,
        fonts: Option<&str>,
        font_dir: Option<String>,
        compression: &str,
        format: &str,
        quality: i64,
    ) -> PyResult<Bound<'py, PyAny>> {
        let opts = resolve_render_options(py, scale, fonts, font_dir)?;
        let format = image_format_from_str(format, compression, quality)?;
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let (pixmap, report) =
                pdfboss_render::render_page_reporting_with(doc, &page, scale, &opts)
                    .await
                    .map_err(pdf_err)?;
            let image = pixmap.encode(format).map_err(pdf_err)?;
            let warnings = report.warnings();
            Python::with_gil(|py| {
                let bytes = PyBytes::new(py, &image).into_any().unbind();
                Ok::<(Py<PyAny>, Vec<String>), PyErr>((bytes, warnings))
            })
        })
    }

    /// Every image the page draws, like the sync `Page.extract_images`;
    /// same drawing-order, native-size and leniency semantics. Coroutine.
    #[pyo3(signature = (compression="default"))]
    fn extract_images<'py>(
        &self,
        py: Python<'py>,
        compression: &str,
    ) -> PyResult<Bound<'py, PyAny>> {
        let compression = png_compression_from_str(compression)?;
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let pixmaps = pdfboss_render::extract_page_images_with(doc, &page)
                .await
                .map_err(pdf_err)?;
            let rows = encode_page_images(pixmaps, compression)?;
            Python::with_gil(|py| page_images_from(py, rows))
        })
    }

    fn piece_info<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let pieces = doc.page_piece_info(&page).await;
            Ok::<Vec<document::PagePiece>, PyErr>(
                pieces.into_iter().map(document::PagePiece::from).collect(),
            )
        })
    }

    fn thumbnail<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Option<document::Thumbnail>, PyErr>(
                doc.thumbnail(&page).await.map(document::Thumbnail::from),
            )
        })
    }

    #[pyo3(signature = (compression="default"))]
    fn thumbnail_image<'py>(
        &self,
        py: Python<'py>,
        compression: &str,
    ) -> PyResult<Bound<'py, PyAny>> {
        let compression = png_compression_from_str(compression)?;
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let pixmaps = pdfboss_render::page_thumbnail_with(doc, &page)
                .await
                .into_iter()
                .collect();
            let rows = encode_page_images(pixmaps, compression)?;
            Python::with_gil(|py| {
                Ok::<Option<Py<PageImage>>, PyErr>(page_images_from(py, rows)?.pop())
            })
        })
    }

    fn beads<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let beads = doc.page_beads(&page).await;
            Ok::<Vec<(u32, u16)>, PyErr>(beads.into_iter().map(ref_tuple).collect())
        })
    }

    fn presentation<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Option<document::Presentation>, PyErr>(
                doc.presentation(&page)
                    .await
                    .map(document::Presentation::from),
            )
        })
    }

    fn viewports<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let viewports = doc.viewports(&page).await;
            Ok::<Vec<document::Viewport>, PyErr>(
                viewports
                    .into_iter()
                    .map(document::Viewport::from)
                    .collect(),
            )
        })
    }

    fn separation_info<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let pages = aio_page_index(&doc);
            Ok::<Option<document::SeparationInfo>, PyErr>(
                doc.separation_info(&page)
                    .await
                    .map(|info| document::SeparationInfo::new(info, &pages)),
            )
        })
    }

    /// The async twin of `Page.user_unit`; a coroutine.
    fn user_unit<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<f64, PyErr>(doc.user_unit(&page).await)
        })
    }

    /// The async twin of `Page.tab_order`; a coroutine.
    fn tab_order<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok::<Option<&'static str>, PyErr>(doc.tab_order(&page).await.map(tab_order_str))
        })
    }

    /// The async twin of `Page.xmp_metadata`; a coroutine.
    fn xmp_metadata<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let packet = doc.metadata_stream(page.dict()).await.map_err(aio_err)?;
            Python::with_gil(|py| {
                Ok::<Option<Py<PyBytes>>, PyErr>(
                    packet.map(|bytes| PyBytes::new(py, &bytes).unbind()),
                )
            })
        })
    }

    /// The async twin of `Page.user_properties`; a coroutine.
    fn user_properties<'py>(
        &self,
        py: Python<'py>,
        item: PyRef<'py, document::ContentItem>,
        element: (u32, u16),
    ) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let placement = item.inner.placement.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let found = placement
                .user_properties_with(doc, object_ref(element))
                .await;
            Ok::<Vec<attributes::UserProperty>, PyErr>(
                found
                    .into_iter()
                    .map(attributes::UserProperty::from)
                    .collect(),
            )
        })
    }

    /// The async twin of `Page.print_field`; a coroutine.
    fn print_field<'py>(
        &self,
        py: Python<'py>,
        item: PyRef<'py, document::ContentItem>,
        element: (u32, u16),
    ) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let placement = item.inner.placement.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let found = placement.print_field_with(doc, object_ref(element)).await;
            Ok::<Option<attributes::PrintField>, PyErr>(found.map(attributes::PrintField::from))
        })
    }

    /// The async twin of `Page.table_cell`; a coroutine.
    fn table_cell<'py>(
        &self,
        py: Python<'py>,
        item: PyRef<'py, document::ContentItem>,
        element: (u32, u16),
    ) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let placement = item.inner.placement.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let found = placement.table_cell_with(doc, object_ref(element)).await;
            Ok::<Option<attributes::TableCell>, PyErr>(found.map(attributes::TableCell::from))
        })
    }

    /// The async twin of `Page.table_summary`; a coroutine.
    fn table_summary<'py>(
        &self,
        py: Python<'py>,
        item: PyRef<'py, document::ContentItem>,
        element: (u32, u16),
    ) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let placement = item.inner.placement.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let found = placement.table_summary_with(doc, object_ref(element)).await;
            Ok::<Option<String>, PyErr>(found)
        })
    }

    /// The annotations, the async twin of `Page.annotations`; coroutine
    /// resolving to a list.
    fn annotations<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let pages = aio_page_index(&doc);
            let found = doc.detailed_annotations(&page).await;
            Python::with_gil(|py| annotations::annotations(py, found, &pages))
        })
    }

    /// The page's additional actions, the async twin of
    /// `Page.additional_actions`; coroutine resolving to a list.
    fn additional_actions<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let pages = aio_page_index(&doc);
            let found = doc.page_additional_actions(&page).await;
            Python::with_gil(|py| annotations::triggered_actions(py, found, &pages))
        })
    }

    /// The page's content items in structure-tree order, the async twin
    /// of `Page.content_items`; coroutine resolving to a list.
    fn content_items<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let doc = self.doc.clone();
        let page = self.page.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let found = doc.content_items(&page).await;
            Ok::<Vec<document::ContentItem>, PyErr>(
                found.into_iter().map(document::ContentItem::from).collect(),
            )
        })
    }
}

/// The most elements one refill moves from the element stream to Python.
const ELEMENT_BATCH: usize = 256;

/// Items fetched on the tokio runtime and not yet handed to Python, and
/// whether the source behind them has ended.
struct Buffered<T> {
    items: VecDeque<PyResult<T>>,
    exhausted: bool,
}

impl<T> Buffered<T> {
    fn shared() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Buffered {
            items: VecDeque::new(),
            exhausted: false,
        }))
    }
}

fn lock_buffer<T>(buffer: &Mutex<Buffered<T>>) -> MutexGuard<'_, Buffered<T>> {
    buffer.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The next buffered item, `StopAsyncIteration` once the source has ended,
/// or `None` when the buffer is empty and must be refilled first.
fn next_buffered<T>(buffer: &Mutex<Buffered<T>>, ended: &'static str) -> Option<PyResult<T>> {
    let mut buffered = lock_buffer(buffer);
    if let Some(item) = buffered.items.pop_front() {
        return Some(item);
    }
    if buffered.exhausted {
        return Some(Err(PyStopAsyncIteration::new_err(ended)));
    }
    None
}

/// What an async iterator draws from: `take` hands over a buffered item
/// without awaiting, `fill` refills the buffer on the tokio runtime.
trait Refill: Send + Sync {
    fn take(&self, py: Python<'_>) -> Option<PyResult<PyObject>>;

    /// A future that moves the next items into the buffer and resolves to
    /// `None`. It never hands an item to Python itself, so dropping or
    /// cancelling it loses nothing.
    fn fill<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>>;
}

/// How `NextStep` is resumed by the coroutine awaiting it.
enum Resume {
    Send(PyObject),
    Throw(PyErr),
}

/// The awaitable returned by the async iterators' `__anext__`.
///
/// A buffered item is handed over without suspending, so a walk crosses
/// from tokio to asyncio once per refill instead of once per item. When
/// the buffer is empty it awaits the source's `fill` first and takes the
/// item only after that wait is over: cancelling a pending `__anext__`
/// leaves every fetched item buffered for the next call.
#[pyclass(frozen)]
struct NextStep {
    source: Arc<dyn Refill>,
    waiting: Mutex<Option<PyObject>>,
}

impl NextStep {
    fn new(source: Arc<dyn Refill>) -> Self {
        NextStep {
            source,
            waiting: Mutex::new(None),
        }
    }

    fn waiting(&self) -> MutexGuard<'_, Option<PyObject>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drives the pending refill, if any, then takes the next item. Returns
    /// what the refill yields to the event loop; the item itself arrives as
    /// the `StopIteration` that ends the await.
    fn resume(&self, py: Python<'_>, mut resume: Resume) -> PyResult<PyObject> {
        loop {
            let waiting = self.waiting().take();
            let Some(waiting) = waiting else {
                if let Resume::Throw(err) = resume {
                    return Err(err);
                }
                if let Some(item) = self.source.take(py) {
                    return Err(PyStopIteration::new_err((item?,)));
                }
                let fill = self.source.fill(py)?;
                *self.waiting() = Some(fill.call_method0("__await__")?.unbind());
                resume = Resume::Send(py.None());
                continue;
            };
            let outcome = match resume {
                Resume::Send(value) => waiting.bind(py).call_method1("send", (value,)),
                Resume::Throw(err) => waiting
                    .bind(py)
                    .call_method1("throw", (err.into_value(py),)),
            };
            match outcome {
                Ok(yielded) => {
                    *self.waiting() = Some(waiting);
                    return Ok(yielded.unbind());
                }
                Err(err) if err.is_instance_of::<PyStopIteration>(py) => {
                    resume = Resume::Send(py.None());
                }
                Err(err) => return Err(err),
            }
        }
    }
}

#[pymethods]
impl NextStep {
    fn __await__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __next__(&self, py: Python<'_>) -> PyResult<PyObject> {
        self.resume(py, Resume::Send(py.None()))
    }

    fn send(&self, py: Python<'_>, value: PyObject) -> PyResult<PyObject> {
        self.resume(py, Resume::Send(value))
    }

    /// Raises `error` at the await, as a generator's `throw` does; the
    /// older `throw(type, value, traceback)` form is accepted too.
    #[pyo3(signature = (error, value=None, traceback=None))]
    fn throw(
        &self,
        py: Python<'_>,
        error: Bound<'_, PyAny>,
        value: Option<Bound<'_, PyAny>>,
        traceback: Option<Bound<'_, PyAny>>,
    ) -> PyResult<PyObject> {
        let exception = match value {
            Some(value) if error.is_instance_of::<PyType>() => error.call1((value,))?,
            _ => error,
        };
        let exception = match traceback {
            Some(traceback) if !traceback.is_none() => {
                exception.call_method1("with_traceback", (traceback,))?
            }
            _ => exception,
        };
        self.resume(py, Resume::Throw(PyErr::from_value(exception)))
    }

    fn close(&self, py: Python<'_>) -> PyResult<()> {
        let waiting = self.waiting().take();
        if let Some(waiting) = waiting {
            waiting.bind(py).call_method0("close")?;
        }
        Ok(())
    }
}

/// The element stream behind `AsyncElementIter`, with the elements
/// fetched from it but not yet handed to Python.
struct ElementSource {
    stream: Arc<tokio::sync::Mutex<ElementStream>>,
    buffer: Arc<Mutex<Buffered<CoreElement>>>,
}

/// Adds one stream step to `fetched`; true once the stream has ended.
fn push_element(
    fetched: &mut VecDeque<PyResult<CoreElement>>,
    step: Option<pdfboss_aio::Result<CoreElement>>,
) -> bool {
    let Some(item) = step else {
        return true;
    };
    fetched.push_back(item.map_err(aio_err));
    false
}

impl Refill for ElementSource {
    fn take(&self, py: Python<'_>) -> Option<PyResult<PyObject>> {
        next_buffered(&self.buffer, "element stream exhausted")
            .map(|item| item.and_then(|inner| Element { inner }.into_py_any(py)))
    }

    /// Awaits the next element, then takes every further element the
    /// stream has ready without waiting, up to `ELEMENT_BATCH`. Elements
    /// already prepared for a page come back together; a step that would
    /// wait (a fetch over HTTP, say) ends the batch instead of delaying it.
    fn fill<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let stream = Arc::clone(&self.stream);
        let buffer = Arc::clone(&self.buffer);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let mut stream = stream.lock().await;
            {
                let buffered = lock_buffer(&buffer);
                if !buffered.items.is_empty() || buffered.exhausted {
                    return Ok::<(), PyErr>(());
                }
            }
            let mut fetched = VecDeque::new();
            let mut exhausted = push_element(&mut fetched, stream.next().await);
            while !exhausted && fetched.len() < ELEMENT_BATCH {
                let Some(step) = stream.next().now_or_never() else {
                    break;
                };
                exhausted = push_element(&mut fetched, step);
            }
            let mut buffered = lock_buffer(&buffer);
            buffered.items.extend(fetched);
            buffered.exhausted = exhausted;
            Ok(())
        })
    }
}

/// Async iterator over a document's elements, returned by
/// `AsyncDocument.elements()`. The Rust element stream runs on the tokio
/// runtime, so the asyncio loop is never blocked.
///
/// Elements cross to Python in batches: one refill takes the next element
/// plus every further one the stream has ready, and `__anext__` hands
/// buffered elements over without suspending. Ordering, per-element
/// errors and salvage are those of the stream. A cancelled `__anext__`
/// takes nothing, so no element is lost, and an exhausted iterator keeps
/// raising `StopAsyncIteration`.
#[pyclass(frozen)]
struct AsyncElementIter {
    source: Arc<ElementSource>,
}

#[pymethods]
impl AsyncElementIter {
    fn __aiter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// Awaitable resolving to the next Element; raises StopAsyncIteration
    /// when the stream is exhausted. Per-item failures raise PdfError for
    /// that item and the stream may be continued (salvage semantics).
    fn __anext__(&self) -> NextStep {
        NextStep::new(self.source.clone())
    }
}

/// The span walk behind `AsyncSpanIter`: one page is extracted per refill,
/// and its spans wait in `buffer` until Python takes them.
struct SpanSource {
    state: Arc<tokio::sync::Mutex<AsyncSpanIterState>>,
    buffer: Arc<Mutex<Buffered<TextSpan>>>,
}

impl Refill for SpanSource {
    fn take(&self, py: Python<'_>) -> Option<PyResult<PyObject>> {
        next_buffered(&self.buffer, "span walk exhausted")
            .map(|item| item.and_then(|inner| Span { inner }.into_py_any(py)))
    }

    /// Extracts pages until one has spans, or a page fails, or the walk
    /// ends. A page counts as walked only once its extraction finished, so
    /// a cancelled refill extracts it again next time.
    fn fill<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let state = Arc::clone(&self.state);
        let buffer = Arc::clone(&self.buffer);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let mut state = state.lock().await;
            {
                let buffered = lock_buffer(&buffer);
                if !buffered.items.is_empty() || buffered.exhausted {
                    return Ok::<(), PyErr>(());
                }
            }
            if !state.oc_loaded {
                state.oc = state.doc.oc_state().await;
                state.structure = structure_for(&state.doc, state.order).await;
                state.oc_loaded = true;
            }
            loop {
                let Some(&index) = state.pages.as_slice().first() else {
                    lock_buffer(&buffer).exhausted = true;
                    return Ok(());
                };
                let extracted = match state.doc.page(index) {
                    Ok(page) => pdfboss_text::extract_spans_reporting_cached_with(
                        state.doc.clone(),
                        &page,
                        &state.fonts,
                        state.oc.as_ref(),
                        state.structure.as_ref(),
                        state.order,
                    )
                    .await
                    .map(|(spans, _)| spans)
                    .map_err(pdf_err),
                    Err(e) => Err(aio_err(e)),
                };
                state.pages.next();
                let spans = match extracted {
                    Ok(spans) => spans,
                    Err(err) => {
                        lock_buffer(&buffer).items.push_back(Err(err));
                        return Ok(());
                    }
                };
                if spans.is_empty() {
                    continue;
                }
                lock_buffer(&buffer).items.extend(spans.into_iter().map(Ok));
                return Ok(());
            }
        })
    }
}

/// Async iterator over a document's styled spans, returned by
/// `AsyncDocument.spans()`. Extracts one page per refill over the async
/// document's range-fetching reads, with one font cache — and the
/// document's optional-content state, loaded once — shared across the
/// walk. The page's spans are handed over without suspending, a cancelled
/// `__anext__` loses no span, and an exhausted iterator keeps raising
/// `StopAsyncIteration`.
#[pyclass(frozen)]
struct AsyncSpanIter {
    source: Arc<SpanSource>,
}

struct AsyncSpanIterState {
    doc: AioDocument,
    fonts: FontCache,
    order: pdfboss_output::ReadingOrder,
    oc: Option<OcState>,
    structure: Option<pdfboss_core::StructureTree>,
    oc_loaded: bool,
    pages: std::vec::IntoIter<usize>,
}

#[pymethods]
impl AsyncSpanIter {
    fn __aiter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// Awaitable resolving to the next Span; raises StopAsyncIteration
    /// when the walk is exhausted.
    fn __anext__(&self) -> NextStep {
        NextStep::new(self.source.clone())
    }
}

/// Maps the Python `size=` string to a [`pdfboss_markdown::PageSize`]: a
/// name (`a0` to `a10`, `b0` to `b10`, `letter`, `legal`, `tabloid`,
/// case-insensitively) or `<width>x<height>` in pt, mm, cm or in.
fn page_size_from_str(size: &str) -> PyResult<pdfboss_markdown::PageSize> {
    pdfboss_write::PageSize::parse(size).ok_or_else(|| {
        PdfError::new_err(format!(
            "unknown page size {size:?}: {}",
            pdfboss_write::PageSize::ACCEPTED
        ))
    })
}

/// Composes CommonMark+GFM `markdown` into a themed PDF and returns the
/// file bytes. `theme` is CSS source text (not a path); omitted, the
/// built-in default theme applies. `size` is a page size name (`a0` to
/// `a10`, `b0` to `b10`, `letter`, `legal`, `tabloid`, case-insensitively)
/// or `<width>x<height>` in pt, mm, cm or in. `base_dir` anchors relative
/// image paths and defaults to the current directory.
///
/// Deterministic: the same arguments always produce the same bytes.
///
/// Unencodable characters and skipped raw HTML fragments are replaced and
/// reported through a single `UserWarning` naming what changed; a clean
/// document warns about nothing.
#[pyfunction]
#[pyo3(signature = (markdown, theme=None, size="a4", landscape=false, base_dir=None))]
fn md_to_pdf<'py>(
    py: Python<'py>,
    markdown: &str,
    theme: Option<&str>,
    size: &str,
    landscape: bool,
    base_dir: Option<PathBuf>,
) -> PyResult<Bound<'py, PyBytes>> {
    let theme = match theme {
        Some(css) => pdfboss_markdown::Theme::parse(css).map_err(pdf_err)?,
        None => pdfboss_markdown::Theme::default_theme(),
    };
    let page_size = page_size_from_str(size)?;
    let page_size = if landscape {
        page_size.landscape()
    } else {
        page_size
    };
    let options = pdfboss_markdown::Options {
        theme,
        page_size,
        base_dir: base_dir.unwrap_or_else(|| PathBuf::from(".")),
    };
    let (pdf, report) = py
        .allow_threads(|| pdfboss_markdown::to_pdf(markdown, &options))
        .map_err(pdf_err)?;
    let bytes = py.allow_threads(|| pdf.to_bytes()).map_err(pdf_err)?;
    if !report.is_empty() {
        PyModule::import(py, "warnings")?.call_method1("warn", (report.summary(),))?;
    }
    Ok(PyBytes::new(py, &bytes))
}

#[pymodule]
fn _pdfboss(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add("PdfError", m.py().get_type::<PdfError>())?;
    m.add_class::<Document>()?;
    m.add_class::<AsyncPage>()?;
    m.add_class::<Page>()?;
    m.add_class::<Element>()?;
    m.add_class::<ElementIter>()?;
    m.add_class::<AsyncDocument>()?;
    m.add_class::<AsyncElementIter>()?;
    m.add_class::<Span>()?;
    m.add_class::<SpanIter>()?;
    m.add_class::<AsyncSpanIter>()?;
    m.add_class::<PageImage>()?;
    m.add_class::<PlacedImage>()?;
    m.add_function(wrap_pyfunction!(md_to_pdf, m)?)?;
    forms::register(m)?;
    catalog::register(m)?;
    annotations::register(m)?;
    layout::register(m)?;
    document::register(m)?;
    collection::register(m)?;
    signatures::register(m)?;
    attributes::register(m)?;
    write::register(m.py(), m)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{normalize_index, version_string};

    #[test]
    fn version_string_formats_major_minor() {
        assert_eq!(version_string((1, 7)), "1.7");
        assert_eq!(version_string((2, 0)), "2.0");
    }

    #[test]
    fn normalize_index_positive_in_range() {
        assert_eq!(normalize_index(0, 3), Some(0));
        assert_eq!(normalize_index(2, 3), Some(2));
    }

    #[test]
    fn normalize_index_negative_in_range() {
        assert_eq!(normalize_index(-1, 3), Some(2));
        assert_eq!(normalize_index(-3, 3), Some(0));
    }

    #[test]
    fn normalize_index_out_of_range() {
        assert_eq!(normalize_index(3, 3), None);
        assert_eq!(normalize_index(-4, 3), None);
        assert_eq!(normalize_index(5, 1), None);
    }

    #[test]
    fn normalize_index_empty() {
        assert_eq!(normalize_index(0, 0), None);
        assert_eq!(normalize_index(-1, 0), None);
    }

    #[test]
    fn normalize_index_extremes() {
        assert_eq!(normalize_index(isize::MAX, 3), None);
        assert_eq!(normalize_index(isize::MIN, 3), None);
    }

    /// Regression: the pyclasses must stay `Send + Sync` (spec pins frozen,
    /// cross-thread-usable classes; `unsendable` would panic with a
    /// `BaseException`-derived `PanicException` on cross-thread access).
    #[test]
    fn pyclasses_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<super::SharedDocument>();
        assert_send_sync::<super::Document>();
        assert_send_sync::<super::Page>();
        assert_send_sync::<super::Element>();
        assert_send_sync::<super::ElementIter>();
        assert_send_sync::<super::AsyncDocument>();
        assert_send_sync::<super::AsyncElementIter>();
        assert_send_sync::<super::Span>();
        assert_send_sync::<super::SpanIter>();
        assert_send_sync::<super::AsyncSpanIter>();
        assert_send_sync::<super::document::Linearization>();
        assert_send_sync::<super::document::OutputIntent>();
        assert_send_sync::<super::document::OptionalContentGroup>();
        assert_send_sync::<super::document::OptionalContentUsage>();
        assert_send_sync::<super::document::PagePiece>();
        assert_send_sync::<super::document::Thumbnail>();
        assert_send_sync::<super::document::Bead>();
        assert_send_sync::<super::document::ArticleThread>();
        assert_send_sync::<super::document::Transition>();
        assert_send_sync::<super::document::Presentation>();
        assert_send_sync::<super::document::PermissionHandlers>();
        assert_send_sync::<super::forms::DefaultAppearance>();
    }

    #[test]
    fn kind_str_maps_variants_to_kind_names() {
        use pdfboss_core::elements::{Element as CoreElement, Span};
        let span = Span { start: 0, end: 9 };
        assert_eq!(
            super::kind_str(&CoreElement::Header {
                version: (1, 7),
                span
            }),
            "header"
        );
        assert_eq!(super::kind_str(&CoreElement::Eof { span }), "eof");
    }
}
