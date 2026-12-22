"""Type stubs for the compiled extension module ``pdfboss._pdfboss``.

The ``pdfboss`` package re-exports everything here; these stubs are the
typed surface editors and type checkers see.
"""

import os
from collections.abc import AsyncIterator, Awaitable, Iterator, Sequence
from typing import Literal, Protocol, Self

__version__: str
"""The installed pdfboss version, e.g. ``"0.18.0"``."""

class PdfError(Exception):
    """Raised for any PDF processing error.

    Covers bad or truncated data, unsupported encryption, stream decode
    failures and I/O errors; the message carries the underlying detail.
    Messages from the element and async APIs are prefixed by the layer
    they came from: ``"parse: …"``, ``"io: …"`` or ``"http: …"``.
    """

class Element:
    """One element of a PDF, yielded by ``Document.elements`` and
    ``AsyncDocument.elements``: physical file structure (with byte spans)
    or logical document structure.
    """

    kind: str
    """What the element is: ``"header"``, ``"object"``, ``"xref"``,
    ``"trailer"``, ``"startxref"``, ``"eof"``, ``"page"``, ``"font"``,
    ``"image"``, ``"annotation"`` or ``"content_op"``."""

    span: tuple[int, int] | None
    """Physical byte range in the file; for ``"content_op"`` the range
    within the page's decoded content stream."""

    ref: tuple[int, int] | None
    """The element's ``(num, gen)`` object reference, where applicable."""

    page: int | None
    """The 0-based page index for logical elements, ``None`` otherwise."""
    def value(self) -> object:
        """Lazy conversion to plain Python data:
        dict/list/str/bytes/int/float/bool/None. Objects and the trailer
        convert fully: PDF names -> str, strings -> str where UTF-8-valid
        else bytes, streams -> {"dict": ..., "length": int}, references ->
        {"ref": (num, gen)}. Other kinds: header -> the version string;
        xref -> {"kind": ..., "entries": ...}; startxref -> int; font ->
        {"subtype": ..., "base_font": ...}; image -> {"width": ...,
        "height": ...}; annotation -> {"subtype": ...}; content ops ->
        the operator rendered as a string; eof and page -> None.
        """

class ElementIter:
    """Lazy sync iterator over elements; each ``__next__`` releases the
    GIL while the next element is located and parsed."""

    def __iter__(self) -> "ElementIter":
        """Returns the iterator itself."""

    def __next__(self) -> Element:
        """The next element; raises ``StopIteration`` when exhausted. A
        per-item failure raises ``PdfError`` for that item and iteration
        may be continued (salvage semantics)."""

class AsyncElementIter:
    """Async iterator over elements. The stream runs on a Rust runtime, so
    the event loop is never blocked. Elements cross to Python in batches:
    one refill takes the next element plus every further one the stream
    has ready, and ``__anext__`` hands buffered elements over without
    suspending. A cancelled ``__anext__`` takes nothing, so no element is
    lost; an exhausted iterator keeps raising ``StopAsyncIteration``."""

    def __aiter__(self) -> "AsyncElementIter":
        """Returns the iterator itself."""

    async def __anext__(self) -> Element:
        """The next element; raises ``StopAsyncIteration`` when exhausted.
        A per-item failure raises ``PdfError`` for that item and iteration
        may be continued (salvage semantics)."""

class Span:
    """One styled text span, yielded by ``Page.spans``/``Document.spans``
    and their async twins: a positioned run of text with everything the
    file states about how it is shown."""

    @property
    def text(self) -> str:
        """The decoded text, in drawing order: right-to-left text comes out
        leftmost glyph first, except when ``logical`` is true, in which case
        the text is already in reading order. ``extract_text`` and the
        Markdown put each line in reading order."""

    @property
    def logical(self) -> bool:
        """Whether ``text`` is already in reading order: the span came from a
        ``/ReversedChars`` sequence (ISO 32000-1 14.8.2.3.3) or an
        ``/ActualText`` replacement (14.9.4). Such a span must not be
        reversed again."""

    @property
    def x(self) -> float:
        """Device-space x coordinate of the span origin."""

    @property
    def y(self) -> float:
        """Device-space y coordinate of the span baseline."""

    @property
    def end_x(self) -> float:
        """Device-space x after the last glyph's advance."""

    @property
    def end_y(self) -> float:
        """Device-space y after the last glyph's advance: ``y`` for upright
        text, the far end of the run for text drawn turned a quarter."""

    @property
    def rotation(self) -> int:
        """The page rotation (0, 90, 180 or 270, clockwise) under which the
        span reads upright: text running bottom to top is 90."""

    @property
    def glyph_x(self) -> list[float]:
        """Device-space x where each character's glyph starts, one entry per
        character of ``text`` and in the same order: a code that decodes to
        several characters repeats its glyph's x. Each character of an
        ``/ActualText`` replacement takes the span origin ``x``. Empty when
        the text has no character at U+0300 or above."""

    @property
    def size(self) -> float:
        """Effective font size."""

    @property
    def font(self) -> str:
        """Font resource name (e.g. ``"F1"``)."""

    @property
    def font_name(self) -> str:
        """The font's ``/BaseFont`` name verbatim — subset prefix included
        — falling back to the FontDescriptor's ``/FontName``; empty when
        the file names the font nowhere."""

    @property
    def page(self) -> int:
        """0-based index of the page the span came from."""

    @property
    def bbox(self) -> tuple[float, float, float, float]:
        """Device-space box ``(x0, y0, x1, y1)``, y-up: origin to advance
        horizontally, the font's descent..ascent vertically, with the
        ``/FontBBox`` extent standing in for whichever of the two the
        descriptor leaves out or states as zero. A font-wide box, not the
        glyphs' own."""

    @property
    def ascent(self) -> float:
        """Height of the box above the baseline, in device units:
        ``bbox[3] - y``. For horizontal text the font's ``/Ascent`` (else
        the ``/FontBBox`` top) scaled by the size."""

    @property
    def descent(self) -> float:
        """Depth of the box below the baseline, in device units, zero or
        negative: ``bbox[1] - y``. For horizontal text the font's
        ``/Descent`` (else the ``/FontBBox`` bottom) scaled by the size."""

    @property
    def bold(self) -> bool:
        """Bold, from FontDescriptor evidence with BaseFont-name fallback."""

    @property
    def italic(self) -> bool:
        """Italic, from FontDescriptor evidence with BaseFont-name
        fallback."""

    @property
    def monospace(self) -> bool:
        """FontDescriptor ``/Flags`` FixedPitch."""

    @property
    def serif(self) -> bool:
        """FontDescriptor ``/Flags`` Serif."""

    @property
    def font_family(self) -> str:
        """The font family the FontDescriptor ``/FontFamily`` states
        (ISO 32000-1 Table 122); empty when it states none."""

    @property
    def font_stretch(self) -> str | None:
        """The font width the FontDescriptor ``/FontStretch`` states, in
        lower case with hyphens (``"ultra-condensed"`` to
        ``"ultra-expanded"``); ``None`` when it states none or a name
        outside Table 122."""

    @property
    def font_weight(self) -> float | None:
        """The font weight the FontDescriptor ``/FontWeight`` states (100
        to 900); ``None`` when it states none. ``bold`` is the reading of
        it."""

    @property
    def underline(self) -> bool:
        """A drawn ruling sits just below the baseline, covers most of the
        span and stops within an em of the text it covers, or an
        ``/Underline`` or ``/Squiggly`` annotation covers the span. PDF has
        no underline attribute: the drawn case is read from the page's
        geometry, so a cell border that ends where the cell's text ends can
        read as one."""

    @property
    def strikethrough(self) -> bool:
        """A drawn ruling crosses the span's x-height band under the same
        coverage rules as ``underline``, or a ``/StrikeOut`` annotation
        covers the span."""

    @property
    def highlight(self) -> bool:
        """A filled rectangle about a line tall lies behind the span:
        painted before it, colored (white and gray bands are backgrounds),
        lighter than its text, covering most of it and stopping within an
        em of the text it covers. Paragraph shading and cell backgrounds run
        to their box edges and do not count. A ``/Highlight`` annotation
        covering the span sets it too."""

    @property
    def highlight_color(self) -> tuple[float, float, float] | None:
        """The highlight's color as RGB in ``[0, 1]``: the rectangle's fill
        color, read the way ``color`` is, or the annotation's ``/C``;
        ``None`` without a highlight, and for an annotation without a
        color."""

    @property
    def rise(self) -> float:
        """The text rise (``Ts``) the span was shown under: positive above
        the baseline — a superscript/subscript signal."""

    @property
    def vertical(self) -> bool:
        """Writing mode 1: the text advances downward."""

    @property
    def invisible(self) -> bool:
        """Shown under render mode 3 or 7, which paint nothing — the shape
        of an OCR text layer under a scanned image."""

    @property
    def color(self) -> tuple[float, float, float] | None:
        """Fill color as RGB in ``[0, 1]``; ``None`` for pattern fills,
        which have no single color."""

    @property
    def artifact(self) -> str | None:
        """The class of the ``/Artifact`` marked-content sequence the span
        was shown inside (ISO 32000-1 14.8.2.2): ``"Pagination"``,
        ``"Layout"``, ``"Page"``, ``"Background"``, or ``"Artifact"`` for one
        without a type; ``None`` for real content."""

    @property
    def artifact_subtype(self) -> str | None:
        """The ``/Subtype`` of a pagination artifact: ``"Header"``,
        ``"Footer"``, ``"Watermark"`` or a producer's own name; ``None``
        otherwise."""

    @property
    def alt(self) -> str | None:
        """The alternate description that applies to the span (ISO 32000-1
        14.9.3): the ``/Alt`` of the marked-content sequence it was shown
        inside, else, under structure-tree reading order, the ``/Alt`` of
        the nearest structure element above it; ``None`` when neither gives
        one. A description, not a replacement: ``text`` stays what was
        shown."""

    @property
    def lang(self) -> str | None:
        """The language of the span's text (ISO 32000-1 14.9.2): the
        ``/Lang`` of the marked-content sequence it was shown inside, else,
        under structure-tree reading order, the ``/Lang`` of the nearest
        structure element above it, then the catalog's. ``None`` leaves the
        language undecided: the other orders do not read the structure
        tree, so fall back to ``Document.language`` there."""

    @property
    def expansion(self) -> str | None:
        """The expansion of the abbreviation or acronym the span shows (ISO
        32000-1 14.9.5): the ``/E`` of the marked-content sequence it was
        shown inside, else, under structure-tree reading order, the ``/E``
        of the nearest structure element above it; ``None`` when neither
        gives one. Like ``alt``, a description: ``text`` stays what was
        shown."""

class SpanIter:
    """Lazy sync iterator over a document's styled spans; buffers one
    page's spans at a time, extracting each page with the GIL released."""

    def __iter__(self) -> "SpanIter":
        """Returns the iterator itself."""

    def __next__(self) -> Span:
        """The next span; raises ``StopIteration`` when the walk is
        exhausted, ``PdfError`` when a page cannot be materialized."""

class AsyncSpanIter:
    """Async iterator over a document's styled spans. Each refill extracts
    one page on a Rust runtime, so the event loop is never blocked, and
    ``__anext__`` hands that page's spans over without suspending. A
    cancelled ``__anext__`` loses no span; an exhausted iterator keeps
    raising ``StopAsyncIteration``."""

    def __aiter__(self) -> "AsyncSpanIter":
        """Returns the iterator itself."""

    async def __anext__(self) -> Span:
        """The next span; raises ``StopAsyncIteration`` when the walk is
        exhausted, ``PdfError`` when a page cannot be materialized."""

class Document:
    """A loaded PDF document.

    Construct from exactly one of ``path`` or ``data``; passing neither or
    both raises ``ValueError``. ``password`` opens an encrypted file, as
    either the user or the owner password (the empty user password opens
    transparently without one).

    Thread-safety: a ``Document`` (and any ``Page`` it hands out) may be
    used from any thread. Access to the underlying parsed document is
    serialized internally, and ``extract_text``/``render`` release the GIL
    while they run, so other Python threads keep making progress during
    long extractions or renders.
    """

    def __init__(
        self,
        path: str | os.PathLike[str] | None = None,
        *,
        data: bytes | None = None,
        password: str = "",
    ) -> None:
        """Opens a PDF from exactly one of ``path`` or ``data``; passing
        neither or both raises ``ValueError``. ``password`` opens an
        encrypted file, as either the user or the owner password."""

    @property
    def page_count(self) -> int:
        """Number of pages in the document."""

    @property
    def version(self) -> str:
        """PDF version from the file header, e.g. ``"1.7"``."""

    @property
    def metadata(self) -> dict[str, str]:
        """Document metadata; only keys present in the file are included.

        Possible keys: ``title``, ``author``, ``subject``, ``keywords``,
        ``creator``, ``producer``, ``creation_date``, ``mod_date``.
        """

    @property
    def language(self) -> str | None:
        """The language the catalog declares for the document's text (ISO
        32000-1 14.9.2), e.g. ``"en-US"``; ``None`` when it declares none.
        A span's own ``lang`` overrides it for that span."""

    def __len__(self) -> int:
        """Number of pages, so ``len(doc)`` mirrors ``doc.page_count``."""

    def __getitem__(self, index: int) -> Page:
        """The page at ``index`` (0-based; negative indexes count from the
        end). Raises ``IndexError`` when out of range."""

    def render_pages(
        self,
        pages: list[int] | None = None,
        scale: float = 1.0,
        fonts: str | None = None,
        font_dir: str | None = None,
        compression: str = "default",
        format: str = "png",
        quality: int = 90,
    ) -> list[bytes]:
        """Renders every page (or the 0-based ``pages`` given, in the order
        given) to image bytes (PNG unless ``format`` says otherwise), fanned
        out across the machine's cores."""

    def extract_text(
        self, *, reading_order: str = "content", invisible_text: bool = False
    ) -> str:
        """Extracts text from all pages, joined by form feed (``"\\f"``)."""

    def extract_markdown(
        self, *, reading_order: str = "content", invisible_text: bool = False
    ) -> str:
        """Whole-document markdown: headings, lists and tables inferred from
        layout; heading sizes judged across the document."""

    def layout(
        self,
        pages: list[int] | None = None,
        *,
        reading_order: str = "content",
        invisible_text: bool = False,
        line_overlap: float = 0.5,
        redraw_tolerance: float = 0.1,
        paragraph_gap: float = 1.8,
        paragraph_pitch: Literal["median", "lower_half_median"] = "median",
        min_pitch_steps: int = 4,
        flow_step_up: float = 2.0,
        flow_line_up: float = 1.0,
        flow_step_aside: float = 2.0,
        heading_min_delta: float = 1.0,
        heading_max_chars: int = 120,
        bold_heading_max_chars: int = 72,
        heading_merge_step: float = 1.8,
        list_min_lines: int = 2,
        list_continuation_indent: float = 0.5,
        page_title_min_gap: float = 1.5,
        header_footer_min_pages: int = 3,
    ) -> list[list[LayoutBlock]]:
        """The document's layout: per page, the headings, paragraphs, lists
        and tables ``extract_markdown`` renders, each a ``LayoutBlock`` with
        its box in PDF user space. Heading sizes and running headers and
        footers are judged across the whole document; ``pages`` (0-based,
        negative from the end) picks which pages are returned, in the order
        given. The remaining keywords tune the thresholds blocks are cut by:
        ``line_overlap`` (share of the smaller height two spans must overlap
        to share a line), ``redraw_tolerance`` (offset, in font sizes, within
        which the same text drawn twice in place reads once; 0 keeps both),
        ``paragraph_gap`` (baseline step, in line pitches,
        that breaks a paragraph), ``paragraph_pitch`` (``"median"`` step or
        ``"lower_half_median"`` of the downward steps, falling back to the
        median line size below ``min_pitch_steps`` steps), ``flow_step_up``,
        ``flow_line_up`` and ``flow_step_aside`` (rises and sideways jumps,
        in line sizes, that open a new content-order flow),
        ``heading_min_delta`` (points above body size a heading needs),
        ``heading_max_chars``, ``bold_heading_max_chars``,
        ``heading_merge_step`` (step, in line sizes, that keeps heading lines
        together), ``list_min_lines``, ``list_continuation_indent`` (indent,
        in sizes, of a wrapped item line), ``page_title_min_gap`` (gap, in
        pitches, under a body-size page title) and
        ``header_footer_min_pages``."""

    def elements(
        self,
        *,
        physical: bool = True,
        logical: bool = True,
        pages: list[int] | None = None,
        content_ops: bool = False,
    ) -> Iterator[Element]:
        """Lazily iterates the document's elements: physical file
        structure in file order, then logical document structure in
        document order. Nothing is parsed or decoded before it is
        yielded; each step releases the GIL while parsing.
        """

    def spans(
        self, pages: list[int] | None = None, *, reading_order: str = "content"
    ) -> Iterator[Span]:
        """Lazily iterates the document's styled text spans, page by
        page: every page's, or the 0-based ``pages`` given, in the order
        given. Each step releases the GIL and shares one font cache
        across the walk."""

    def interactive_form(self) -> InteractiveForm | None:
        """The interactive form dictionary (ISO 32000-1 12.7.2): the root
        fields and the defaults their widgets are drawn with; ``None`` for
        a document without a form."""

    def form_fields(self) -> list[FormField]:
        """Every field of the interactive form (ISO 32000-1 12.7.3), depth
        first from the root fields in the order written, each with the
        inheritable entries taken from the nearest ancestor that has them.
        Empty without a form. Releases the GIL while the tree is read."""

    def outline(self) -> list[OutlineItem]:
        """The outline, the bookmark panel (ISO 32000-1 12.3.3): the
        top-level items with their children in panel order, each
        destination's page resolved to its 0-based index. Empty without
        one. Releases the GIL."""

    def named_destinations(self) -> dict[str, Destination]:
        """The named destinations (ISO 32000-1 12.3.2.3) from the
        catalog's ``/Dests`` dictionary and its ``/Names`` tree, keyed by
        the decoded name; a name in both takes the tree's. Releases the
        GIL while they are read."""

    def page_labels(self) -> list[PageLabel] | None:
        """The page-numbering ranges (ISO 32000-1 12.4.2), sorted by first
        page; ``None`` when the document defines none."""

    def page_label(self, index: int) -> str | None:
        """The label the page at 0-based ``index`` shows, such as ``"iv"``
        or ``"A-3"``; ``None`` when the document defines no page labels
        or has no such page."""

    def embedded_files(self) -> list[EmbeddedFile]:
        """The files embedded at document level (ISO 32000-1 7.11.4), the
        attachments, in the order of the catalog's name tree;
        ``embedded_file_data`` reads one."""

    def embedded_file_data(self, file: EmbeddedFile) -> bytes:
        """The decoded bytes of an embedded file. Releases the GIL. Raises
        ``PdfError`` when the specification embeds no stream or the stream
        will not decode."""

    def file_spec_data(self, spec: FileSpec) -> bytes:
        """The decoded bytes of the stream a file specification embeds
        (ISO 32000-1 7.11.4), such as a file attachment annotation's
        ``file``. Releases the GIL. Raises ``PdfError`` when the
        specification embeds no stream or the stream will not decode."""

    def additional_actions(self) -> list[TriggeredAction]:
        """The actions the catalog's additional-actions dictionary fires
        around closing, saving and printing the document (ISO 32000-1
        12.6.3, Table 197), in table order; empty without one. Read as
        data, never run. Releases the GIL."""

    def viewer_preferences(self) -> ViewerPreferences | None:
        """The viewer preferences the catalog declares (ISO 32000-1 12.2);
        ``None`` without the dictionary."""

    def extensions(self) -> list[DeveloperExtension]:
        """The developer extensions the catalog declares (ISO 32000-1
        7.12), sorted by prefix."""

    def linearization(self) -> Linearization | None:
        """The linearization parameter dictionary (ISO 32000-1 Annex F.3),
        the first object of a linearized file, as written; ``None`` when
        the file has none."""

    def is_linearized(self) -> bool:
        """Whether the file is linearized and its parameter dictionary
        still describes it (ISO 32000-1 Annex F.3): a declared length
        that no longer matches the file, after an appended update, makes
        the file ordinary PDF."""

    def output_intents(self) -> list[OutputIntent]:
        """The output intents the catalog declares (ISO 32000-1 14.11.5),
        in array order. Releases the GIL while they are read."""

    def optional_content_groups(self, event: str | None = "view") -> list[OptionalContentGroup]:
        """The optional content groups (PDF layers) the catalog declares
        (ISO 32000-1 8.11.2.1), in ``/OCGs`` order, each with its state
        under ``event``: ``"view"`` (the default, what a viewer shows on
        screen and what text extraction and rendering use), ``"print"``,
        ``"export"``, or ``None`` for the default configuration alone,
        without any usage application (8.11.4.4). Releases the GIL while
        they are read."""

    def piece_info(self) -> list[PagePiece]:
        """The page-piece data the catalog carries (ISO 32000-1 14.5), one
        entry per product sorted by product name; ``Page.piece_info``
        reads a page's. Releases the GIL."""

    def articles(self) -> list[ArticleThread]:
        """The article threads the catalog declares (ISO 32000-1 12.4.3),
        each with its beads in reading order and their pages resolved to
        0-based indices. Releases the GIL."""

    def permission_handlers(self) -> PermissionHandlers | None:
        """The catalog's permission handlers (ISO 32000-1 12.8.4), the
        certifying and usage rights signatures read as data and not
        verified; ``None`` without the dictionary."""

    def effective_version(self) -> str:
        """The version the file declares (ISO 32000-1 7.5.2): the header's,
        raised by a later ``/Version`` in the catalog, e.g. ``"2.0"``.
        ``version`` is the header's alone. Releases the GIL."""

    def trapped(self) -> Literal["true", "false", "unknown"]:
        """Whether the document has been trapped for printing (ISO 32000-1
        14.11.6), ``/Trapped`` in the information dictionary;
        ``"unknown"`` when absent. Releases the GIL."""

    def xmp_metadata(self) -> bytes | None:
        """The catalog's XMP packet (ISO 32000-1 14.3.2), decoded and not
        interpreted; ``None`` without one. Releases the GIL. Raises
        ``PdfError`` when the stream will not decode."""

    def named_pages(self) -> list[NamedPage]:
        """The pages and invisible page templates the catalog names for use
        in forms (ISO 32000-1 12.7.6), pages first. Releases the GIL."""

    def collection(self) -> Collection | None:
        """How the catalog presents the embedded files as a portable
        collection (ISO 32000-1 12.3.5); ``None`` for an ordinary
        document. Releases the GIL."""

    def xfa_packets(self) -> list[XfaPacket]:
        """The streams of the form's XFA resource (ISO 32000-1 12.7.8) in
        order; empty without one. Releases the GIL."""

    def xfa_packet_data(self, packet: XfaPacket) -> bytes:
        """The decoded bytes of one XFA packet, its XML not interpreted.
        Releases the GIL. Raises ``PdfError`` when the stream will not
        decode."""

    def permission_references(self) -> PermissionReferences | None:
        """What the catalog's permission handlers declare (ISO 32000-1
        12.8.4), read as data and neither verified nor enforced;
        ``None`` without the dictionary. Releases the GIL."""

    def signature_references(self, field: FormField) -> list[SignatureReference]:
        """The references of the signature ``field`` holds (ISO 32000-1
        12.8.1, Table 253), not verified; empty for an unsigned field or
        one of another type. Releases the GIL."""

    def requirements(self) -> list[Requirement]:
        """The requirements the catalog lists (ISO 32000-1 12.10.1), in
        order: the features a reader needs to show the document as
        intended, each with the handlers (12.10.2) for a reader that lacks
        it. Releases the GIL while they are read."""

    def legal_attestation(self) -> LegalAttestation | None:
        """The catalog's legal attestation (ISO 32000-1 12.8.5): the counts
        of content a certifying signature cannot vouch for and the
        signer's statement about it; ``None`` without the dictionary.
        Releases the GIL."""

class Page:
    """A single page of a document.

    Pages may be used from any thread; access to the shared document is
    serialized internally, and ``extract_text``/``render`` release the GIL.
    """

    @property
    def number(self) -> int:
        """0-based page index."""

    @property
    def width(self) -> float:
        """Page width in points (after rotation)."""

    @property
    def height(self) -> float:
        """Page height in points (after rotation)."""

    @property
    def rotation(self) -> int:
        """Page rotation in degrees: 0, 90, 180 or 270."""

    @property
    def media_box(self) -> tuple[float, float, float, float]:
        """The media box ``(x0, y0, x1, y1)`` in unrotated PDF user space
        — ``width``/``height`` swap under ``rotation``, the boxes never do.
        US Letter ``(0, 0, 612, 792)`` when the file declares none."""

    @property
    def crop_box(self) -> tuple[float, float, float, float]:
        """The crop box, clipped to the media box; defaults to the media
        box."""

    @property
    def bleed_box(self) -> tuple[float, float, float, float]:
        """The bleed box, clipped to the media box; defaults to the crop
        box."""

    @property
    def trim_box(self) -> tuple[float, float, float, float]:
        """The trim box, clipped to the media box; defaults to the crop
        box."""

    @property
    def art_box(self) -> tuple[float, float, float, float]:
        """The art box, clipped to the media box; defaults to the crop
        box."""

    def extract_text(
        self, *, reading_order: str = "content", invisible_text: bool = False
    ) -> str:
        """Extracts the page's text."""

    def extract_markdown(
        self, *, reading_order: str = "content", invisible_text: bool = False
    ) -> str:
        """Page markdown, ranking heading sizes against that page alone.
        ``Document.extract_markdown`` is the better answer whenever the
        whole document is at hand."""

    def layout(
        self,
        *,
        reading_order: str = "content",
        invisible_text: bool = False,
        line_overlap: float = 0.5,
        redraw_tolerance: float = 0.1,
        paragraph_gap: float = 1.8,
        paragraph_pitch: Literal["median", "lower_half_median"] = "median",
        min_pitch_steps: int = 4,
        flow_step_up: float = 2.0,
        flow_line_up: float = 1.0,
        flow_step_aside: float = 2.0,
        heading_min_delta: float = 1.0,
        heading_max_chars: int = 120,
        bold_heading_max_chars: int = 72,
        heading_merge_step: float = 1.8,
        list_min_lines: int = 2,
        list_continuation_indent: float = 0.5,
        page_title_min_gap: float = 1.5,
        header_footer_min_pages: int = 3,
    ) -> list[LayoutBlock]:
        """The page's layout blocks, ranking heading sizes against that page
        alone. ``Document.layout`` is the better answer whenever the whole
        document is at hand; same keywords."""

    def spans(self, *, reading_order: str = "content") -> list[Span]:
        """The page's styled text spans, in emission order. Releases the
        GIL like ``extract_text``, and is lenient the same way:
        unreadable content yields no spans rather than raising."""

    def images(self) -> list[PlacedImage]:
        """Every image the page draws, where it draws it: one
        ``PlacedImage`` per draw in drawing order, with the device-space
        box of the image's unit square under the CTM at its ``Do`` (or
        ``BI``), its native size and its stencil flag; no pixel is
        decoded. Images in optional-content layers the document turns off
        are excluded, like text; stencil masks are included, unlike
        ``extract_images``. Releases the GIL like ``spans`` and is lenient
        the same way."""

    def render(
        self,
        scale: float = 1.0,
        fonts: str | None = None,
        font_dir: str | None = None,
        compression: str = "default",
        format: str = "png",
        quality: int = 90,
    ) -> bytes:
        """Renders the page at ``scale`` and returns the encoded image: PNG
        unless ``format`` says otherwise.

        ``scale`` must be a positive, finite number (``ValueError``
        otherwise); 1.0 maps one PDF point to one pixel.

        ``fonts`` selects how aggressively non-embedded glyphs are painted:
        ``"embedded-only"``, ``"all-embedded"`` or ``"full"``. ``"full"``
        substitutes replacement faces for non-embedded fonts, read from
        ``font_dir`` if given, or else discovered from the optional
        ``pdfboss-fonts`` package; if neither is available an explicit
        ``fonts="full"`` raises ``ValueError`` (install with ``pip install
        pdfboss[full]``, or pass ``font_dir=...``). The default, ``None``,
        resolves to ``"full"`` when a face source is at hand and to
        ``"all-embedded"`` when none is.

        ``format`` picks the file format: ``"png"``, ``"ppm"`` (binary P6,
        RGB), ``"bmp"`` (24-bit) or ``"jpeg"`` (``"jpg"`` is accepted too).
        PPM and BMP are a header plus the pixels, dropping alpha;
        ``compression`` trades PNG encode time against file size
        (``"none"``, ``"fast"``, ``"default"`` or ``"best"``) and only
        shapes PNG; ``quality`` (1 to 100) is the JPEG quality and only
        shapes JPEG. Apart from JPEG, every choice produces the same pixels.

        Content pdfboss cannot read is skipped rather than raising, so a
        page can come out blank; ``render_reporting`` says what was lost.
        """

    def render_reporting(
        self,
        scale: float = 1.0,
        fonts: str | None = None,
        font_dir: str | None = None,
        compression: str = "default",
        format: str = "png",
        quality: int = 90,
    ) -> tuple[bytes, list[str]]:
        """Renders the page like ``render``, returning ``(image, warnings)``.

        ``warnings`` holds one line per distinct piece of content the
        render dropped or approximated, e.g. ``"1 image skipped:
        the data could not be interpreted"``, and is empty when the page
        rasterized exactly as it describes itself.
        """

    def extract_images(self, compression: str = "default") -> list[PageImage]:
        """Every image the page draws, each decoded at its native pixel
        dimensions and re-encoded as PNG, in drawing order.

        An image drawn twice appears twice; an XObject the content never
        draws does not appear; stencil masks (``/ImageMask true``) paint a
        fill color rather than carrying pixels of their own and are
        skipped. An image's ``/SMask`` becomes the PNG alpha channel.

        ``compression`` trades PNG encode time against file size exactly
        as in ``render``. Lenient like rendering: content that cannot be
        read or decoded contributes nothing rather than raising.
        """

    def piece_info(self) -> list[PagePiece]:
        """The page-piece data the page carries (ISO 32000-1 14.5), one
        entry per product sorted by product name. Releases the GIL."""

    def thumbnail(self) -> Thumbnail | None:
        """The page's thumbnail image (ISO 32000-1 12.3.4) as written: its
        size, bit depth, colour space and decode array; ``None`` for a
        page without one. ``thumbnail_image`` decodes it. Releases the
        GIL."""

    def thumbnail_image(self, compression: str = "default") -> PageImage | None:
        """The page's thumbnail (ISO 32000-1 12.3.4) decoded at its own
        size and PNG-encoded; ``None`` for a page without one or whose
        thumbnail will not decode. ``compression`` trades encode time
        against size as in ``extract_images``. Releases the GIL."""

    def beads(self) -> list[tuple[int, int]]:
        """The beads of article threads on the page (ISO 32000-1 12.4.3)
        as ``(num, gen)`` references, in the order written;
        ``Document.articles`` reads the threads. Releases the GIL."""

    def presentation(self) -> Presentation | None:
        """How the page is shown in a presentation (ISO 32000-1 12.4.4),
        its display duration and transition; ``None`` when the page sets
        neither. Releases the GIL."""

    def viewports(self) -> list[Viewport]:
        """The page's measurement viewports (ISO 32000-1 12.9), in order:
        each a rectangle with the scale that maps it to real-world units;
        empty for a page without any. Releases the GIL."""

    def separation_info(self) -> SeparationInfo | None:
        """The page's separation dictionary (ISO 32000-1 14.11.4): the
        colorant a pre-separated page prints and the pages of its
        separation set, resolved to 0-based indices; ``None`` for a page
        without one. Releases the GIL."""

    def annotations(self) -> list[Annotation]:
        """The page's annotations (ISO 32000-1 12.5.2) in the order of its
        ``/Annots`` array, each with its markup entries, reply state, link
        destination, attached file and actions read as data; empty for a
        page without any. Releases the GIL."""

    def additional_actions(self) -> list[TriggeredAction]:
        """The actions the page's additional-actions dictionary fires when
        the page opens and closes (ISO 32000-1 12.6.3, Table 195), in that
        order; empty without one. Releases the GIL."""

    def user_unit(self) -> float:
        """The size of one unit of the page's space in points (ISO 32000-1
        14.11.2, Table 30), 1.0 unless the page sets ``/UserUnit``. The page
        boxes and text positions are in these units. Releases the GIL."""

    def tab_order(self) -> Literal["row", "column", "structure"] | None:
        """The order the page asks for when tabbing through its annotations
        (ISO 32000-1 12.5.1), ``/Tabs``; ``None`` when it asks for none.
        Releases the GIL."""

    def xmp_metadata(self) -> bytes | None:
        """The page's own XMP packet (ISO 32000-1 14.3.2), decoded and not
        interpreted; ``None`` without one. Releases the GIL. Raises
        ``PdfError`` when the stream will not decode."""

    def user_properties(self, item: ContentItem, element: tuple[int, int]) -> list[UserProperty]:
        """The user properties of a structure element (ISO 32000-1
        14.7.5.4), in file order; empty without any. ``element`` is a
        ``(num, gen)`` reference from ``item.path``. Releases the GIL."""

    def print_field(self, item: ContentItem, element: tuple[int, int]) -> PrintField | None:
        """The attributes of a form field printed as page content (ISO
        32000-1 14.8.5.6); ``None`` unless the element is a Form.
        ``element`` is a
        ``(num, gen)`` reference from ``item.path``. Releases the GIL."""

    def table_cell(self, item: ContentItem, element: tuple[int, int]) -> TableCell | None:
        """The spans, headers and scope of a table cell (ISO 32000-1
        14.8.5.7); ``None`` unless the element is a TH or TD.
        ``element`` is a
        ``(num, gen)`` reference from ``item.path``. Releases the GIL."""

    def table_summary(self, item: ContentItem, element: tuple[int, int]) -> str | None:
        """The summary of a table (ISO 32000-1 14.8.5.7); ``None`` unless
        the element is a Table that has one. ``element`` is a
        ``(num, gen)`` reference from ``item.path``. Releases the GIL."""

    def content_items(self) -> list[ContentItem]:
        """The page's content items in structure-tree order (ISO 32000-1
        14.7.4): the marked-content sequences of its content stream and
        the annotations the tree holds through object references
        (14.7.4.3), ranked together, so each annotation sits where
        14.8.2.3.2 puts it in the page's content order. Empty for a page
        the tree does not reach. Releases the GIL."""

class PageImage:
    """One embedded image extracted from a page: PNG-encoded pixels at
    the image's own native dimensions, straight alpha, ``/SMask``
    applied."""

    @property
    def width(self) -> int:
        """Native pixel width of the embedded image."""

    @property
    def height(self) -> int:
        """Native pixel height of the embedded image."""

    @property
    def data(self) -> bytes:
        """The image re-encoded as PNG (RGBA8)."""

class PlacedImage:
    """One image a page draws, where it is drawn, yielded by
    ``Page.images``: the device-space box of image space's unit square
    under the CTM at its ``Do`` (or ``BI``), plus the native size and
    stencil flag its dictionary states. Placement, not pixels:
    ``Page.extract_images`` decodes the content."""

    @property
    def page(self) -> int:
        """0-based index of the page the image is drawn on."""

    @property
    def bbox(self) -> tuple[float, float, float, float]:
        """Device-space box ``(x0, y0, x1, y1)``, y-up and normalized:
        the box around the image's four corners under the CTM, so a
        rotated image reports the box around its outline. The same space
        as ``media_box`` (unrotated user space); unclipped to the page's
        boxes."""

    @property
    def width(self) -> int:
        """Native pixel width (``/Width``); 0 when the dictionary states
        none."""

    @property
    def height(self) -> int:
        """Native pixel height (``/Height``); 0 when the dictionary
        states none."""

    @property
    def stencil(self) -> bool:
        """``/ImageMask true``: a 1-bit stencil painting the fill color,
        which ``extract_images`` skips."""

    @property
    def inline(self) -> bool:
        """Drawn by an inline ``BI … ID … EI`` sequence rather than a
        ``Do``."""

class LayoutBlock:
    """One block of a page's layout, in reading order, yielded by
    ``Document.layout`` and ``Page.layout``."""

    @property
    def kind(self) -> Literal["heading", "paragraph", "list", "table"]:
        """What the block is."""

    @property
    def level(self) -> int | None:
        """A heading's level, 1 to 6; ``None`` for other blocks."""

    @property
    def role(self) -> Literal["body", "quote", "page_header", "page_footer"] | None:
        """A paragraph's role; ``None`` for other blocks."""

    @property
    def bbox(self) -> tuple[float, float, float, float]:
        """``(x0, y0, x1, y1)`` in PDF user space, y-up, like ``Span.bbox``."""

    @property
    def text(self) -> str:
        """The block as plain text, as ``extract_text`` writes it."""

    @property
    def items(self) -> list[LayoutListItem]:
        """A list's items; empty for other blocks."""

    @property
    def rows(self) -> list[list[LayoutCell]]:
        """A table's rows of cells; empty for other blocks."""

class LayoutListItem:
    """One item of a layout list."""

    @property
    def marker(self) -> str:
        """The marker as the page writes it (``"-"``, ``"1."``)."""

    @property
    def text(self) -> str:
        """The item's text, marker removed, lines joined by ``"\\n"``."""

    @property
    def bbox(self) -> tuple[float, float, float, float]:
        """The box of the item's lines, like ``LayoutBlock.bbox``."""

class LayoutCell:
    """One cell of a layout table."""

    @property
    def text(self) -> str:
        """The cell's text; empty for an empty cell."""

    @property
    def colspan(self) -> int:
        """Columns the cell spans."""

    @property
    def rowspan(self) -> int:
        """Rows the cell spans."""

class InteractiveForm:
    """The interactive form dictionary (ISO 32000-1 12.7.2, Table 218):
    the root fields and the defaults their widgets are drawn with,
    returned by ``Document.interactive_form``.
    """

    fields: list[tuple[int, int]]
    """The root fields, those with no parent, as ``(num, gen)`` references."""

    need_appearances: bool
    """Whether a reader should build the widgets' appearance streams itself."""

    signatures_exist: bool
    """Whether the document carries at least one signature field with a
    signature."""

    append_only: bool
    """Whether the document may only be saved as incremental updates, so
    its signatures stay valid."""

    calculation_order: list[tuple[int, int]]
    """The fields with calculation actions, in the order their values are
    recalculated, as ``(num, gen)`` references."""

    default_resources: dict[str, object] | None
    """The default resources for the fields' appearance streams, as a plain
    dict through the ``Element.value()`` conversion; ``None`` when the form
    names none."""

    default_appearance: str | None
    """The document-wide default appearance string for variable text, a
    content fragment such as ``"/Helv 0 Tf 0 g"``, as written."""

    quadding: Literal["left", "centered", "right"] | None
    """The document-wide default justification of variable text; ``None``
    when the form sets none."""

    xfa: bool
    """Whether the form carries an XFA resource."""

class FieldFlags:
    """A field's flag word (ISO 32000-1 Tables 221, 226, 228 and 230) with
    one boolean per flag the standard defines; which flags mean anything
    depends on the field's type. ``int(flags)`` is the raw word.
    """

    bits: int
    """The raw flag word."""

    names: list[str]
    """The names of the flags that are set, in bit order, each also
    available as a boolean attribute of the same name."""

    read_only: bool
    required: bool
    no_export: bool
    multiline: bool
    password: bool
    file_select: bool
    do_not_spell_check: bool
    do_not_scroll: bool
    comb: bool
    rich_text: bool
    combo: bool
    edit: bool
    sort: bool
    multi_select: bool
    commit_on_sel_change: bool
    no_toggle_to_off: bool
    radio: bool
    pushbutton: bool
    radios_in_unison: bool

    def __int__(self) -> int:
        """The raw flag word."""

class AppearanceCharacteristics:
    """The captions and icons a button widget is drawn with (ISO 32000-1
    12.5.6.19, Table 189)."""

    caption: str | None
    """The caption shown while the button is at rest."""

    rollover_caption: str | None
    """The caption shown while the cursor is over the button."""

    alternate_caption: str | None
    """The caption shown while the mouse button is down."""

    icon: tuple[int, int] | None
    """The normal icon, a form XObject as a ``(num, gen)`` reference."""

    rollover_icon: tuple[int, int] | None
    """The rollover icon as a ``(num, gen)`` reference."""

    alternate_icon: tuple[int, int] | None
    """The alternate icon as a ``(num, gen)`` reference."""

    caption_position: Literal[
        "caption-only", "icon-only", "below", "above", "right", "left", "overlaid"
    ]
    """Where the caption sits relative to the icon; ``"caption-only"`` by
    default."""

class Widget:
    """A widget annotation that draws a field (ISO 32000-1 12.5.6.19), as
    far as the field's state needs it."""

    ref: tuple[int, int]
    """The annotation dictionary's ``(num, gen)`` reference; the field's
    own for a field merged with its single widget."""

    appearance_state: str | None
    """The appearance state the widget shows."""

    on_state: str | None
    """The widget's on state: the one key of its normal appearance
    dictionary other than ``Off``. ``None`` when the normal appearance is a
    single stream or names no or several other states."""

    characteristics: AppearanceCharacteristics | None
    """The captions and icons a button widget is drawn with; ``None``
    without the dictionary."""

class ChoiceOption:
    """One option of a choice field (ISO 32000-1 12.7.4.4), or one export
    value of a check box or radio button."""

    export_value: str
    """The value exported for the option."""

    name: str
    """The text shown to the user; also what the field's value names when
    the option is selected. A lone string in the file is both."""

class Signature:
    """A signature dictionary (ISO 32000-1 12.8.1, Table 252) as the value
    of a signature field, read as data: nothing here is verified."""

    filter: str | None
    """The name of the preferred signature handler."""

    sub_filter: str | None
    """The encoding of the signature value, such as ``adbe.pkcs7.detached``."""

    byte_range: list[tuple[int, int]]
    """The ``(offset, length)`` pairs of the file bytes the signature covers."""

    contents: bytes
    """The signature value as stored, usually DER-encoded PKCS#7."""

    name: str | None
    """The name of the person or authority signing."""

    signing_time: str | None
    """The time of signing as the PDF date string written."""

    location: str | None
    """The CPU host name or physical location of the signing."""

    reason: str | None
    """The reason for the signing."""

    contact_info: str | None
    """How to contact the signer to verify the signature."""

class DefaultAppearance:
    """The parts of a default appearance string (ISO 32000-1 12.7.3.3)
    that matter for drawing variable text: the font resource name and
    size from ``Tf`` and the fill colour from ``g``, ``rg`` or ``k``."""

    @staticmethod
    def parse(da: str) -> "DefaultAppearance":
        """Reads a default appearance string such as ``"/Helv 12 Tf 0
        g"``; every part the string leaves out or fails to parse is
        ``None``."""

    font: str | None
    """The font resource name ``Tf`` selects, without the slash."""

    font_size: float | None
    """The font size ``Tf`` sets; 0 asks the viewer to fit the text to the
    field."""

    fill_color: list[float] | None
    """The fill colour components: one for ``g``, three for ``rg``, four
    for ``k``."""

class FormField:
    """One field of the interactive form (ISO 32000-1 12.7.3, Table 220)
    with the inheritable entries taken from the nearest ancestor that has
    them, yielded by ``Document.form_fields``. The typed readers ``text``,
    ``button_kind``, ``state``, ``checked``, ``on_widgets``, ``signature``
    and ``selected`` interpret ``value`` by field type.
    """

    ref: tuple[int, int]
    """The field dictionary's own ``(num, gen)`` reference."""

    parent: tuple[int, int] | None
    """The parent field's ``(num, gen)`` reference; ``None`` for a root field."""

    kids: list[tuple[int, int]]
    """The child fields as ``(num, gen)`` references, in the order written."""

    widgets: list[Widget]
    """The widget annotations that draw this field: the kids that are
    widgets without a name of their own, or the field itself when its
    single widget is merged into it."""

    field_type: Literal["button", "text", "choice", "signature"] | None
    """The field's type, inherited; ``None`` for a field that names no
    type, such as a container of other fields."""

    partial_name: str | None
    """The field's own partial name."""

    name: str
    """The fully qualified name: the partial names from the root field
    down, joined by periods. A field without a partial name shares its
    parent's name; an unnamed root has the empty name."""

    alternate_name: str | None
    """The name shown to the user in place of the field name."""

    mapping_name: str | None
    """The name used when the field's data is exported."""

    flags: FieldFlags
    """The field's flags, inherited."""

    value: object
    """The field's value, inherited, as plain Python data through the
    ``Element.value()`` conversion, in the format of the field's type;
    ``None`` without one."""

    default_value: object
    """The value a reset-form action restores, as plain Python data."""

    default_appearance: str | None
    """The default appearance string the field's variable text is drawn
    with (ISO 32000-1 12.7.3.3), a content fragment such as ``"/Helv 0
    Tf 0 g"``, as written: the field's own, its nearest ancestor's, or
    the form's document-wide one. ``DefaultAppearance.parse`` reads it."""

    quadding: Literal["left", "centered", "right"]
    """The justification of the field's variable text (ISO 32000-1
    12.7.3.3), inherited like ``default_appearance``; ``"left"`` when
    nothing sets it."""

    default_style: str | None
    """The default style string of a rich text field (ISO 32000-1
    12.7.3.4), a CSS fragment as written."""

    rich_text: str | None
    """The rich text value of a text field (ISO 32000-1 12.7.3.4), an
    XHTML fragment; a value written as a stream is read into the
    string."""

    max_len: int | None
    """The most characters a text field's text may hold."""

    options: list[ChoiceOption]
    """The options of a choice field, or the export values of a check box
    or radio button, one per widget."""

    top_index: int
    """The index into ``options`` of the first option a scrollable list box
    shows; 0 by default."""

    selected_indices: list[int]
    """The indices into ``options`` of a multi-select choice field's
    selected options, as written."""

    additional_actions: dict[str, object] | None
    """The field's additional-actions dictionary as a plain dict, as
    written; ``None`` without one."""

    lock: tuple[int, int] | None
    """The signature field lock dictionary as a ``(num, gen)`` reference."""

    seed_value: tuple[int, int] | None
    """The seed value dictionary as a ``(num, gen)`` reference."""

    text: str | None
    """The text of a text field; ``None`` for another type or no value."""

    button_kind: Literal["push-button", "check-box", "radio-buttons"] | None
    """Which kind of button a button field is; ``None`` for another type."""

    state: str | None
    """The appearance state a check box or radio button field is in, the
    name its widgets key their on and off appearances by; ``"Off"``
    without a value. ``None`` for a push button or another type."""

    checked: bool | None
    """Whether a check box is checked; ``None`` for a field that is no
    check box."""

    on_widgets: list[int]
    """The indices into ``widgets`` of the widgets in the on state; the
    same indices pick the export values out of ``options``. Empty for a
    field in the off state, a push button, or another type."""

    signature: Signature | None
    """The signature a signature field holds; ``None`` for another type or
    an unsigned field."""

    selected: list[str]
    """The names of a choice field's selected options; empty for another
    type or no value."""

class Destination:
    """One explicit destination (ISO 32000-1 12.3.2.2): a page and how the
    viewer shows it, as an outline item's target or a named destination."""

    page: int | None
    """The 0-based index of the page shown: the page the destination's
    reference names, or the page number a remote destination gives.
    ``None`` when the reference names no page of this document."""

    page_ref: tuple[int, int] | None
    """The ``(num, gen)`` reference of the page shown; ``None`` when the
    destination gives a page number instead."""

    fit: Literal["xyz", "fit", "fit-h", "fit-v", "fit-r", "fit-b", "fit-bh", "fit-bv"]
    """How the page is shown. ``"xyz"`` takes ``left``, ``top`` and
    ``zoom``; ``"fit-h"`` and ``"fit-bh"`` take ``top``; ``"fit-v"`` and
    ``"fit-bv"`` take ``left``; ``"fit-r"`` takes all four edges. A
    coordinate the kind does not take, or that the viewer keeps, is
    ``None``."""

    left: float | None
    top: float | None
    right: float | None
    bottom: float | None
    zoom: float | None

class OutlineItem:
    """One entry of the outline, the bookmark panel (ISO 32000-1 12.3.3,
    Table 153), with its children; returned by ``Document.outline``."""

    title: str
    """The title shown in the panel."""

    destination: Destination | None
    """Where activating the item goes; ``None`` for an item whose action
    is not a go-to within the document."""

    page: int | None
    """The 0-based index of the destination's page, a shortcut for
    ``destination.page``; ``None`` without one."""

    open: bool
    """Whether the item shows its children."""

    color: tuple[float, float, float]
    """The title's ``(r, g, b)`` colour in 0 to 1; black by default."""

    italic: bool
    bold: bool

    structure_element: tuple[int, int] | None
    """The structure element the item refers to as a ``(num, gen)``
    reference."""

    children: list[OutlineItem]
    """The item's children, in panel order."""

class PageLabel:
    """One page-numbering range (ISO 32000-1 12.4.2): how the pages from
    ``first_page`` on are labelled until the next range starts; returned
    by ``Document.page_labels``. The write-side ``write.PageLabel`` takes
    the same fields."""

    first_page: int
    """The 0-based index of the first page the range labels."""

    style: Literal["decimal", "roman-upper", "roman-lower", "letters-upper", "letters-lower"] | None
    """The numbering style; ``None`` for labels that are the prefix alone."""

    prefix: str | None
    """The text put before each label's number."""

    start_at: int
    """The number the range's first page gets."""

    def label(self, index: int) -> str:
        """The label of the page at 0-based ``index``, which must be in the
        range."""

class EmbeddedFile:
    """One file embedded at document level (ISO 32000-1 7.11.4), an
    attachment; returned by ``Document.embedded_files`` and read by
    ``Document.embedded_file_data``."""

    name: str
    """The name the document files the attachment under."""

    file_name: str
    """The file name the specification gives, which may differ from
    ``name``; empty when it gives none."""

    description: str | None
    """The description shown next to the file."""

    file_system: str | None
    """The file system that interprets the specification, ``URL`` being
    the one the standard defines."""

    volatile: bool
    """Whether the file changes often enough that it must not be cached."""

    ref: tuple[int, int] | None
    """The embedded file stream's ``(num, gen)`` reference; ``None`` when
    the specification embeds no stream."""

    mime: str | None
    """The file's MIME type."""

    size: int | None
    """The uncompressed size in bytes, as declared."""

    created: str | None
    """The creation date as an ISO 8601 string, ``YYYY-MM-DDTHH:MM:SS``
    followed by ``Z`` or a ``+HH:MM`` offset."""

    modified: str | None
    """The modification date as an ISO 8601 string."""

    checksum: bytes | None
    """The MD5 digest of the uncompressed bytes, as stored."""

class ViewerPreferences:
    """The viewer preferences the catalog declares (ISO 32000-1 12.2,
    Table 150); every entry a missing one defaults holds its default.
    Returned by ``Document.viewer_preferences``."""

    hide_toolbar: bool
    hide_menubar: bool
    hide_window_ui: bool
    fit_window: bool
    center_window: bool

    display_doc_title: bool
    """Whether the window title shows the document's title rather than its
    file name."""

    non_full_screen_page_mode: Literal["use-none", "use-outlines", "use-thumbs", "use-oc"]
    """The panel shown on leaving full-screen mode."""

    direction: Literal["left-to-right", "right-to-left"]
    """The reading order that places pages shown side by side."""

    view_area: Literal["media-box", "crop-box", "bleed-box", "trim-box", "art-box"]
    """The page box shown on screen; ``"crop-box"`` by default."""

    view_clip: Literal["media-box", "crop-box", "bleed-box", "trim-box", "art-box"]
    """The page box the screen view is clipped to."""

    print_area: Literal["media-box", "crop-box", "bleed-box", "trim-box", "art-box"]
    """The page box printed."""

    print_clip: Literal["media-box", "crop-box", "bleed-box", "trim-box", "art-box"]
    """The page box printing is clipped to."""

    print_scaling: Literal["none", "app-default"]
    """The page scaling the print dialog starts with."""

    duplex: Literal["simplex", "duplex-flip-short-edge", "duplex-flip-long-edge"] | None
    """The paper handling the print dialog starts with; ``None`` when left
    to the viewer."""

    pick_tray_by_pdf_size: bool | None
    """Whether the printer picks the paper tray by the page size."""

    print_page_range: list[tuple[int, int]]
    """The ``(first, last)`` 1-based page ranges the print dialog starts
    with."""

    num_copies: int | None
    """The number of copies the print dialog starts with."""

class DeveloperExtension:
    """One developer extension the catalog declares (ISO 32000-1 7.12);
    returned by ``Document.extensions``."""

    prefix: str
    """The developer's registered prefix, such as ``"ADBE"``."""

    base_version: str
    """The PDF version the extension builds on, such as ``"1.7"``."""

    extension_level: int
    """The developer's extension level."""

class Linearization:
    """The linearization parameter dictionary (ISO 32000-1 Annex F.3,
    Table F.1), the first object of a linearized file, as written;
    returned by ``Document.linearization``."""

    version: float
    """The version of the linearization scheme, ``/Linearized``."""

    file_length: int
    """The file length the dictionary declares, ``/L``; a file whose real
    length differs has been updated since and is ordinary PDF."""

    hint_streams: list[tuple[int, int]]
    """The ``(offset, length)`` of each hint stream, ``/H``."""

    first_page_object: int
    """The object number of the first page's page object, ``/O``."""

    first_page_end: int
    """The offset of the end of the first page, ``/E``."""

    page_count: int
    """The number of pages, ``/N``."""

    main_xref_offset: int
    """The offset of the main cross-reference table, ``/T``."""

    first_page: int
    """The 0-based index of the page a viewer opens first, ``/P``; 0 when
    absent."""

class OutputIntent:
    """One output intent (ISO 32000-1 14.11.5, Table 365): the colour
    characteristics of the device the document was prepared for;
    returned by ``Document.output_intents``."""

    subtype: str
    """The intent's subtype, such as ``"GTS_PDFA1"`` or ``"GTS_PDFX"``."""

    output_condition: str | None
    """The human-readable name of the output condition."""

    output_condition_identifier: str | None
    """The registry's identifier of the output condition, or
    ``"Custom"``."""

    registry_name: str | None
    """The URI of the registry the identifier comes from."""

    info: str | None
    """The human-readable description of the intended device."""

    destination_profile: tuple[int, int] | None
    """The ICC profile stream's ``(num, gen)`` reference."""

class OptionalContentGroup:
    """One optional content group, a PDF layer (ISO 32000-1 8.11.2.1,
    Table 98), with its state under the usage application event it was
    read for; returned by ``Document.optional_content_groups``."""

    ref: tuple[int, int]
    """The group dictionary's ``(num, gen)`` reference, its identity in
    ``/OC`` entries and the configuration."""

    name: str | None
    """The group's name for a user interface, ``/Name``."""

    intent: list[str]
    """The group's intents, ``/Intent``: ``"View"``, ``"Design"``, or names
    an extension defines; ``["View"]`` when absent. A group whose intents
    share no name with the configuration's never hides content
    (8.11.2.3)."""

    usage: OptionalContentUsage
    """The group's usage dictionary, every field ``None`` when absent."""

    visible: bool
    """Whether the group is on under the state it was read for."""

class OptionalContentUsage:
    """An optional content usage dictionary (ISO 32000-1 8.11.4.4, Table
    102): what a group's content is for. The configuration's usage
    application dictionaries decide which of these entries set the
    group's state under each event."""

    view: bool | None
    """``/View /ViewState``: whether the group should be on when the
    document is opened on screen."""

    print: bool | None
    """``/Print /PrintState``: whether the group should be on when
    printed."""

    print_subtype: str | None
    """``/Print /Subtype``: the kind of print content, such as
    ``"Watermark"``, ``"Trapping"`` or ``"PrintersMarks"``."""

    export: bool | None
    """``/Export /ExportState``: whether the group should be on when
    exported to a format without optional content."""

    zoom_min: float | None
    """``/Zoom /min``: the magnification the group is on from."""

    zoom_max: float | None
    """``/Zoom /max``: the magnification below which the group is on."""

    language: str | None
    """``/Language /Lang``: the content's language tag, such as
    ``"es-MX"``."""

    language_preferred: bool
    """``/Language /Preferred``: whether the group is preferred on a
    partial language match."""

    page_element: str | None
    """``/PageElement /Subtype``: ``"HF"`` (header or footer), ``"FG"``,
    ``"BG"`` or ``"L"`` (logo)."""

    creator: str | None
    """``/CreatorInfo /Creator``: the application that created the
    group."""

    creator_subtype: str | None
    """``/CreatorInfo /Subtype``: the kind of content, such as
    ``"Artwork"`` or ``"Technical"``."""

    user_type: str | None
    """``/User /Type``: ``"Ind"``, ``"Ttl"`` or ``"Org"``."""

    user_names: list[str]
    """``/User /Name``: the individuals, titles or organizations named."""

class PagePiece:
    """One product's private data in a page-piece dictionary (ISO 32000-1
    14.5, Table 349); returned by ``Document.piece_info`` and
    ``Page.piece_info``."""

    product: str
    """The name of the product that owns the data."""

    last_modified: str | None
    """When the product last changed the data, as an ISO 8601 string;
    ``None`` when absent or unreadable."""

    private: object
    """The product's private data as plain Python data, as written;
    ``None`` without any."""

class Thumbnail:
    """A page's thumbnail image (ISO 32000-1 12.3.4) as written; returned
    by ``Page.thumbnail``, decoded by ``Page.thumbnail_image``."""

    width: int
    """The image width in samples."""

    height: int
    """The image height in samples."""

    bits_per_component: int | None
    """The bits per colour component."""

    color_space: object
    """The colour space as plain Python data: a name such as
    ``"DeviceRGB"``, or an array; ``None`` when the image names none."""

    decode: list[float] | None
    """The decode array mapping sample values to colour components."""

class Bead:
    """One bead of an article thread (ISO 32000-1 12.4.3, Table 161): a
    rectangle on a page."""

    ref: tuple[int, int]
    """The bead dictionary's ``(num, gen)`` reference."""

    page: int | None
    """The 0-based index of the page the bead is on; ``None`` when its
    reference names no page of this document."""

    page_ref: tuple[int, int] | None
    """The ``(num, gen)`` reference of the page the bead names, as
    written."""

    rect: tuple[float, float, float, float] | None
    """The bead's rectangle on its page, ``(x0, y0, x1, y1)``."""

class ArticleThread:
    """One article thread (ISO 32000-1 12.4.3, Table 160): its information
    dictionary and its beads in reading order; returned by
    ``Document.articles``."""

    ref: tuple[int, int] | None
    """The thread dictionary's ``(num, gen)`` reference; ``None`` for a
    thread written directly into the catalog's array."""

    info: dict[str, str]
    """The thread's information dictionary with the keys of
    ``Document.metadata``; only the entries present are included."""

    beads: list[Bead]
    """The beads in reading order, from the first bead along each
    ``/N``."""

class Transition:
    """A page's transition in a presentation (ISO 32000-1 12.4.4, Table
    162), with the table's defaults filled in for the entries the page
    leaves out."""

    style: Literal[
        "split",
        "blinds",
        "box",
        "wipe",
        "dissolve",
        "glitter",
        "replace",
        "fly",
        "push",
        "cover",
        "uncover",
        "fade",
    ]
    """The transition style; ``"replace"`` when absent."""

    duration: float
    """The effect's duration in seconds; 1 when absent."""

    dimension: Literal["horizontal", "vertical"]
    """The dimension a split or blinds effect moves in."""

    motion: Literal["inward", "outward"]
    """The direction of motion of a split or box effect."""

    direction: int | None
    """The direction of motion in degrees counterclockwise from left to
    right; ``None`` when the page names no direction, ``/None``."""

    scale: float
    """The starting or ending scale of a fly effect."""

    opaque: bool
    """Whether a fly effect's area is rectangular and opaque."""

class Presentation:
    """How a page is shown in a presentation (ISO 32000-1 12.4.4): its
    display duration and its transition; returned by
    ``Page.presentation``."""

    duration: float | None
    """How long the page is displayed in seconds before the presentation
    advances; ``None`` when the page sets no duration."""

    transition: Transition | None
    """The transition the page is reached through; ``None`` when the page
    sets none."""

class PermissionHandlers:
    """The catalog's permission handlers (ISO 32000-1 12.8.4, Table 258):
    the signatures that certify the document and grant usage rights,
    read as data and not verified; returned by
    ``Document.permission_handlers``."""

    doc_mdp: Signature | None
    """The certifying signature, ``/DocMDP``; ``None`` without one."""

    usage_rights: Signature | None
    """The usage rights signature, ``/UR3``; ``None`` without one."""

class Requirement:
    """One entry of the catalog's requirements array (ISO 32000-1 12.10.1,
    Table 266): a feature a reader needs to show the document as
    intended; returned by ``Document.requirements``."""

    kind: str
    """The requirement type, ``/S``: ``"EnableJavaScripts"`` is the one the
    standard defines; any other name is kept as written."""

    handlers: list[RequirementHandler]
    """The handlers a reader that does not meet the requirement runs,
    ``/RH``, in order."""

class RequirementHandler:
    """One requirement handler (ISO 32000-1 12.10.2, Table 267), read as
    data: pdfboss runs no JavaScript, so the handler is reported, not
    invoked."""

    kind: str
    """The handler type, ``/S``: ``"JS"`` runs a document-level JavaScript,
    ``"NoOp"`` does nothing; any other name is kept as written."""

    script: str | None
    """The name of the document-level JavaScript a ``"JS"`` handler runs,
    ``/Script``, as the catalog's name tree lists it."""

class LegalAttestation:
    """The catalog's legal attestation (ISO 32000-1 12.8.5, Table 259):
    how much content of each kind that a certifying signature cannot
    vouch for the document holds, and the signer's statement about it.
    Every count is read as written, an absent one as 0; nothing is
    recounted. Returned by ``Document.legal_attestation``."""

    java_script_actions: int
    launch_actions: int
    uri_actions: int
    movie_actions: int
    sound_actions: int
    hide_annotation_actions: int
    go_to_remote_actions: int
    alternate_images: int
    external_streams: int
    true_type_fonts: int
    external_ref_xobjects: int
    external_opi_dicts: int
    non_embedded_fonts: int
    dev_dep_gs_op: int
    dev_dep_gs_ht: int
    dev_dep_gs_tr: int
    dev_dep_gs_ucr: int
    dev_dep_gs_bg: int
    dev_dep_gs_fl: int
    annotations: int
    optional_content: int

    attestation: str | None
    """The signer's statement about the counted content, ``/Attestation``."""

    def counts(self) -> dict[str, int]:
        """Every count keyed by its attribute name, for callers that want
        the whole table at once."""

class Viewport:
    """A viewport (ISO 32000-1 12.9, Table 260): a page rectangle with its
    own measurement scale; returned by ``Page.viewports``. Where viewports
    overlap, the last one in the list whose box contains a point applies
    to it."""

    bbox: tuple[float, float, float, float]
    """The rectangle in default user space, ``/BBox``, as
    ``(x0, y0, x1, y1)``."""

    name: str | None
    """A descriptive title, ``/Name``."""

    measure: Measure | None
    """The units of the viewport's coordinate system, ``/Measure``;
    ``None`` without one."""

class Measure:
    """A measure dictionary (ISO 32000-1 12.9, Tables 261 and 262): how
    distances, areas and angles in a viewport convert to real-world
    units. Each axis is a chain of number formats from the coarsest unit
    to the finest, with the tables' defaults filled in."""

    subtype: str
    """``/Subtype``: ``"RL"``, rectilinear, the one kind the standard
    defines and the default; any other name is kept as written."""

    scale_ratio: str | None
    """The scale ratio as text, ``/R``, in the ``1in = 0.1 mi`` style."""

    x: list[NumberFormat]
    """The number formats for x distances, ``/X``."""

    y: list[NumberFormat]
    """The formats for y distances, ``/Y``; empty when they share ``x``'s."""

    distance: list[NumberFormat]
    """The formats for distances, ``/D``."""

    area: list[NumberFormat]
    """The formats for areas, ``/A``."""

    angle: list[NumberFormat]
    """The formats for angles, ``/T``."""

    slope: list[NumberFormat]
    """The formats for slopes, ``/S``."""

    origin: tuple[float, float]
    """The origin of the measurement coordinate system in default user
    space, ``/O``; ``(0.0, 0.0)`` when absent."""

    y_to_x: float | None
    """The factor that converts y units to x units when the two differ,
    ``/CYX``."""

class NumberFormat:
    """A number format (ISO 32000-1 12.9, Table 263): one unit of a
    measurement chain and how its value is shown."""

    unit: str
    """The unit label, ``/U``."""

    conversion: float
    """The factor that converts the previous unit in the chain to this
    one, ``/C``."""

    fraction: Literal["decimal", "fraction", "round", "truncate"]
    """How the fractional part is shown, ``/F``."""

    precision: int
    """The precision or denominator, ``/D``, as the fraction format reads
    it."""

    fixed_denominator: bool
    """Whether a fraction keeps the denominator as written instead of
    reducing it, ``/FD``."""

    thousands: str
    """The thousands separator, ``/RT``."""

    radix: str
    """The decimal point, ``/RD``."""

    prefix_spacing: str
    """The text between the label and the value when the label precedes,
    ``/PS``."""

    suffix_spacing: str
    """The text between the value and the label when the label follows,
    ``/SS``."""

    label: Literal["suffix", "prefix"]
    """Where the label goes, ``/O``."""

class SeparationInfo:
    """A page's separation dictionary (ISO 32000-1 14.11.4, Table 364):
    what a page that is one colour separation of a composite page prints,
    and the other pages of the same separation set; returned by
    ``Page.separation_info``."""

    pages: list[int | None]
    """The 0-based indices of the pages in the separation set, this page
    among them, in the order written; ``None`` for a reference that names
    no page of this document."""

    page_refs: list[tuple[int, int]]
    """The ``(num, gen)`` references of the pages in the separation set, as
    written."""

    device_colorant: str
    """The colorant this page prints, ``/DeviceColorant``."""

    color_space: object
    """The Separation or DeviceN colour space array whose tint transform
    approximates the colorant on a display, ``/ColorSpace``, as plain
    Python data; ``None`` without one."""

class FileSpec:
    """A file specification (ISO 32000-1 7.11.3, Table 44): the file an
    action or a file attachment annotation names, embedded or external;
    ``Document.file_spec_data`` decodes an embedded one."""

    name: str
    """The name to show: the Unicode file name, else the specification
    string decoded; empty when the specification gives none."""

    file: bytes | None
    """The file specification string as written, ``/F``, or the whole
    specification when it was a bare string."""

    unicode_file: str | None
    """The Unicode form of the specification, ``/UF``."""

    description: str | None
    """The description shown next to the file, ``/Desc``."""

    file_system: str | None
    """The file system that interprets the specification, ``URL`` being
    the one the standard defines."""

    url: str | None
    """The URL a ``URL`` specification names (ISO 32000-1 7.11.5);
    ``None`` for any other file system."""

    volatile: bool
    """Whether the file changes often enough that it must not be cached."""

    ref: tuple[int, int] | None
    """The embedded file stream's ``(num, gen)`` reference; ``None`` when
    the specification embeds no stream."""

class ContentItem:
    """One content item of a page placed in the structure tree (ISO
    32000-1 14.7.4): a marked-content sequence of the page's content
    stream, or an annotation the tree holds through an object reference
    (14.7.4.3); returned by ``Page.content_items`` in tree order."""

    kind: str
    """``"sequence"`` for a marked-content sequence, ``"object"`` for an
    annotation or another whole object."""

    mcid: int | None
    """A sequence's marked-content identifier, ``/MCID``; ``None`` for an
    object."""

    struct_parents: int | None
    """The ``/StructParents`` key of the content stream a sequence sits
    in; ``None`` for an object."""

    ref: tuple[int, int] | None
    """The ``(num, gen)`` reference of an object item, the annotation's
    dictionary (the same as ``Annotation.ref``); ``None`` for a
    sequence."""

    rank: int
    """The item's position in the tree's depth-first order among the
    page's content items, 0 first."""

    structure_type: str | None
    """The holding element's structure type as written, ``/S``."""

    mapped_type: str | None
    """``structure_type`` followed through the role map (14.7.3)."""

    standard_type: str | None
    """The standard structure type ``mapped_type`` names (14.8.4):
    ``"P"``, ``"Link"``, ``"Form"``, ``"Figure"`` and the rest; ``None``
    when it names none."""

    path: list[tuple[str, tuple[int, int]]]
    """The standard-typed elements enclosing the item, outermost first
    and the holding element last when it is standard, as
    ``(standard_type, (num, gen))`` pairs."""

    alt: str | None
    """The alternate description of the holding element or its nearest
    ancestor that has one, ``/Alt`` (14.9.3)."""

    lang: str | None
    """The language of the holding element or its nearest ancestor that
    declares one, ``/Lang`` (14.9.2)."""

    expansion: str | None
    """The expansion of the abbreviation the element's text is, ``/E``
    (14.9.5)."""

class AnnotationFlags:
    """The ``/F`` flag word of an annotation (ISO 32000-1 12.5.3, Table
    165), one boolean per flag."""

    value: int
    """The flag word as written, 0 when absent."""

    invisible: bool
    hidden: bool
    print: bool
    no_zoom: bool
    no_rotate: bool
    no_view: bool
    read_only: bool
    locked: bool
    toggle_no_view: bool
    locked_contents: bool

class Border:
    """An annotation's ``/Border`` array (ISO 32000-1 12.5.2, Table 164):
    the corner radii and width of the border, with its dash array."""

    horizontal_radius: float
    vertical_radius: float
    width: float
    dash: list[float] | None
    """The dash array in the graphics state's form; ``None`` for a solid
    border."""

class Markup:
    """The entries every markup annotation may carry (ISO 32000-1
    12.5.6.2, Table 170); ``Annotation.markup``."""

    title: str | None
    """The pop-up window's title, by convention the author, ``/T``."""

    popup: tuple[int, int] | None
    """The pop-up annotation's ``(num, gen)`` reference, ``/Popup``."""

    opacity: float
    """The constant opacity an appearance pdfboss builds is painted with,
    ``/CA``; 1 by default."""

    rich_contents: str | None
    """The rich text shown in the pop-up window, ``/RC``, decoded."""

    created: str | None
    """The creation date as an ISO 8601 string."""

    in_reply_to: tuple[int, int] | None
    """The ``(num, gen)`` reference of the annotation this one replies to,
    ``/IRT``."""

    subject: str | None
    """A short description of the subject, ``/Subj``."""

    reply_type: Literal["reply", "group"]
    """How this annotation relates to the one it replies to, ``/RT``."""

    intent: str | None
    """The intent that refines the subtype's behaviour, ``/IT``, as
    written."""

class WindowsLaunch:
    """The Windows launch parameters of a launch action (ISO 32000-1
    12.6.4.5, Table 204)."""

    file: bytes
    """The application or document, a plain Windows path."""

    directory: bytes | None
    """The default directory."""

    operation: str
    """``"open"`` (the default) or ``"print"``."""

    parameters: bytes | None
    """The parameter string passed to the application."""

class Target:
    """One step of the path an embedded go-to action follows to its target
    document (ISO 32000-1 12.6.4.4, Table 202)."""

    relationship: Literal["parent", "child"]
    """Which way this step goes, ``/R``."""

    name: bytes | None
    """The child's name in the embedded files name tree, ``/N``."""

    page: int | bytes | None
    """The page whose file attachment annotation holds the child, ``/P``:
    a 0-based page number, or the bytes of a named destination."""

    annotation: int | str | None
    """Which annotation of that page holds the child, ``/A``: its 0-based
    index in the page's annotations, or its name."""

    next: Target | None
    """The next step; ``None`` when this step's document is the target."""

class Action:
    """One action dictionary (ISO 32000-1 12.6.2, Table 193) with the
    actions its ``/Next`` entry chains after it. ``kind`` is the ``/S``
    name as written; the go-to family, launch, URI, named and JavaScript
    actions fill their own attributes, every other kind keeps its
    dictionary in ``entries``. No action is ever executed."""

    ref: tuple[int, int] | None
    """The ``(num, gen)`` reference of the action dictionary; ``None`` for
    a direct dictionary."""

    kind: str
    """``"GoTo"``, ``"GoToR"``, ``"GoToE"``, ``"Launch"``, ``"URI"``,
    ``"Named"``, ``"JavaScript"``, or any other ``/S`` name such as
    ``"SubmitForm"``."""

    destination: Destination | None
    """The explicit destination of a go-to action (ISO 32000-1 12.6.4.2);
    for a remote or embedded one (12.6.4.3, 12.6.4.4) its page is a
    number in the other document."""

    named_destination: bytes | None
    """The name or string a go-to action's ``/D`` gives; for a ``GoTo`` it
    is looked up into ``destination`` as well."""

    file: FileSpec | None
    """The file a remote go-to, embedded go-to or launch action names."""

    new_window: bool | None
    """Whether the destination opens in a new window; ``None`` when the
    action leaves it to the viewer."""

    target: Target | None
    """The path to an embedded go-to action's target document."""

    windows: WindowsLaunch | None
    """A launch action's Windows parameters (ISO 32000-1 12.6.4.5)."""

    uri: str | None
    """A URI action's URI (ISO 32000-1 12.6.4.7)."""

    is_map: bool
    """Whether a URI action appends the mouse position to its URI."""

    name: str | None
    """A named action's name (ISO 32000-1 12.6.4.11), such as
    ``"NextPage"``."""

    script: str | None
    """A JavaScript action's script (ISO 32000-1 12.6.4.16), decoded and
    never run."""

    entries: dict[str, object] | None
    """The whole dictionary of an action of any other kind, as plain
    Python data; ``None`` for the typed kinds."""

    next: list[Action]
    """The actions performed after this one, in order, each with its own
    chain."""

class TriggeredAction:
    """One entry of an additional-actions dictionary (ISO 32000-1 12.6.3):
    the trigger event and the action it fires."""

    trigger: Literal[
        "cursor-enter",
        "cursor-exit",
        "mouse-down",
        "mouse-up",
        "focus",
        "blur",
        "page-open",
        "page-close",
        "page-visible",
        "page-invisible",
        "keystroke",
        "format",
        "validate",
        "calculate",
        "open",
        "close",
        "will-close",
        "will-save",
        "did-save",
        "will-print",
        "did-print",
    ]
    """The event: the annotation triggers of Tables 194 and 196, then the
    page triggers of Table 195, then the document triggers of Table 197."""

    action: Action
    """The action the event fires."""

class Annotation:
    """One annotation of a page (ISO 32000-1 12.5.2, Table 164) with the
    entries of the subtypes pdfboss reads beyond the common ones; returned
    by ``Page.annotations``."""

    ref: tuple[int, int] | None
    """The ``(num, gen)`` reference of the annotation dictionary; ``None``
    for a direct dictionary in the page's ``/Annots``."""

    subtype: str
    """The annotation type as written, ``/Subtype``: ``"Link"``,
    ``"Text"``, ``"Widget"``, ``"Highlight"`` and the rest of Table 169."""

    rect: tuple[float, float, float, float] | None
    """The annotation rectangle ``(x0, y0, x1, y1)`` in default user
    space, normalized; ``None`` when missing or malformed."""

    contents: str | None
    """The annotation's text, or an alternate description, ``/Contents``."""

    page_ref: tuple[int, int] | None
    """The ``(num, gen)`` reference of the page the annotation belongs to,
    ``/P``."""

    name: str | None
    """The name unique among the page's annotations, ``/NM``."""

    modified: str | None
    """When the annotation last changed, ``/M``, as written."""

    modified_date: str | None
    """``/M`` as an ISO 8601 string when it parses as a date; ``None``
    when it is in another format."""

    flags: AnnotationFlags
    """The flag word (ISO 32000-1 12.5.3), one boolean per flag."""

    has_appearance: bool
    """Whether an appearance dictionary with a normal appearance is
    present, ``/AP /N``."""

    appearance_state: str | None
    """The appearance state that picks the appearance stream, ``/AS``."""

    border: Border | None
    """The border array as written; ``None`` when absent (the standard's
    default is a 1-point solid border) or malformed."""

    color: list[float] | None
    """The colour of the icon background, pop-up title bar or link border,
    ``/C``: 0 (transparent), 1, 3 or 4 components as written."""

    struct_parent: int | None
    """The key under which the structure tree's parent tree lists the
    annotation, ``/StructParent``."""

    optional_content: tuple[int, int] | None
    """The ``(num, gen)`` reference of the optional content group or
    membership dictionary that controls visibility, ``/OC``."""

    markup: Markup | None
    """The markup entries (ISO 32000-1 12.5.6.2); ``None`` for a subtype
    that is not a markup annotation (Link, Popup, Widget and the like)."""

    details: Caret | FreeText | Redaction | None
    """The entries of the subtype itself, for a caret (ISO 32000-1
    12.5.6.11), free text (12.5.6.6) or redaction (12.5.6.23) annotation;
    ``None`` for every other subtype."""

    state: str | None
    """The state a text annotation sets on the annotation it replies to
    (ISO 32000-1 12.5.6.3), or the state model's default; ``None`` when it
    sets none."""

    state_model: str | None
    """The state model, ``"Marked"`` or ``"Review"`` as written."""

    open: bool | None
    """Whether a text or pop-up annotation starts open, ``/Open``."""

    icon: str | None
    """The icon an annotation shows without an appearance stream, ``/Name``
    as written; text, file attachment and sound annotations name one."""

    parent: tuple[int, int] | None
    """The ``(num, gen)`` reference of the markup annotation a pop-up
    belongs to, ``/Parent``."""

    file: FileSpec | None
    """The file a file attachment annotation carries (ISO 32000-1
    12.5.6.15), ``/FS``; ``Document.file_spec_data`` decodes an embedded
    one."""

    destination: Destination | None
    """A link's ``/Dest`` (ISO 32000-1 12.5.6.5), explicit or looked up by
    name, with the page resolved to a 0-based index."""

    action: Action | None
    """The action performed when the annotation is activated, ``/A``, with
    its ``/Next`` chain."""

    additional_actions: list[TriggeredAction]
    """The actions the annotation's trigger events fire, ``/AA``, in the
    order of Tables 194 and 196."""

class Caret:
    """The entries of a caret annotation (ISO 32000-1 12.5.6.11, Table
    180), which marks where text was edited; ``Annotation.details``."""

    rectangle_differences: list[float] | None
    """How far the caret sits inside the annotation rectangle, ``/RD``:
    left, bottom, right and top distances."""

    symbol: Literal["none", "paragraph"]
    """``"paragraph"`` for a new paragraph, ``/Sy``."""

class FreeText:
    """The entries of a free text annotation (ISO 32000-1 12.5.6.6, Table
    174), text shown on the page itself; ``Annotation.details``."""

    default_appearance: bytes | None
    """The default appearance string, ``/DA``."""

    quadding: Literal["left", "centered", "right"]
    default_style: str | None
    """The default style string, a CSS fragment as written, ``/DS``."""

    callout: list[tuple[float, float]] | None
    """The callout line's points: start, optional knee, end, ``/CL``."""

    cloud_intensity: float | None
    """The intensity of a cloudy border, ``/BE``; ``None`` for a plain
    one."""

    rectangle_differences: list[float] | None
    """How far the text box sits inside the annotation rectangle, ``/RD``:
    left, bottom, right and top distances."""

    border_style: dict[str, object] | None
    """The border style dictionary as plain Python data, ``/BS``."""

    line_ending: str
    """The callout's line ending as written, ``/LE``; ``"None"`` when
    absent."""

class Redaction:
    """The entries of a redaction annotation (ISO 32000-1 12.5.6.23, Table
    192): content marked for removal, which reading neither removes nor
    hides; ``Annotation.details``."""

    quad_points: list[list[tuple[float, float]]] | None
    """The regions to remove, four points each in file order; ``None`` when
    the annotation rectangle is the region."""

    interior_color: list[float] | None
    """The colour components the region is filled with afterwards,
    ``/IC``."""

    overlay_appearance: tuple[int, int] | None
    """The form drawn over the region as a ``(num, gen)`` reference,
    ``/RO``."""

    overlay_text: str | None
    repeat: bool
    """Whether the overlay text repeats to fill the region."""

    default_appearance: bytes | None
    quadding: Literal["left", "centered", "right"]

class Collection:
    """How the catalog presents the embedded files (ISO 32000-1 12.3.5,
    Table 155); returned by ``Document.collection``."""

    view: Literal["details", "tiles", "hidden"]
    initial_file: bytes | None
    """The name tree key of the file shown first, ``/D``; ``None`` for the
    containing document."""

    schema: dict[str, CollectionField]
    """The columns by field key."""

    sort: list[tuple[str, bool]]
    """The sort keys in priority order, as ``(field, ascending)`` pairs."""

    items: dict[bytes, dict[str, CollectionSubitem]]
    """The values each file carries, by name tree key and field key. A file
    without any is left out; ``Document.embedded_files`` lists all."""

class CollectionField:
    """One column of a collection (ISO 32000-1 12.3.5, Table 157)."""

    subtype: str
    """What the column shows, as written: ``"S"``, ``"D"`` or ``"N"`` for a
    text, date or number of the file's item, ``"F"``, ``"Desc"``,
    ``"ModDate"``, ``"CreationDate"`` or ``"Size"`` for the file's own
    data."""

    name: str
    """The column title."""

    order: int | None
    visible: bool
    editable: bool

class CollectionSubitem:
    """One value a file carries for a collection column (ISO 32000-1
    7.11.6)."""

    value: str | int | float | None
    """The value, a date as an ISO 8601 string; ``None`` when only a prefix
    is given."""

    prefix: str | None
    """Text shown before the value and ignored when sorting."""

class NamedPage:
    """A page the catalog names for use in forms (ISO 32000-1 12.7.6);
    returned by ``Document.named_pages``."""

    name: bytes
    ref: tuple[int, int]
    kind: Literal["visible", "template"]
    """``"visible"`` for a page of the document, ``"template"`` for an
    invisible one outside the page tree."""

    page: int | None
    """The 0-based index of a visible page; ``None`` for a template."""

class XfaPacket:
    """One stream of the form's XFA resource (ISO 32000-1 12.7.8);
    ``Document.xfa_packet_data`` decodes it."""

    name: str | None
    """The packet's name, such as ``"template"``; ``None`` when a single
    stream holds the whole resource."""

    ref: tuple[int, int]

class PermissionReferences:
    """What the catalog's permission handlers declare (ISO 32000-1
    12.8.4), neither verified nor enforced."""

    doc_mdp: list[SignatureReference]
    usage_rights: list[SignatureReference]

class SignatureReference:
    """One entry of a signature's ``/Reference`` array (ISO 32000-1 12.8.1,
    Table 253)."""

    transform_method: str
    """``"DocMDP"``, ``"UR"`` (often written ``"UR3"``), ``"FieldMDP"`` or
    an undefined name, as written."""

    transform_params: DocMdpParams | UsageRights | FieldMdpParams | None
    """The transform's parameters; ``None`` for another method or
    unreadable ones."""

    data: tuple[int, int] | None
    digest_method: str

class DocMdpParams:
    """The changes a certifying signature declares it allows (ISO 32000-1
    12.8.2.2, Table 254)."""

    permission: int
    """1 for no changes, 2 for filling forms and signing, 3 for annotating
    as well."""

    version: str

class FieldMdpParams:
    """The form fields a signature declares it covers (ISO 32000-1
    12.8.2.4, Table 256)."""

    action: Literal["all", "include", "exclude"]
    fields: list[str]
    version: str

class UsageRights:
    """The rights a usage rights signature lists, as written (ISO 32000-1
    12.8.2.3, Table 255)."""

    version: str
    restrict_permissions: bool
    """Whether permissions the signature does not grant are withheld,
    ``/P``."""

    message: str | None
    document: list[str]
    annotations: list[str]
    form: list[str]
    signature: list[str]
    embedded_files: list[str]

class UserProperty:
    """One user property of a structure element (ISO 32000-1 14.7.5.4,
    Table 328)."""

    name: str
    value: object
    formatted: str | None
    hidden: bool

class PrintField:
    """The attributes of a form field printed as page content (ISO 32000-1
    14.8.5.6, Table 348)."""

    role: Literal["radio-button", "check-box", "push-button", "text-value"] | None
    checked: Literal["on", "off", "neutral"]
    description: str | None

class TableCell:
    """The table attributes of a header or data cell (ISO 32000-1
    14.8.5.7, Table 349)."""

    row_span: int
    col_span: int
    headers: list[bytes]
    """The element identifiers of the cell's headers."""

    scope: Literal["row", "column", "both"] | None
    """The cells a header cell applies to; ``None`` when not given and for
    a data cell."""

class AsyncDocument:
    """A PDF document opened for async I/O.

    Constructors and data-fetching methods are coroutines driven by one
    global multi-thread tokio runtime; ``page_count``/``version`` and page
    access are sync (properties/plain calls, mirroring ``Document``)
    because the open flow already parsed the xref chain and page tree.
    The whole file is never read eagerly — file and HTTP backends fetch
    only the byte ranges they need.
    """

    @staticmethod
    async def open(path: str | os.PathLike, *, password: str = "") -> "AsyncDocument":
        """Opens a PDF file for async access. The whole file is never read
        eagerly. ``password`` opens an encrypted file, as either the user
        or the owner password."""

    @staticmethod
    async def open_url(
        url: str, *, password: str = "", headers: dict[str, str] | None = None
    ) -> "AsyncDocument":
        """Opens a PDF over HTTP using range requests; the whole file is
        never downloaded. The server must honor ``Range`` (a server that
        ignores it raises ``PdfError`` with an ``"http:"`` message).
        ``password`` opens an encrypted file, as either the user or the
        owner password. ``headers`` go out on every request, the ``HEAD``
        that learns the length included, so a URL behind an
        ``Authorization`` header or a custom token opens like any other;
        a name or value HTTP does not allow raises ``ValueError``."""

    @staticmethod
    async def from_bytes(data: bytes, *, password: str = "") -> "AsyncDocument":
        """Loads a PDF from bytes already in memory. ``password`` opens an
        encrypted file, as either the user or the owner password."""

    @property
    def page_count(self) -> int:
        """Number of pages in the document. A property, exactly like the
        sync ``Document.page_count``: the open flow already parsed the
        page tree, so nothing here awaits."""

    @property
    def version(self) -> str:
        """PDF version from the file header, e.g. ``"1.7"``. A property,
        like the sync ``Document.version``."""

    def __len__(self) -> int:
        """Number of pages, so ``len(doc)`` mirrors ``doc.page_count``."""

    def __getitem__(self, index: int) -> "AsyncPage":
        """The page at ``index`` (0-based; negative indexes count from the
        end). Raises ``IndexError`` when out of range."""

    def page(self, index: int) -> "AsyncPage":
        """The page at 0-based ``index``, a method form of subscription
        (``doc[i]``). Synchronous, since the page tree and its inherited
        attributes were resolved at open. Negative indexes are NOT
        accepted here; use subscription, ``doc[-1]``, for those."""

    async def extract_text(
        self, *, reading_order: str = "content", invisible_text: bool = False
    ) -> str:
        """Extracts text from all pages, joined by form feed (``"\\f"``) —
        the async twin of ``Document.extract_text``. Per-page lenient: a
        page whose content will not read contributes an empty string, and
        an error means the document itself could not be read."""

    async def extract_markdown(
        self, *, reading_order: str = "content", invisible_text: bool = False
    ) -> str:
        """Whole-document markdown — the async twin of
        ``Document.extract_markdown``: headings, lists and tables inferred
        from layout, heading sizes judged across the document."""

    async def layout(
        self,
        pages: list[int] | None = None,
        *,
        reading_order: str = "content",
        invisible_text: bool = False,
        line_overlap: float = 0.5,
        redraw_tolerance: float = 0.1,
        paragraph_gap: float = 1.8,
        paragraph_pitch: Literal["median", "lower_half_median"] = "median",
        min_pitch_steps: int = 4,
        flow_step_up: float = 2.0,
        flow_line_up: float = 1.0,
        flow_step_aside: float = 2.0,
        heading_min_delta: float = 1.0,
        heading_max_chars: int = 120,
        bold_heading_max_chars: int = 72,
        heading_merge_step: float = 1.8,
        list_min_lines: int = 2,
        list_continuation_indent: float = 0.5,
        page_title_min_gap: float = 1.5,
        header_footer_min_pages: int = 3,
    ) -> list[list[LayoutBlock]]:
        """The document's layout blocks per page — the async twin of
        ``Document.layout``, same arguments."""

    async def render_pages(
        self,
        pages: list[int] | None = None,
        scale: float = 1.0,
        fonts: str | None = None,
        font_dir: str | None = None,
        compression: str = "default",
        format: str = "png",
        quality: int = 90,
    ) -> list[bytes]:
        """Renders every page (or the 0-based ``pages`` given, in the order
        given) to image bytes — the async twin of ``Document.render_pages``,
        fanned out across the cores as tokio tasks so the asyncio loop
        stays free. Works over any source, including ``open_url``."""

    async def metadata(self) -> dict[str, str]:
        """Document metadata; only keys present in the file are included.
        Same keys as ``Document.metadata``. A coroutine, unlike the sync
        property: the info dictionary is fetched on demand."""

    async def language(self) -> str | None:
        """The language the catalog declares for the document's text (ISO
        32000-1 14.9.2); the async twin of ``Document.language``."""

    async def get_object(self, num: int, gen: int = 0) -> object:
        """Fetches and parses the indirect object ``num gen``, returning
        its value converted to plain Python data (the same conversion as
        ``Element.value``)."""

    def elements(
        self,
        *,
        physical: bool = True,
        logical: bool = True,
        pages: list[int] | None = None,
        content_ops: bool = False,
    ) -> AsyncIterator[Element]:
        """Streams the document's elements; use with ``async for``. Same
        ordering and salvage semantics as ``Document.elements``.
        """

    def spans(
        self, pages: list[int] | None = None, *, reading_order: str = "content"
    ) -> AsyncIterator[Span]:
        """Streams the document's styled text spans page by page — the
        async twin of ``Document.spans``, over range-fetching reads; use
        with ``async for``."""

    async def interactive_form(self) -> InteractiveForm | None:
        """The interactive form dictionary, the async twin of
        ``Document.interactive_form``."""

    async def form_fields(self) -> list[FormField]:
        """Every field of the interactive form, the async twin of
        ``Document.form_fields``."""

    async def outline(self) -> list[OutlineItem]:
        """The outline, the async twin of ``Document.outline``."""

    async def named_destinations(self) -> dict[str, Destination]:
        """The named destinations, the async twin of
        ``Document.named_destinations``."""

    async def page_labels(self) -> list[PageLabel] | None:
        """The page-numbering ranges, the async twin of
        ``Document.page_labels``."""

    async def page_label(self, index: int) -> str | None:
        """The label of the page at 0-based ``index``, the async twin of
        ``Document.page_label``."""

    async def embedded_files(self) -> list[EmbeddedFile]:
        """The embedded files, the async twin of
        ``Document.embedded_files``."""

    async def embedded_file_data(self, file: EmbeddedFile) -> bytes:
        """The decoded bytes of an embedded file, the async twin of
        ``Document.embedded_file_data``."""

    async def file_spec_data(self, spec: FileSpec) -> bytes:
        """The decoded bytes of the stream a file specification embeds,
        the async twin of ``Document.file_spec_data``."""

    async def additional_actions(self) -> list[TriggeredAction]:
        """The document's additional actions, the async twin of
        ``Document.additional_actions``."""

    async def viewer_preferences(self) -> ViewerPreferences | None:
        """The viewer preferences, the async twin of
        ``Document.viewer_preferences``."""

    async def extensions(self) -> list[DeveloperExtension]:
        """The developer extensions, the async twin of
        ``Document.extensions``."""

    def linearization(self) -> Linearization | None:
        """The linearization parameter dictionary, as
        ``Document.linearization``; plain, not a coroutine: the file head
        was read at open."""

    def is_linearized(self) -> bool:
        """Whether the file is linearized, as ``Document.is_linearized``;
        plain, not a coroutine."""

    async def output_intents(self) -> list[OutputIntent]:
        """The output intents, the async twin of
        ``Document.output_intents``."""

    async def optional_content_groups(self, event: str | None = "view") -> list[OptionalContentGroup]:
        """The optional content groups with their state under ``event``,
        the async twin of ``Document.optional_content_groups``."""

    async def piece_info(self) -> list[PagePiece]:
        """The catalog's page-piece data, the async twin of
        ``Document.piece_info``."""

    async def articles(self) -> list[ArticleThread]:
        """The article threads, the async twin of ``Document.articles``."""

    async def permission_handlers(self) -> PermissionHandlers | None:
        """The permission handlers, the async twin of
        ``Document.permission_handlers``."""

    async def effective_version(self) -> str:
        """The async twin of ``Document.effective_version``."""

    async def trapped(self) -> Literal["true", "false", "unknown"]:
        """The async twin of ``Document.trapped``."""

    async def xmp_metadata(self) -> bytes | None:
        """The async twin of ``Document.xmp_metadata``."""

    async def named_pages(self) -> list[NamedPage]:
        """The async twin of ``Document.named_pages``."""

    async def collection(self) -> Collection | None:
        """The async twin of ``Document.collection``."""

    async def xfa_packets(self) -> list[XfaPacket]:
        """The async twin of ``Document.xfa_packets``."""

    async def xfa_packet_data(self, packet: XfaPacket) -> bytes:
        """The async twin of ``Document.xfa_packet_data``."""

    async def permission_references(self) -> PermissionReferences | None:
        """The async twin of ``Document.permission_references``."""

    async def signature_references(self, field: FormField) -> list[SignatureReference]:
        """The async twin of ``Document.signature_references``."""

    async def requirements(self) -> list[Requirement]:
        """The requirements, the async twin of ``Document.requirements``."""

    async def legal_attestation(self) -> LegalAttestation | None:
        """The legal attestation, the async twin of
        ``Document.legal_attestation``."""

class AsyncPage:
    """A single page of an async document.

    Attributes are synchronous — the page tree and its inherited
    attributes were resolved at open — while ``extract_text`` and the
    render methods are coroutines driving the same shared implementations
    the sync ``Page`` drives, over range-fetching reads.
    """

    @property
    def number(self) -> int:
        """0-based page index."""

    @property
    def width(self) -> float:
        """Page width in points (after rotation)."""

    @property
    def height(self) -> float:
        """Page height in points (after rotation)."""

    @property
    def rotation(self) -> int:
        """Page rotation in degrees: 0, 90, 180 or 270."""

    @property
    def media_box(self) -> tuple[float, float, float, float]:
        """The media box ``(x0, y0, x1, y1)`` in unrotated PDF user space
        — ``width``/``height`` swap under ``rotation``, the boxes never do.
        US Letter ``(0, 0, 612, 792)`` when the file declares none."""

    @property
    def crop_box(self) -> tuple[float, float, float, float]:
        """The crop box, clipped to the media box; defaults to the media
        box."""

    @property
    def bleed_box(self) -> tuple[float, float, float, float]:
        """The bleed box, clipped to the media box; defaults to the crop
        box."""

    @property
    def trim_box(self) -> tuple[float, float, float, float]:
        """The trim box, clipped to the media box; defaults to the crop
        box."""

    @property
    def art_box(self) -> tuple[float, float, float, float]:
        """The art box, clipped to the media box; defaults to the crop
        box."""

    async def extract_text(
        self, *, reading_order: str = "content", invisible_text: bool = False
    ) -> str:
        """Extracts the page's text — the async twin of
        ``Page.extract_text``."""

    async def extract_markdown(
        self, *, reading_order: str = "content", invisible_text: bool = False
    ) -> str:
        """Page markdown, ranking heading sizes against that page alone —
        the async twin of ``Page.extract_markdown``.
        ``AsyncDocument.extract_markdown`` is the better answer whenever
        the whole document is at hand."""

    async def layout(
        self,
        *,
        reading_order: str = "content",
        invisible_text: bool = False,
        line_overlap: float = 0.5,
        redraw_tolerance: float = 0.1,
        paragraph_gap: float = 1.8,
        paragraph_pitch: Literal["median", "lower_half_median"] = "median",
        min_pitch_steps: int = 4,
        flow_step_up: float = 2.0,
        flow_line_up: float = 1.0,
        flow_step_aside: float = 2.0,
        heading_min_delta: float = 1.0,
        heading_max_chars: int = 120,
        bold_heading_max_chars: int = 72,
        heading_merge_step: float = 1.8,
        list_min_lines: int = 2,
        list_continuation_indent: float = 0.5,
        page_title_min_gap: float = 1.5,
        header_footer_min_pages: int = 3,
    ) -> list[LayoutBlock]:
        """The page's layout blocks — the async twin of ``Page.layout``,
        same arguments."""

    async def spans(self, *, reading_order: str = "content") -> list[Span]:
        """The page's styled text spans — the async twin of
        ``Page.spans``."""

    async def images(self) -> list[PlacedImage]:
        """Every image the page draws, where it draws it — the async
        twin of ``Page.images``."""

    async def render(
        self,
        scale: float = 1.0,
        fonts: str | None = None,
        font_dir: str | None = None,
        compression: str = "default",
        format: str = "png",
        quality: int = 90,
    ) -> bytes:
        """Renders the page at ``scale`` and resolves to image bytes — the
        async twin of ``Page.render``, with the same arguments and the
        same leniency."""

    async def render_reporting(
        self,
        scale: float = 1.0,
        fonts: str | None = None,
        font_dir: str | None = None,
        compression: str = "default",
        format: str = "png",
        quality: int = 90,
    ) -> tuple[bytes, list[str]]:
        """Renders the page like ``render``, resolving to
        ``(image, warnings)`` — the async twin of ``Page.render_reporting``,
        with the same warning semantics."""

    async def extract_images(self, compression: str = "default") -> list[PageImage]:
        """Every image the page draws, as PNG-encoded ``PageImage``
        entries — the async twin of ``Page.extract_images``, with the
        same drawing-order, native-size and leniency semantics."""

    async def piece_info(self) -> list[PagePiece]:
        """The page's page-piece data, the async twin of
        ``Page.piece_info``."""

    async def thumbnail(self) -> Thumbnail | None:
        """The thumbnail as written, the async twin of ``Page.thumbnail``."""

    async def thumbnail_image(self, compression: str = "default") -> PageImage | None:
        """The decoded thumbnail, the async twin of
        ``Page.thumbnail_image``."""

    async def beads(self) -> list[tuple[int, int]]:
        """The beads on the page, the async twin of ``Page.beads``."""

    async def presentation(self) -> Presentation | None:
        """The presentation entries, the async twin of
        ``Page.presentation``."""

    async def viewports(self) -> list[Viewport]:
        """The measurement viewports, the async twin of ``Page.viewports``."""

    async def separation_info(self) -> SeparationInfo | None:
        """The separation dictionary, the async twin of
        ``Page.separation_info``."""

    async def annotations(self) -> list[Annotation]:
        """The annotations, the async twin of ``Page.annotations``."""

    async def additional_actions(self) -> list[TriggeredAction]:
        """The page's additional actions, the async twin of
        ``Page.additional_actions``."""

    async def user_unit(self) -> float:
        """The async twin of ``Page.user_unit``."""

    async def tab_order(self) -> Literal["row", "column", "structure"] | None:
        """The async twin of ``Page.tab_order``."""

    async def xmp_metadata(self) -> bytes | None:
        """The async twin of ``Page.xmp_metadata``."""

    async def user_properties(self, item: ContentItem, element: tuple[int, int]) -> list[UserProperty]:
        """The async twin of ``Page.user_properties``."""

    async def print_field(self, item: ContentItem, element: tuple[int, int]) -> PrintField | None:
        """The async twin of ``Page.print_field``."""

    async def table_cell(self, item: ContentItem, element: tuple[int, int]) -> TableCell | None:
        """The async twin of ``Page.table_cell``."""

    async def table_summary(self, item: ContentItem, element: tuple[int, int]) -> str | None:
        """The async twin of ``Page.table_summary``."""

    async def content_items(self) -> list[ContentItem]:
        """The page's content items in structure-tree order, the async
        twin of ``Page.content_items``."""

def md_to_pdf(
    markdown: str,
    theme: str | None = None,
    size: str = "a4",
    landscape: bool = False,
    base_dir: str | None = None,
) -> bytes:
    """Composes CommonMark+GFM ``markdown`` into a themed PDF and returns
    the file bytes. ``theme`` is CSS source text, not a path; omitted, the
    built-in default theme applies. ``size`` names a page size
    case-insensitively: ``"a3"``, ``"a4"``, ``"a5"``, ``"letter"`` or
    ``"legal"``, raising ``PdfError`` for anything else. ``base_dir``
    anchors relative image paths and defaults to the current directory.

    Deterministic: the same arguments always produce the same bytes.

    Unencodable characters and skipped raw HTML fragments are replaced
    and reported through a single ``UserWarning`` naming what changed; a
    clean document warns about nothing.
    """

class write:
    """Type stubs for ``pdfboss._pdfboss.write``: composing new PDFs from
    frozen pyclasses accumulated with ``|`` and lowered once at
    ``Pdf.save``/``Pdf.to_bytes`` time.

    Declared as a nested namespace class rather than a stub-package file
    (``_pdfboss/write.pyi``) because pyo3 registers ``write`` as one
    ``PyModule`` object, not a real subpackage on disk, and this single
    ``_pdfboss.pyi`` file is the existing stub layout. Every name below is
    actually an attribute of the real ``pdfboss._pdfboss.write`` module at
    runtime, not of this class; cross-references below are written as
    ``"write.Name"`` rather than a bare name, since a bare nested-class
    name would resolve against this file's top-level (read-side) names —
    ``Page`` above is a different class from ``write.Page`` below.
    """

    @staticmethod
    def merge(inputs: list[bytes | tuple[bytes, list[int]]]) -> bytes:
        """Assembles ``inputs`` into one fresh document: each item is
        either raw bytes (every page) or a ``(bytes, list[int])`` tuple
        selecting specific 0-based pages, gathered in argument order
        under a fresh page tree. An input that cannot be opened at all
        (encrypted with no working password) raises ``PdfError``; one
        that opens under its password, including the empty user
        password, copies across as plain, unencrypted bytes."""

    @staticmethod
    def split(data: bytes | bytearray | memoryview, every: int) -> list[bytes]:
        """Cuts ``data`` into consecutive parts of ``every`` pages each,
        the last part carrying whatever remains. ``every`` below 1 raises
        ``ValueError``. A ``data`` that cannot
        be opened at all (encrypted with no working password) raises
        ``PdfError``; one that opens under its password, including the
        empty user password, copies across as plain, unencrypted
        bytes."""

    class PartBuilder:
        """Builds the parts behind ``pdfboss.write.SplitIterator`` one at
        a time; use ``pdfboss.write.split_parts`` or ``split_stream``
        instead of this class. The input arrives through ``push`` and is
        parsed on the first build. A built part waits in a slot until
        ``take`` hands it out. ``every`` below 1 raises ``ValueError``
        here."""

        def __init__(self, every: int, *, password: str = "") -> None: ...
        def push(self, chunk: bytes | bytearray | memoryview) -> None:
            """Appends ``chunk`` to the input; ``RuntimeError`` once the
            first part has been built."""
        def next_part(self) -> bytes | None:
            """Builds the next part and hands it out; ``None`` once every
            part is out."""
        def build(self) -> Awaitable[None]:
            """Builds the next part into the slot on a worker thread,
            unless one is already waiting there."""
        def take(self) -> bytes | None:
            """Hands out the part waiting in the slot; ``None`` once every
            part is out."""

    @staticmethod
    def rotate(
        data: bytes, by: int, pages: list[int] | None = None, rewrite: bool = False
    ) -> bytes:
        """Rotates ``pages`` (0-based; every page when omitted) of
        ``data`` by ``by`` degrees clockwise, restricted to 90, 180 or
        270, else ``ValueError``. Appends an incremental update by
        default; ``rewrite=True`` writes the whole file fresh instead.
        Either mode refuses a page inlined directly into ``/Kids`` with
        no object of its own: pdfboss does not yet restructure such a
        page to rotate it. By default (``rewrite=False``) any encrypted
        ``data`` raises ``PdfError``, whether or not it opens; with
        ``rewrite=True`` only a ``data`` that cannot be opened at all
        raises ``PdfError``. A ``data`` that opens under its password,
        including the empty user password, copies across as plain,
        unencrypted bytes instead."""

    @staticmethod
    def rewrite(data: bytes) -> bytes:
        """Rewrites ``data`` fresh: recompressed, object streams per the
        default options, unreachable objects and earlier update sections
        left behind. A ``data`` that cannot be opened at all (encrypted
        with no working password) raises ``PdfError``; one that opens
        under its password, including the empty user password, copies
        across as plain, unencrypted bytes. An owner-password-only
        file loses its ``/P`` restrictions this way, since the fresh
        output carries no encryption at all."""

    @staticmethod
    def encrypt(
        data: bytes,
        *,
        user_password: str = "",
        owner_password: str = "",
        allow: list[str] | None = None,
    ) -> bytes:
        """AES-256 protects ``data`` under ``user_password`` and/or
        ``owner_password`` (ISO 32000-2 7.6.4.3) and returns the fresh
        encrypted file, restricted by ``allow``: ``"print"``, ``"modify"``,
        ``"copy"``, ``"annotate"``, ``"fill-forms"``, ``"accessibility"``,
        ``"assemble"`` or ``"print-hires"`` (every permission when omitted).
        Raises ``ValueError`` for an unknown ``allow`` value, naming it, or
        when both ``user_password`` and ``owner_password`` are empty."""

    @staticmethod
    def decrypt(data: bytes, *, password: str = "") -> bytes:
        """Removes AES-256 protection from ``data``, opened under
        ``password`` (user or owner password), and returns the fresh plain
        file. A wrong or missing password raises ``PdfError``."""

    @staticmethod
    def watermark(
        data: bytes, overlay: bytes, *, rewrite: bool = False, under: bool = False
    ) -> bytes:
        """Draws the first page of ``overlay`` over every page of ``data``
        and returns the watermarked file. By default that is ``data``'s
        bytes followed by an incremental update, so the original is
        untouched and the result grows by the overlay page's size; with
        ``rewrite=True`` the whole file is written afresh with compression
        and object streams, dropping unreachable objects, which usually
        comes out smaller than ``data``. With ``under=True`` the overlay is
        drawn beneath each page's own content instead of on top of it. By
        default (``rewrite=False``) an encrypted ``data`` or ``overlay``
        raises ``PdfError``, whether or not it opens; with ``rewrite=True``
        only a ``data`` or ``overlay`` that cannot be opened at all raises
        ``PdfError``. One that opens under its password, including the
        empty user password, copies across as plain, unencrypted bytes
        instead."""

    class Standard14:
        """One of the fourteen standard fonts every PDF consumer
        provides."""

        HELVETICA: "write.Standard14"
        HELVETICA_BOLD: "write.Standard14"
        HELVETICA_OBLIQUE: "write.Standard14"
        HELVETICA_BOLD_OBLIQUE: "write.Standard14"
        TIMES_ROMAN: "write.Standard14"
        TIMES_BOLD: "write.Standard14"
        TIMES_ITALIC: "write.Standard14"
        TIMES_BOLD_ITALIC: "write.Standard14"
        COURIER: "write.Standard14"
        COURIER_BOLD: "write.Standard14"
        COURIER_OBLIQUE: "write.Standard14"
        COURIER_BOLD_OBLIQUE: "write.Standard14"
        SYMBOL: "write.Standard14"
        ZAPF_DINGBATS: "write.Standard14"

    class Draw(Protocol):
        """The draw protocol: any object exposing a callable
        ``draw(canvas)`` method composes onto a ``Page`` like ``Text`` or
        ``Image``, painting through the canvas handed to it. The return
        value is ignored, so any return type satisfies this protocol."""

        def draw(self, canvas: "write.Canvas") -> object:
            """Paints onto ``canvas``, in the page's content order."""

    class Text:
        """One line of text at a fixed baseline origin."""

        def __init__(
            self,
            value: str,
            at: tuple[float, float],
            font: "write.Standard14" = ...,
            size: float = 12.0,
            color: tuple[float, float, float] | None = None,
        ) -> None:
            """``font`` defaults to ``Standard14.HELVETICA``. ``color`` is
            an ``(r, g, b)`` tuple in ``[0, 1]``, defaulting to black."""

    class Image:
        """A raster image placed at a point."""

        def __init__(
            self,
            data: str | bytes,
            at: tuple[float, float],
            width: float | None = None,
            height: float | None = None,
        ) -> None:
            """``data`` is a filesystem path or raw image bytes; either
            source is read and decoded at ``save``/``to_bytes`` time.
            Raises ``TypeError`` for any other type. ``width``/``height``
            default to the image's native size in points."""

    class Link:
        """A clickable rectangle, lowered into a link annotation on the
        page."""

        def __init__(
            self,
            rect: tuple[float, float, float, float],
            url: str | None = None,
            page: int | None = None,
        ) -> None:
            """Exactly one of ``url`` or ``page`` must be given; passing
            neither or both raises ``TypeError``."""

    class Paragraph:
        """A block of text wrapped, aligned, and (for
        ``align="justify"``) stretched to fill a rectangle."""

        def __init__(
            self,
            text: str,
            rect: tuple[float, float, float, float],
            font: "write.Standard14" = ...,
            size: float = 11.0,
            leading: float | None = None,
            align: Literal["left", "center", "right", "justify"] = "left",
            color: tuple[float, float, float] | None = None,
        ) -> None:
            """``leading`` defaults to a size-derived line height. Raises
            ``TypeError`` for an unknown ``align``, and ``PdfError`` at
            lowering time if the wrapped text overflows ``rect``.
            ``color`` is an ``(r, g, b)`` tuple in ``[0, 1]``, defaulting
            to black."""

    class Metadata:
        """Document information written to the ``/Info`` dictionary. Dates
        are deferred: the write surface stays clock-free."""

        def __init__(
            self,
            title: str | None = None,
            author: str | None = None,
            subject: str | None = None,
            keywords: str | None = None,
            creator: str | None = None,
            producer: str | None = None,
        ) -> None: ...

    class Bookmark:
        """One outline entry: a title, the page it jumps to, and nested
        children, composed by nesting ``Bookmark`` instances rather than
        ``|``."""

        def __init__(
            self,
            title: str,
            page: int,
            *,
            children: Sequence["write.Bookmark"] = (),
        ) -> None: ...

    class Outline:
        """A document's bookmark panel: an ordered forest of ``Bookmark``
        nodes. A singleton ``Pdf`` slot."""

        def __init__(self, *bookmarks: "write.Bookmark") -> None: ...

    class Attachment:
        """A document-level attachment, embedded via the catalog's
        embedded-files name tree. Carries no dates: the write surface
        stays clock-free."""

        def __init__(
            self,
            name: str,
            data: bytes,
            mime: str | None = None,
            description: str | None = None,
        ) -> None: ...

    class PageLabel:
        """One page-numbering range, taking effect from ``first_page``
        until the next range or the document's end. A singleton-free
        sequence: a ``Pdf`` may carry any number of these."""

        def __init__(
            self,
            first_page: int,
            style: Literal[
                "decimal",
                "roman-upper",
                "roman-lower",
                "letters-upper",
                "letters-lower",
            ]
            | None = None,
            prefix: str | None = None,
            start_at: int = 1,
        ) -> None:
            """Raises ``TypeError`` for an unknown ``style``."""

    class Update:
        """A metadata edit staged over an existing document, serialized
        as an incremental update: the base document's own bytes are
        never rewritten, only appended to.

        Construction only captures a shareable seed of ``doc``; an
        encrypted base is not refused here, only at
        ``save``/``to_bytes`` time, raising ``PdfError``.
        """

        def __init__(self, doc: Document) -> None: ...

        def set_metadata(
            self,
            title: str | None = None,
            author: str | None = None,
            subject: str | None = None,
            keywords: str | None = None,
            creator: str | None = None,
            producer: str | None = None,
        ) -> None:
            """Merges the given fields into the metadata staged for the
            next ``save``/``to_bytes`` call. A field left
            ``None`` keeps whatever an earlier call on this ``Update``
            staged; calling ``set_metadata`` more than once merges
            fields across calls, the latest non-``None`` value winning
            per field."""

        def save(self, path: str | os.PathLike[str]) -> None:
            """Writes the base document's bytes, then an incremental
            update section carrying the staged metadata, to a new file
            at ``path``. Raises ``PdfError`` for an encrypted base, or
            one missing ``/Root`` or a ``startxref`` to chain the
            update against."""

        def to_bytes(self) -> bytes:
            """Like ``save``, but returns the full new file
            bytes instead of writing them to a path. May be called more
            than once."""

    class Viewer:
        """Viewer preferences written to the catalog: initial layout,
        navigation mode, and the page opened at document start. A
        singleton ``Pdf`` slot."""

        def __init__(
            self,
            layout: Literal[
                "single-page",
                "one-column",
                "two-column-left",
                "two-column-right",
                "two-page-left",
                "two-page-right",
            ]
            | None = None,
            mode: Literal["use-none", "use-outlines", "use-thumbs", "full-screen"] | None = None,
            open_to: int | None = None,
        ) -> None:
            """Raises ``TypeError`` for an unknown ``layout`` or ``mode``."""

    class Canvas:
        """The imperative painting surface handed to a draw object's
        ``draw`` method: the page's in-progress canvas, moved in for the
        call's duration and moved back out afterward. Has no public
        constructor — only ``Page``'s draw protocol hands one out. Every
        method raises ``PdfError`` once the canvas has been taken back
        after ``draw`` returns; it must not outlive that call."""

        def text(
            self,
            value: str,
            at: tuple[float, float],
            font: "write.Standard14" = ...,
            size: float = 12.0,
        ) -> None:
            """Shows one line of text with its baseline origin at
            ``at``."""

        def line(
            self, x1: float, y1: float, x2: float, y2: float, width: float = 1.0
        ) -> None:
            """Strokes a straight line from ``(x1, y1)`` to ``(x2, y2)`` at
            ``width``."""

        def rect(self, x: float, y: float, w: float, h: float) -> None:
            """Appends a rectangle subpath."""

        def move_to(self, x: float, y: float) -> None:
            """Begins a new subpath at ``(x, y)``."""

        def line_to(self, x: float, y: float) -> None:
            """Straight segment to ``(x, y)``."""

        def curve_to(
            self, x1: float, y1: float, x2: float, y2: float, x3: float, y3: float
        ) -> None:
            """Cubic Bezier with two control points."""

        def close(self) -> None:
            """Closes the current subpath."""

        def stroke(self) -> None:
            """Strokes the current path."""

        def fill(self) -> None:
            """Fills the current path, nonzero winding."""

        def set_fill(self, rgb: tuple[float, float, float]) -> None:
            """Sets the fill color from an ``(r, g, b)`` tuple."""

        def set_stroke(self, rgb: tuple[float, float, float]) -> None:
            """Sets the stroke color from an ``(r, g, b)`` tuple."""

        def set_line_width(self, width: float) -> None:
            """Sets the stroke line width."""

    class Page:
        """One page: its size and the content composed onto it with
        ``|``."""

        def __init__(
            self,
            size: str | tuple[float, float] | None = None,
            landscape: bool = False,
        ) -> None:
            """``size`` is a page size name (``"a0"`` to ``"a10"``, ``"b0"``
            to ``"b10"``, ``"letter"``, ``"legal"``, ``"tabloid"``,
            case-insensitively), a ``"<width>x<height>"`` string with each
            length in points or suffixed ``pt``, ``mm``, ``cm`` or ``in``
            (``"612x792"``, ``"210mmx297mm"``), or a ``(width, height)``
            tuple of points; ``None`` is A4. Resolved at construction: a
            string that is not one of these forms (an unknown name, a
            malformed or non-positive length such as ``"0x100"``) raises
            ``PdfError``, a tuple with a non-positive or non-finite number
            ``ValueError``, any other type ``TypeError``."""

        def __or__(
            self,
            rhs: "write.Text | write.Image | write.Link | write.Paragraph "
            "| write.Draw",
        ) -> Self:
            """Composes one more element onto the page: ``Text``,
            ``Image``, ``Link``, ``Paragraph``, or any object with a
            callable ``draw`` attribute (the draw protocol). Returns a new
            ``Page``; the receiver is unchanged. Raises ``TypeError`` for
            an unsupported type."""

    class Pdf:
        """A document under construction: pages in reading order, the
        singleton ``Metadata``/``Outline``/``Viewer`` slots, and the
        ``Attachment``/``PageLabel`` sequences. ``|`` accumulates cheap
        handle copies; nothing is built or read until
        ``save``/``to_bytes``."""

        def __init__(self) -> None: ...

        def __or__(
            self,
            rhs: "write.Page | write.Metadata | write.Outline | write.Viewer "
            "| write.Attachment | write.PageLabel",
        ) -> Self:
            """Composes one more ``Page``, ``Attachment`` or ``PageLabel``
            (each appended), or ``Metadata``/``Outline``/``Viewer`` (each a
            singleton slot) onto the document. Returns a new ``Pdf``; the
            receiver is unchanged. A second ``Metadata``, ``Outline`` or
            ``Viewer`` raises ``TypeError``."""

        def save(self, path: str | os.PathLike[str]) -> None:
            """Serializes and writes the document to ``path``."""

        def to_bytes(self) -> bytes:
            """Serializes the document to file bytes, like ``save``. May
            be called more than once — each call lowers a fresh document
            from the accumulated handles, so the composed value is never
            consumed."""
