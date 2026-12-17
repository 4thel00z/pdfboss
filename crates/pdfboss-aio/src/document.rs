//! The async document model: opening reads the file tail, xref chain, catalog
//! defaults and page tree. Objects are fetched span-by-span through
//! growing windows and parsed by the sync core machinery. The whole file
//! is never read.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use pdfboss_core::elements::{ElementOpts, Span, XrefKind};
use pdfboss_core::lexer::{Lexer, Token};
use pdfboss_core::object::decode_text_string;
use pdfboss_core::parser::{NoResolve, Parser, Resolve};
use pdfboss_core::xref::XrefEntry;
use pdfboss_core::{AsyncObjectSource, Dict, Metadata, ObjRef, Object, Page, Stream};

use crate::backend::{Backend, BoxFuture, FileBackend, MemBackend};
use crate::cache::CachedBackend;
use crate::error::{Error, Result};

/// Initial tail window scanned for `startxref`, doubling per retry.
const TAIL_WINDOW: u64 = 4096;
/// Widest tail window tried before the chain is declared unusable.
const MAX_TAIL_WINDOW: u64 = 64 * 1024;

/// Widest window `parse_in_file` and `parse_section_at` will fetch for a
/// single object or xref section before giving up as unparseable, however
/// far from EOF that leaves them.
///
/// Both grow their window by doubling until the parse completes, bounded
/// only by end-of-file otherwise -- fine for a well-formed file, but a
/// corrupt xref entry (or offset arithmetic gone wrong) pointing into
/// unrelated bytes deep inside a *large* file would double all the way to
/// EOF before giving up. For the HTTP backend in particular, one bogus
/// offset could then pull a Range request spanning most of a multi-
/// gigabyte file -- exactly the amplification this cap exists to bound.
///
/// The cap can't be small: `parse_in_file` must buffer an object's entire
/// span in one read, including a stream's raw bytes (`stream_dishonors_length`
/// checks the captured `Stream::data` against the declared `/Length`,
/// which requires having read all of it), and a single legitimate object
/// -- an embedded image or file attachment -- can genuinely run to
/// hundreds of megabytes. 256 MiB is chosen as comfortable headroom over
/// that, while still bounding any one fetch to a small fraction of even a
/// multi-gigabyte file. The same bound serves the section loop: a classic
/// xref table over 256 MiB of entries (20 bytes each) implies on the order
/// of ten million objects, far beyond any real document.
const MAX_GROWTH_WINDOW: u64 = 256 * 1024 * 1024;

/// Bounded fetch helper: whole-range reads with truncation detection.
pub(crate) struct Fetcher {
    pub(crate) backend: Arc<dyn Backend>,
    pub(crate) len: u64,
}

impl Fetcher {
    /// Reads exactly `[start, end)` (callers clamp to the file length). A
    /// read that stops short of `end` is reported as
    /// [`Error::TruncatedRead`] carrying the range being fetched.
    pub(crate) async fn read_range(&self, start: u64, end: u64) -> Result<Vec<u8>> {
        let wanted = usize::try_from(end.saturating_sub(start)).map_err(|overflow| {
            Error::Core(pdfboss_core::Error::Other(format!(
                "range {start}..{end} does not fit this platform: {overflow}"
            )))
        })?;
        let mut buf = vec![0u8; wanted];
        let mut filled = 0;
        while filled < wanted {
            let got = self
                .backend
                .read_at(start + filled as u64, &mut buf[filled..])
                .await
                .map_err(Error::from)?;
            if got == 0 {
                return Err(Error::TruncatedRead {
                    offset: start,
                    wanted,
                    got: filled,
                });
            }
            filled += got;
        }
        Ok(buf)
    }

    /// Reads the window `[offset, offset + window)` clamped to the file
    /// end; an offset at or past the end yields an empty buffer.
    pub(crate) async fn window(&self, offset: u64, window: usize) -> Result<Vec<u8>> {
        let end = self.len.min(offset.saturating_add(window as u64));
        if offset >= end {
            return Ok(Vec::new());
        }
        self.read_range(offset, end).await
    }
}

/// Finds the first occurrence of `needle` in `haystack`.
pub(crate) fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Finds the last occurrence of `needle` in `haystack`.
pub(crate) fn rfind_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

/// The file's final `startxref` announcement.
pub(crate) struct StartXrefRecord {
    /// The announced xref offset.
    pub(crate) offset: u64,
    /// Span of `startxref` through the offset integer. Exposed by a
    /// `startxref_record()` accessor consumed by the element stream's
    /// physical layer.
    pub(crate) span: Span,
}

/// Locates the last `startxref` (and the last `%%EOF`) by scanning a
/// growing tail window: 4 KiB doubling to 64 KiB (ISO 32000 §7.5.5). No
/// whole-file recovery scan exists here — that would defeat the
/// never-read-the-whole-file guarantee — so an absent keyword is
/// `InvalidXref`.
///
/// Covers ISO 32000-1 Annex I.
pub(crate) async fn find_tail(fetcher: &Fetcher) -> Result<(StartXrefRecord, Option<Span>)> {
    let mut window = TAIL_WINDOW;
    loop {
        let start = fetcher.len.saturating_sub(window);
        let tail = fetcher.read_range(start, fetcher.len).await?;
        if let Some(rel) = rfind_bytes(&tail, b"startxref") {
            let mut lexer = Lexer::at(&tail, rel + b"startxref".len());
            if let Ok(Token::Int(value)) = lexer.next_token() {
                if value >= 0 && (value as u64) < fetcher.len {
                    let record = StartXrefRecord {
                        offset: value as u64,
                        span: Span {
                            start: start + rel as u64,
                            end: start + lexer.pos() as u64,
                        },
                    };
                    let eof = rfind_bytes(&tail, b"%%EOF").map(|pos| Span {
                        start: start + pos as u64,
                        end: start + pos as u64 + 5,
                    });
                    return Ok((record, eof));
                }
            }
        }
        if window >= fetcher.len || window >= MAX_TAIL_WINDOW {
            return Err(Error::Core(pdfboss_core::Error::InvalidXref));
        }
        window *= 2;
    }
}

/// Parses the `%PDF-x.y` header from the first bytes of the file,
/// scanning up to 1 KiB; absent or malformed headers default to 1.4,
/// mirroring the sync document model.
pub(crate) fn parse_version(head: &[u8]) -> (u8, u8) {
    try_parse_version(head).unwrap_or((1, 4))
}

fn try_parse_version(head: &[u8]) -> Option<(u8, u8)> {
    let window = &head[..head.len().min(1024)];
    let pos = find_bytes(window, b"%PDF-")?;
    let rest = &window[pos + 5..];
    let (major, used) = read_version_component(rest)?;
    if rest.get(used) != Some(&b'.') {
        return None;
    }
    let minor = read_version_component(&rest[used + 1..])?.0;
    Some((major, minor))
}

/// Reads a run of 1–3 ASCII digits as a `u8`, returning the value and the
/// number of bytes consumed.
fn read_version_component(bytes: &[u8]) -> Option<(u8, usize)> {
    let end = bytes
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(bytes.len());
    if end == 0 || end > 3 {
        return None;
    }
    let value = std::str::from_utf8(&bytes[..end]).ok()?.parse().ok()?;
    Some((value, end))
}

/// Span of the `%PDF-` header: match start through the run of version
/// characters (ASCII digits and dots) after it, scanning the first 1 KiB
/// (adopted rule 1, pinned by the core iterator). `None` when no header
/// exists — the Header element is simply omitted (lenient).
pub(crate) fn header_span_in(head: &[u8]) -> Option<Span> {
    let window = &head[..head.len().min(1024)];
    let pos = find_bytes(window, b"%PDF-")?;
    let version_end = window[pos + 5..]
        .iter()
        .position(|&b| !(b.is_ascii_digit() || b == b'.'))
        .map(|rel| pos + 5 + rel)
        .unwrap_or(window.len());
    Some(Span {
        start: pos as u64,
        end: version_end as u64,
    })
}

/// Bytes of slack demanded beyond a window parse end so trailing-keyword
/// lookahead (`endobj`, `endstream`, `trailer` dict close) can never be cut
/// mid-token by the window edge.
pub(crate) const PARSE_SLACK: usize = 16;

/// The flattened record for one page leaf: its reference (when the leaf
/// was reached through one), its dictionary, and its inherited
/// `/Resources` (ISO 32000 §7.7.3.4).
#[derive(Clone, Debug)]
pub(crate) struct PageRecord {
    /// `None` for a page dict inlined directly into `/Kids` (no `ObjRef`
    /// exists for it). Consumed by the logical element layer building
    /// `Element::Page` (Plan 02 task 12).
    pub(crate) r: Option<ObjRef>,
    /// Consumed, with `r` above, by the logical element layer (Plan 02
    /// task 12).
    pub(crate) dict: Dict,
    /// Consumed, with `dict` above, by the logical element layer (Plan 02
    /// task 12).
    pub(crate) resources: Dict,
    /// Inherited `/MediaBox`, still raw: `None` when no node on the path
    /// declared one. Defaults apply in [`Page::from_tree_attrs`], not here,
    /// so this record cannot disagree with the synchronous walk about what
    /// "the file said nothing" means.
    pub(crate) media_box: Option<pdfboss_core::Rect>,
    /// Inherited `/CropBox`, raw as above.
    pub(crate) crop_box: Option<pdfboss_core::Rect>,
    /// Leaf `/BleedBox`, raw as above. Not inheritable (ISO 32000
    /// §7.7.3.3, Table 30), so read from the leaf dictionary only.
    pub(crate) bleed_box: Option<pdfboss_core::Rect>,
    /// Leaf `/TrimBox`, raw as above.
    pub(crate) trim_box: Option<pdfboss_core::Rect>,
    /// Leaf `/ArtBox`, raw as above.
    pub(crate) art_box: Option<pdfboss_core::Rect>,
    /// Inherited `/Rotate`, raw as above.
    pub(crate) rotate: Option<i32>,
    document_language: Option<Arc<str>>,
}

/// Attributes inherited down the page tree (ISO 32000 §7.7.3.4), carried
/// raw; defaults apply in [`Page::from_tree_attrs`].
#[derive(Clone, Default)]
struct InheritedAttrs {
    resources: Dict,
    media_box: Option<pdfboss_core::Rect>,
    crop_box: Option<pdfboss_core::Rect>,
    rotate: Option<i32>,
}

/// Page-tree traversal depth cap, mirroring the sync document model.
const MAX_TREE_DEPTH: usize = 256;

/// One cross-reference section as found while walking the chain.
#[derive(Clone)]
pub(crate) struct SectionRecord {
    /// Consumed, with `span` and `entries` below, by the element stream's
    /// physical layer building `Element::XrefSection`.
    pub(crate) kind: XrefKind,
    /// Classic: `xref` keyword to the `trailer` keyword. Stream: the whole
    /// xref-stream object.
    pub(crate) span: Span,
    /// Number of entries the section declares (subsection sums).
    pub(crate) entries: usize,
    /// The section's trailer dictionary (classic trailer, or the stream's
    /// own dictionary).
    pub(crate) trailer_dict: Dict,
    /// Classic: `trailer` keyword through the dictionary. Stream: same as
    /// `span`.
    pub(crate) trailer_span: Span,
}

/// A parsed section plus everything the chain walk needs from it.
pub(crate) struct ParsedSection {
    pub(crate) record: SectionRecord,
    pub(crate) entries: Vec<(u32, XrefEntry)>,
    pub(crate) prev: Option<u64>,
    pub(crate) xrefstm: Option<u64>,
}

/// Parses the cross-reference section at absolute offset `base` from a
/// fetched window (ISO 32000 §7.5.4 classic tables, §7.5.8 xref streams).
/// `Ok(None)` means the window ended inside the section and the caller
/// must fetch a wider one; hard errors are reserved for input that no
/// wider window could fix.
pub(crate) fn parse_section_window(
    buf: &[u8],
    base: u64,
    file_len: u64,
    at_eof: bool,
) -> Result<Option<ParsedSection>> {
    let mut probe = Lexer::new(buf);
    let classic = matches!(probe.peek_token(),
                           Ok(Token::Keyword(ref k)) if k.as_slice() == b"xref");
    if classic {
        parse_classic_window(buf, base, file_len, at_eof)
    } else {
        parse_stream_window(buf, base, at_eof)
    }
}

/// Classic table: `xref`, subsections of `start count` then `count` entry
/// lines of `offset gen n|f` (read token-wise, so 19/20/21-byte entry
/// lines all load), then `trailer` and its dictionary.
fn parse_classic_window(
    buf: &[u8],
    base: u64,
    file_len: u64,
    at_eof: bool,
) -> Result<Option<ParsedSection>> {
    /// Maps a mid-window lex/parse failure to "need more bytes" unless the
    /// window already reaches the end of the file.
    fn incomplete<T>(at_eof: bool) -> Result<Option<T>> {
        if at_eof {
            Err(Error::Core(pdfboss_core::Error::InvalidXref))
        } else {
            Ok(None)
        }
    }

    let mut lexer = Lexer::new(buf);
    match lexer.next_token() {
        Ok(Token::Keyword(ref k)) if k.as_slice() == b"xref" => {}
        _ => return Err(Error::Core(pdfboss_core::Error::InvalidXref)),
    }
    let mut entries: Vec<(u32, XrefEntry)> = Vec::new();
    loop {
        lexer.skip_whitespace_and_comments();
        let keyword_start = lexer.pos();
        let token = match lexer.next_token() {
            Ok(t) => t,
            Err(_) => return incomplete(at_eof),
        };
        match token {
            Token::Int(start) if start >= 0 => {
                let count = match lexer.next_token() {
                    Ok(Token::Int(c)) if c >= 0 => c as u64,
                    Ok(Token::Eof) => return incomplete(at_eof),
                    Ok(_) => return Err(Error::Core(pdfboss_core::Error::InvalidXref)),
                    Err(_) => return incomplete(at_eof),
                };
                // Even a degenerate entry line needs at least 11 bytes, so
                // a count beyond this bound cannot be real regardless of
                // how wide the window grows: hard error.
                if count > file_len / 11 + 1 {
                    return Err(Error::Core(pdfboss_core::Error::InvalidXref));
                }
                for i in 0..count {
                    let field1 = match lexer.next_token() {
                        Ok(Token::Int(v)) if v >= 0 => v as u64,
                        Ok(Token::Eof) => return incomplete(at_eof),
                        Ok(_) => return Err(Error::Core(pdfboss_core::Error::InvalidXref)),
                        Err(_) => return incomplete(at_eof),
                    };
                    let field2 = match lexer.next_token() {
                        Ok(Token::Int(v)) if v >= 0 => v,
                        Ok(Token::Eof) => return incomplete(at_eof),
                        Ok(_) => return Err(Error::Core(pdfboss_core::Error::InvalidXref)),
                        Err(_) => return incomplete(at_eof),
                    };
                    let entry = match lexer.next_token() {
                        Ok(Token::Keyword(ref k)) if k.as_slice() == b"n" => XrefEntry::InFile {
                            offset: field1,
                            gen: field2.min(65535) as u16,
                        },
                        Ok(Token::Keyword(ref k)) if k.as_slice() == b"f" => XrefEntry::Free,
                        Ok(Token::Eof) => return incomplete(at_eof),
                        Ok(_) => return Err(Error::Core(pdfboss_core::Error::InvalidXref)),
                        Err(_) => return incomplete(at_eof),
                    };
                    if let Ok(num) = u32::try_from(start as u64 + i) {
                        entries.push((num, entry));
                    }
                }
                // An entry group flush with the window edge may itself be
                // truncated mid-number: demand slack before trusting it.
                if lexer.pos() + PARSE_SLACK > buf.len() && !at_eof {
                    return Ok(None);
                }
            }
            Token::Keyword(ref k) if k.as_slice() == b"trailer" => {
                let mut parser = Parser::at(buf, lexer.pos());
                let trailer_dict = match parser.parse_object(&NoResolve) {
                    Ok(Object::Dict(d)) => d,
                    Ok(_) => return Err(Error::Core(pdfboss_core::Error::InvalidXref)),
                    Err(_) => return incomplete(at_eof),
                };
                if parser.pos() + PARSE_SLACK > buf.len() && !at_eof {
                    return Ok(None); // the dict may have been cut leniently
                }
                let prev = trailer_dict.get_int("Prev").and_then(non_negative);
                let xrefstm = trailer_dict.get_int("XRefStm").and_then(non_negative);
                let entry_count = entries.len();
                return Ok(Some(ParsedSection {
                    record: SectionRecord {
                        kind: XrefKind::Table,
                        span: Span {
                            start: base,
                            end: base + keyword_start as u64,
                        },
                        entries: entry_count,
                        trailer_dict,
                        trailer_span: Span {
                            start: base + keyword_start as u64,
                            end: base + parser.pos() as u64,
                        },
                    },
                    entries,
                    prev,
                    xrefstm,
                }));
            }
            Token::Eof => return incomplete(at_eof),
            _ => return Err(Error::Core(pdfboss_core::Error::InvalidXref)),
        }
    }
}

/// Cross-reference stream: an indirect stream object whose decoded data
/// holds fixed-width big-endian fields laid out per `/W`; a zero-width
/// type field defaults to type 1, `/Index` defaults to `[0 Size]`, and the
/// stream's own dictionary is the section trailer.
fn parse_stream_window(buf: &[u8], base: u64, at_eof: bool) -> Result<Option<ParsedSection>> {
    let mut parser = Parser::at(buf, 0);
    let stream = match parser.parse_indirect(&NoResolve) {
        Ok((_, Object::Stream(s))) => s,
        // Core's dict parser leniently breaks on `Eof` instead of erroring,
        // so a window cut inside the dictionary (before the `stream`
        // keyword is even reached) parses as a plain `Object::Dict` sitting
        // flush with the window edge: ask for more bytes rather than
        // hard-erroring, unless the window already reaches file end.
        Ok(_) => {
            if !at_eof && parser.pos() + PARSE_SLACK > buf.len() {
                return Ok(None);
            }
            return Err(Error::Core(pdfboss_core::Error::InvalidXref));
        }
        Err(_) if !at_eof => return Ok(None),
        Err(_) => return Err(Error::Core(pdfboss_core::Error::InvalidXref)),
    };
    if parser.pos() + PARSE_SLACK > buf.len() && !at_eof {
        return Ok(None); // stream data may have been cut leniently
    }
    // Trust a declared /Length only when the parsed data honors it — a
    // window cut inside the stream falls into the lenient recovery path
    // and must grow instead. A missing or unresolvable (indirect) /Length
    // carries no verifiable bound at all, so it can only be accepted once
    // the window reaches file end.
    match stream.dict.get_int("Length") {
        Some(declared) if declared >= 0 => {
            if stream.data.len() as u64 != declared as u64 && !at_eof {
                return Ok(None);
            }
        }
        _ => {
            if !at_eof {
                return Ok(None);
            }
        }
    }
    let decoded = pdfboss_core::filters::decode_stream(&stream, &NoResolve)
        .map_err(|_| Error::Core(pdfboss_core::Error::InvalidXref))?;
    let dict = stream.dict;
    let widths: Vec<usize> = dict
        .get_array("W")
        .ok_or(Error::Core(pdfboss_core::Error::InvalidXref))?
        .iter()
        .map(|v| {
            v.as_int()
                .filter(|&n| (0..=8).contains(&n))
                .map(|n| n as usize)
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(Error::Core(pdfboss_core::Error::InvalidXref))?;
    let w1 = widths.first().copied().unwrap_or(0);
    let w2 = widths.get(1).copied().unwrap_or(0);
    let w3 = widths.get(2).copied().unwrap_or(0);
    let entry_len = w1 + w2 + w3;
    if entry_len == 0 {
        return Err(Error::Core(pdfboss_core::Error::InvalidXref));
    }
    let size = dict.get_int("Size").unwrap_or(0).max(0) as u64;
    let subsections: Vec<(u64, u64)> = match dict.get_array("Index") {
        Some(index) => index
            .chunks(2)
            .filter_map(|pair| {
                let start = pair.first()?.as_int()?;
                let count = pair.get(1)?.as_int()?;
                (start >= 0 && count >= 0).then_some((start as u64, count as u64))
            })
            .collect(),
        None => vec![(0, size)],
    };
    let mut entries: Vec<(u32, XrefEntry)> = Vec::new();
    let mut pos = 0usize;
    'subsections: for (start, count) in subsections {
        for i in 0..count {
            if pos + entry_len > decoded.len() {
                break 'subsections; // lenient: truncated data ends the table
            }
            let kind = if w1 == 0 {
                1
            } else {
                read_be(&decoded[pos..pos + w1])
            };
            let field2 = read_be(&decoded[pos + w1..pos + w1 + w2]);
            let field3 = read_be(&decoded[pos + w1 + w2..pos + entry_len]);
            pos += entry_len;
            let entry = match kind {
                1 => XrefEntry::InFile {
                    offset: field2,
                    gen: field3.min(65535) as u16,
                },
                2 => match (u32::try_from(field2), u32::try_from(field3)) {
                    (Ok(stream_num), Ok(index)) => XrefEntry::InStream { stream_num, index },
                    _ => XrefEntry::Free,
                },
                // Type 0 is free; unknown types read as references to the
                // null object, which a free entry models exactly.
                _ => XrefEntry::Free,
            };
            if let Ok(num) = u32::try_from(start + i) {
                entries.push((num, entry));
            }
        }
    }
    let prev = dict.get_int("Prev").and_then(non_negative);
    let span = Span {
        start: base,
        end: base + parser.pos() as u64,
    };
    let entry_count = entries.len();
    Ok(Some(ParsedSection {
        record: SectionRecord {
            kind: XrefKind::Stream,
            span,
            entries: entry_count,
            trailer_dict: dict,
            trailer_span: span,
        },
        entries,
        prev,
        xrefstm: None,
    }))
}

/// Big-endian integer from up to 8 bytes; an empty slice reads as 0.
fn read_be(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |acc, &b| (acc << 8) | u64::from(b))
}

/// Keeps non-negative integers as offsets, dropping the rest.
fn non_negative(value: i64) -> Option<u64> {
    u64::try_from(value).ok()
}

/// Merged cross-reference entries plus the merged trailer, mirroring the
/// sync loader's newest-wins semantics.
pub(crate) struct XrefIndex {
    pub(crate) entries: HashMap<u32, XrefEntry>,
    /// The merged trailer dictionary, e.g. `/Info` lookups in `metadata()`;
    /// also consumed, with `trailer_span` below, by the `merged_trailer()`
    /// accessor.
    pub(crate) trailer: Dict,
    /// Span for the single merged `Trailer` element: the newest section's
    /// trailer region (classic), or that section's own span (stream) —
    /// adopted rule 4.
    pub(crate) trailer_span: Span,
}

/// A PDF document over an async random-access backend. The whole file is
/// never read: opening fetches only the tail, the xref chain and the page
/// tree; objects are fetched span-by-span on demand.
///
/// Cloning is cheap (a shared handle); every method takes `&self`, so one
/// instance can serve many tasks concurrently.
#[derive(Clone)]
pub struct AsyncDocument {
    pub(crate) inner: Arc<DocumentInner>,
}

pub(crate) struct DocumentInner {
    pub(crate) backend: Arc<dyn Backend>,
    pub(crate) file_len: u64,
    pub(crate) version: (u8, u8),
    /// The linearization parameter dictionary read from the header window
    /// at open, as written (ISO 32000-1 Annex F.3).
    pub(crate) linearization: Option<pdfboss_core::Linearization>,
    /// Span of the `%PDF-` header run; `None` when the first 1 KiB holds
    /// no header (the Header element is then omitted, adopted rule 1).
    /// Exposed by a `header_span()` accessor consumed by the element
    /// stream's physical layer.
    pub(crate) header_span: Option<Span>,
    pub(crate) xref: XrefIndex,
    /// Sections in chain order — newest→oldest — for the element stream.
    /// Exposed by a `sections()` accessor consumed by the element stream's
    /// physical layer.
    pub(crate) sections: Vec<SectionRecord>,
    /// Exposed by a `startxref_record()` accessor consumed by the element
    /// stream's physical layer.
    pub(crate) startxref: StartXrefRecord,
    /// Exposed by an `eof_span()` accessor consumed by the element stream's
    /// physical layer.
    pub(crate) eof_span: Option<Span>,
    /// Cache of fetched indirect objects.
    pub(crate) objects: std::sync::Mutex<HashMap<(u32, u16), Arc<Object>>>,
    /// Decoded object streams, keyed by container number, so a resident
    /// container is fetched, decoded and header-parsed once. The map lock
    /// is never held across a fetch (no deadlocks on nested containers);
    /// concurrent misses may decode twice, and the first insert wins.
    pub(crate) objstms: tokio::sync::Mutex<HashMap<u32, Arc<ObjStmCache>>>,
    /// The flattened page tree, set exactly once at the end of the open
    /// flow, including the catalog language shared by all pages.
    pub(crate) pages: std::sync::OnceLock<Vec<PageRecord>>,
    /// Present when the file uses the Standard security handler and opens
    /// under the empty user password; decrypts strings and stream data as
    /// objects are parsed from the file, exactly as the synchronous
    /// document does. Set exactly once during the open flow, before any
    /// content object is fetched.
    pub(crate) decryptor: std::sync::OnceLock<pdfboss_core::Decryptor>,
}

impl AsyncDocument {
    /// Opens a file through a [`FileBackend`] wrapped in a
    /// [`CachedBackend`] with default capacity.
    ///
    /// Files encrypted with the Standard security handler under the empty
    /// user password are decrypted transparently, exactly as the
    /// synchronous document decrypts them; a file that requires a real
    /// password is rejected with [`pdfboss_core::Error::Encrypted`].
    pub async fn open(path: impl AsRef<Path>) -> Result<AsyncDocument> {
        AsyncDocument::open_with_password(path, "").await
    }

    /// [`AsyncDocument::open`] with the password that opens the file,
    /// accepted as either the user or the owner password — the async twin
    /// of [`pdfboss_core::Document::open_with_password`].
    pub async fn open_with_password(
        path: impl AsRef<Path>,
        password: &str,
    ) -> Result<AsyncDocument> {
        let backend = FileBackend::open(path).await.map_err(Error::from)?;
        AsyncDocument::from_arc(Arc::new(CachedBackend::new(backend)), password).await
    }

    /// Opens an in-memory document through an uncached [`MemBackend`].
    ///
    /// Decrypts empty-password Standard-handler files transparently, like
    /// [`AsyncDocument::open`]; a required password is rejected with
    /// [`pdfboss_core::Error::Encrypted`].
    pub async fn from_bytes(bytes: impl Into<Bytes>) -> Result<AsyncDocument> {
        AsyncDocument::from_bytes_with_password(bytes, "").await
    }

    /// [`AsyncDocument::from_bytes`] with the password that opens the file,
    /// accepted as either the user or the owner password.
    pub async fn from_bytes_with_password(
        bytes: impl Into<Bytes>,
        password: &str,
    ) -> Result<AsyncDocument> {
        AsyncDocument::from_arc(Arc::new(MemBackend::from(bytes.into())), password).await
    }

    /// Opens a document over any backend, as-is (no cache is added).
    ///
    /// Decrypts empty-password Standard-handler files transparently, like
    /// [`AsyncDocument::open`]; a required password is rejected with
    /// [`pdfboss_core::Error::Encrypted`].
    pub async fn with_backend(backend: impl Backend) -> Result<AsyncDocument> {
        AsyncDocument::from_arc(Arc::new(backend), "").await
    }

    /// [`AsyncDocument::with_backend`] with the password that opens the
    /// file, accepted as either the user or the owner password.
    pub async fn with_backend_with_password(
        backend: impl Backend,
        password: &str,
    ) -> Result<AsyncDocument> {
        AsyncDocument::from_arc(Arc::new(backend), password).await
    }

    /// Opens a remote document over HTTP range requests, wrapped in a
    /// [`CachedBackend`] with default capacity.
    ///
    /// Decrypts empty-password Standard-handler files transparently, like
    /// [`AsyncDocument::open`]; a required password is rejected with
    /// [`pdfboss_core::Error::Encrypted`].
    #[cfg(feature = "http")]
    pub async fn open_url(url: impl reqwest::IntoUrl) -> Result<AsyncDocument> {
        AsyncDocument::open_url_with_password(url, "").await
    }

    /// [`AsyncDocument::open_url`] with the password that opens the file,
    /// accepted as either the user or the owner password.
    #[cfg(feature = "http")]
    pub async fn open_url_with_password(
        url: impl reqwest::IntoUrl,
        password: &str,
    ) -> Result<AsyncDocument> {
        AsyncDocument::open_url_with_headers(url, reqwest::header::HeaderMap::new(), password).await
    }

    /// [`AsyncDocument::open_url_with_password`] sending `headers` on every
    /// request the backend makes, the `HEAD` included: an `Authorization`
    /// header, a custom token, or anything else the server wants to see
    /// before it serves a byte. The `Range` header stays the backend's own.
    #[cfg(feature = "http")]
    pub async fn open_url_with_headers(
        url: impl reqwest::IntoUrl,
        headers: reqwest::header::HeaderMap,
        password: &str,
    ) -> Result<AsyncDocument> {
        let backend = crate::backend::HttpBackend::with_headers(url, headers).await?;
        AsyncDocument::from_arc(Arc::new(CachedBackend::new(backend)), password).await
    }

    /// True when the trailer carries a non-null `/Encrypt` entry: the file
    /// declares encryption, whether or not this handle decrypted it.
    pub fn is_encrypted(&self) -> bool {
        self.inner
            .xref
            .trailer
            .get("Encrypt")
            .is_some_and(|o| !o.is_null())
    }

    /// The open flow: header window → tail scan → xref chain → indexes.
    async fn from_arc(backend: Arc<dyn Backend>, password: &str) -> Result<AsyncDocument> {
        let file_len = backend.len().await.map_err(Error::from)?;
        let fetcher = Fetcher {
            backend: Arc::clone(&backend),
            len: file_len,
        };
        let head = fetcher.window(0, 1024).await?;
        let version = parse_version(&head);
        let header_span = header_span_in(&head);
        let linearization = pdfboss_core::linearization_dictionary(&head);
        let (startxref, eof_span) = find_tail(&fetcher).await?;
        let (xref, sections) = load_xref_chain(&fetcher, startxref.offset).await?;
        let inner = DocumentInner {
            backend,
            file_len,
            version,
            linearization,
            header_span,
            xref,
            sections,
            startxref,
            eof_span,
            objects: std::sync::Mutex::new(HashMap::new()),
            objstms: tokio::sync::Mutex::new(HashMap::new()),
            pages: std::sync::OnceLock::new(),
            decryptor: std::sync::OnceLock::new(),
        };
        let doc = AsyncDocument {
            inner: Arc::new(inner),
        };
        if doc.is_encrypted() {
            doc.setup_decryption(password).await?;
        }
        let pages = doc.flatten_pages().await;
        doc.inner.pages.set(pages).ok();
        Ok(doc)
    }

    /// Configures decryption for an encrypted file, mirroring the
    /// synchronous document: the Standard handler with RC4 (`/V` 1-2),
    /// AESV2 (`/V` 4) and AESV3 (`/V` 5), with `password` accepted as the
    /// user or the owner password (the empty string is the transparent
    /// empty-user-password case); a password the file does not accept is
    /// reported as [`pdfboss_core::Error::Encrypted`]. Runs before any
    /// content object is fetched, and reads `/Encrypt` and `/ID` while
    /// decryption is still off — both are stored unencrypted.
    async fn setup_decryption(&self, password: &str) -> Result<()> {
        let enc_obj = self
            .inner
            .xref
            .trailer
            .get("Encrypt")
            .cloned()
            .unwrap_or(Object::Null);
        let enc = self.resolve(&enc_obj).await?;
        let mut enc_dict = enc
            .as_dict()
            .ok_or(Error::Core(pdfboss_core::Error::Encrypted))?
            .clone();
        // Only the strings of an encryption dictionary must be direct, so
        // the crypt filters may sit in objects of their own: two rounds
        // cover an indirect /CF whose entries are indirect in turn.
        for _ in 0..2 {
            let refs = pdfboss_core::crypt_filter_refs(&enc_dict);
            if refs.is_empty() {
                break;
            }
            let mut fetched = HashMap::new();
            for r in refs {
                if let Ok(obj) = self.resolve(&Object::Ref(r)).await {
                    fetched.insert(r, obj);
                }
            }
            enc_dict = pdfboss_core::direct_crypt_filters(&enc_dict, |r| fetched.get(&r).cloned());
        }
        let id0: Vec<u8> = self
            .inner
            .xref
            .trailer
            .get("ID")
            .and_then(Object::as_array)
            .and_then(<[Object]>::first)
            .and_then(Object::as_str_bytes)
            .unwrap_or(&[])
            .to_vec();
        match pdfboss_core::Decryptor::from_standard_with_password_str(&enc_dict, &id0, password) {
            Some(dec) => {
                self.inner
                    .decryptor
                    .set(dec)
                    .map_err(|_| Error::Core(pdfboss_core::Error::Encrypted))?;
                // Objects fetched while resolving /Encrypt were cached
                // without decryption; drop them so they are re-read through
                // the decrypting path if referenced again. The container
                // cache too, for the same reason.
                self.cached_objects().clear();
                self.inner.objstms.lock().await.clear();
                Ok(())
            }
            None => Err(Error::Core(pdfboss_core::Error::Encrypted)),
        }
    }

    /// The PDF version from the header, e.g. `(1, 7)`.
    pub fn version(&self) -> (u8, u8) {
        self.inner.version
    }

    /// The header version raised by a later catalog `/Version`, if present.
    /// Unlike [`Self::version`], this may fetch the catalog.
    pub async fn effective_version(&self) -> (u8, u8) {
        pdfboss_core::document::effective_version_with(
            self,
            &self.inner.xref.trailer,
            self.version(),
        )
        .await
    }

    /// The linearization parameter dictionary (ISO 32000-1 Annex F.3) as
    /// written, read from the header window at open: the sync document's
    /// `linearization`, without another fetch.
    pub fn linearization(&self) -> Option<pdfboss_core::Linearization> {
        self.inner.linearization.clone()
    }

    /// Whether the file is linearized and `/L` names its actual length: the
    /// sync document's `is_linearized`.
    ///
    /// Covers ISO 32000-1 Annex F.3.
    pub fn is_linearized(&self) -> bool {
        self.inner
            .linearization
            .as_ref()
            .is_some_and(|record| record.is_current(self.inner.file_len))
    }

    /// A fetch helper bound to this document's backend.
    pub(crate) fn fetcher(&self) -> Fetcher {
        Fetcher {
            backend: Arc::clone(&self.inner.backend),
            len: self.inner.file_len,
        }
    }
}

/// What lets every shared algorithm run over an asynchronous document:
/// `page_content_with`, `extract_text_with`, `render_page_reporting_with`
/// all take any `AsyncObjectSource`, and this is the genuinely asynchronous
/// one. `AsyncDocument` is an `Arc` handle, so cloning one to hand to an
/// entry point by value is two atomic increments.
///
/// The trait speaks core's `Result`, so this crate's transport failures
/// cross the boundary as [`pdfboss_core::Error::Transport`] (parse-layer
/// errors unwrap back to their original variant — see the `From` impl in
/// `crate::error`). Leniency inside the shared algorithms keys off the parse
/// variants, which survive the crossing unchanged.
impl AsyncObjectSource for AsyncDocument {
    fn get(&self, r: ObjRef) -> BoxFuture<'_, pdfboss_core::Result<Object>> {
        Box::pin(async move { self.get_object(r).await.map_err(Into::into) })
    }

    fn stream_data<'a>(&'a self, s: &'a Stream) -> BoxFuture<'a, pdfboss_core::Result<Vec<u8>>> {
        Box::pin(async move { self.decode_stream(s).await.map_err(Into::into) })
    }

    fn resolve<'a>(&'a self, o: &'a Object) -> BoxFuture<'a, pdfboss_core::Result<Object>> {
        // The inherent `resolve` wins the name lookup here, so this forwards
        // the document's own lenient chain-chasing, not the shared loop.
        Box::pin(async move { self.resolve(o).await.map_err(Into::into) })
    }
}

/// Initial object window, doubling until the object parses completely.
const OBJECT_WINDOW: usize = 2048;
/// Reference-chase depth limit, mirroring the sync document model.
const MAX_RESOLVE_DEPTH: usize = 32;

/// Resolver for window parsing: answers the one known `/Length` value and
/// records the first reference it could not answer, so the caller can
/// fetch it and re-parse.
struct LengthProbe {
    known: Option<(ObjRef, i64)>,
    missing: std::cell::Cell<Option<ObjRef>>,
}

impl LengthProbe {
    fn new(known: Option<(ObjRef, i64)>) -> LengthProbe {
        LengthProbe {
            known,
            missing: std::cell::Cell::new(None),
        }
    }

    fn missing(&self) -> Option<ObjRef> {
        self.missing.get()
    }
}

impl Resolve for LengthProbe {
    fn resolve_ref(&self, r: ObjRef) -> Option<Object> {
        match self.known {
            Some((known_ref, value)) if known_ref == r => Some(Object::Int(value)),
            _ => {
                if self.missing.get().is_none() {
                    self.missing.set(Some(r));
                }
                None
            }
        }
    }
}

/// True when `object` is a stream whose declared `/Length` (direct, or the
/// known indirect value) does not match the bytes the parser captured —
/// the signature of a stream cut by the window edge, which fell into the
/// lenient recovery path the sync parser would not have taken.
fn stream_dishonors_length(object: &Object, known_length: Option<(ObjRef, i64)>) -> bool {
    let Some(stream) = object.as_stream() else {
        return false;
    };
    let declared = match stream.dict.get("Length") {
        Some(Object::Int(n)) => Some(*n),
        Some(Object::Ref(r)) => {
            known_length.and_then(|(known_ref, value)| (known_ref == *r).then_some(value))
        }
        _ => None,
    };
    match declared {
        Some(length) if length >= 0 => stream.data.len() as u64 != length as u64,
        _ => false,
    }
}

/// Human-readable object type name for error messages.
fn object_type_name(o: &Object) -> &'static str {
    match o {
        Object::Null => "null",
        Object::Bool(_) => "boolean",
        Object::Int(_) => "integer",
        Object::Real(_) => "real",
        Object::String(_) => "string",
        Object::Name(_) => "name",
        Object::Array(_) => "array",
        Object::Dict(_) => "dictionary",
        Object::Stream(_) => "stream",
        Object::Ref(_) => "reference",
    }
}

/// A fetched and decoded object stream: the container's physical span, the
/// decoded bytes, and each member's number and offset (ISO 32000 §7.5.7).
pub(crate) struct ObjStmCache {
    /// Consumed by the element stream's physical layer.
    pub(crate) container: ObjRef,
    /// Consumed, with `container` above, by the element stream's physical
    /// layer.
    pub(crate) container_span: Span,
    first: usize,
    data: Vec<u8>,
    /// (object number, offset relative to `first`) per member, in header
    /// order.
    pub(crate) members: Vec<(u32, usize)>,
}

impl ObjStmCache {
    /// Parses member `index` out of the decoded bytes.
    pub(crate) fn object(&self, index: u32) -> Result<Object> {
        let start = self.member_start(index)?;
        Parser::at(&self.data, start)
            .parse_object(&NoResolve)
            .map_err(Error::Core)
    }

    /// Member `index`'s byte range within the decoded stream: from its
    /// header offset to the parser position after its last token.
    /// Consumed by the element stream's physical layer.
    pub(crate) fn member_span(&self, index: u32) -> Result<Span> {
        let start = self.member_start(index)?;
        let mut parser = Parser::at(&self.data, start);
        parser.parse_object(&NoResolve).map_err(Error::Core)?;
        Ok(Span {
            start: start as u64,
            end: parser.pos() as u64,
        })
    }

    /// Absolute start of member `index` within the decoded bytes.
    fn member_start(&self, index: u32) -> Result<usize> {
        let offset = self
            .members
            .get(index as usize)
            .map(|entry| entry.1)
            .ok_or_else(|| {
                Error::Core(pdfboss_core::Error::Other(format!(
                    "object stream index {index} out of range (N = {})",
                    self.members.len()
                )))
            })?;
        self.first
            .checked_add(offset)
            .filter(|&pos| pos <= self.data.len())
            .ok_or_else(|| {
                Error::Core(pdfboss_core::Error::Other(format!(
                    "object stream offset {offset} lies outside the stream"
                )))
            })
    }
}

/// Parses the object-stream header: `2*n` integers, pairs of object number
/// and byte offset relative to `/First` (ISO 32000 §7.5.7).
fn parse_objstm_header(data: &[u8], n: usize) -> Result<Vec<(u32, usize)>> {
    let mut lexer = Lexer::new(data);
    let mut members = Vec::with_capacity(n);
    for _ in 0..n {
        let num = expect_header_int(&mut lexer)?;
        let offset = expect_header_int(&mut lexer)?;
        members.push((u32::try_from(num).unwrap_or(u32::MAX), offset));
    }
    Ok(members)
}

/// Reads one non-negative integer from the object-stream header.
fn expect_header_int(lexer: &mut Lexer) -> Result<usize> {
    match lexer.next_token().map_err(Error::Core)? {
        Token::Int(v) if v >= 0 => Ok(v as usize),
        _ => Err(Error::Core(pdfboss_core::Error::Syntax {
            offset: lexer.pos(),
            msg: "malformed object stream header".to_string(),
        })),
    }
}

/// A [`Resolve`] over a prefetched reference map.
struct MapResolve(HashMap<ObjRef, Object>);

impl Resolve for MapResolve {
    fn resolve_ref(&self, r: ObjRef) -> Option<Object> {
        self.0.get(&r).cloned()
    }
}

impl AsyncDocument {
    /// Fetches an indirect object by reference (xref lookup, object-stream
    /// indirection, cached). A generation mismatch between the request and
    /// the file is tolerated (lenient), mirroring the sync document.
    pub async fn get_object(&self, r: ObjRef) -> Result<Object> {
        let mut chain = Vec::new();
        self.fetch_object_cached(r, &mut chain).await
    }

    /// Chases reference chains with a depth guard (beyond that:
    /// `CircularReference`); a reference to a missing or unreadable object
    /// resolves to `Null` (lenient), mirroring the sync document.
    pub async fn resolve(&self, o: &Object) -> Result<Object> {
        let mut chain = Vec::new();
        self.resolve_with_chain(o, &mut chain).await
    }

    /// Cached fetch. `chain` carries the object numbers currently being
    /// loaded up this call path, guarding re-entrant fetches (e.g. a
    /// stream whose `/Length` refers back to the stream itself) without
    /// blocking unrelated concurrent fetches of the same object.
    pub(crate) fn fetch_object_cached<'a>(
        &'a self,
        r: ObjRef,
        chain: &'a mut Vec<u32>,
    ) -> BoxFuture<'a, Result<Object>> {
        Box::pin(async move {
            if let Some(cached) = self.cached_objects().get(&(r.num, r.gen)) {
                return Ok((**cached).clone());
            }
            if chain.contains(&r.num) {
                return Err(Error::Core(pdfboss_core::Error::CircularReference(r.num)));
            }
            chain.push(r.num);
            let outcome = self.load_object(r, chain).await;
            chain.pop();
            let object = outcome?;
            self.cached_objects()
                .insert((r.num, r.gen), Arc::new(object.clone()));
            Ok(object)
        })
    }

    /// The objects `object`'s stream dictionary needs resolved to pick its
    /// crypt filter: its indirect `/Filter` and `/DecodeParms` values,
    /// fetched until nothing is pending or one cannot be fetched.
    async fn filter_objects(
        &self,
        object: &Object,
        chain: &mut Vec<u32>,
    ) -> pdfboss_core::FastMap<ObjRef, Object> {
        let mut known = pdfboss_core::FastMap::default();
        for _ in 0..4 {
            let pending = pdfboss_core::pending_filter_refs(object, &known);
            if pending.is_empty() {
                break;
            }
            for r in pending {
                let Ok(fetched) = self.fetch_object_cached(r, chain).await else {
                    return known;
                };
                known.insert(r, fetched);
            }
        }
        known
    }

    fn cached_objects(&self) -> std::sync::MutexGuard<'_, HashMap<(u32, u16), Arc<Object>>> {
        self.inner
            .objects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Uncached fetch: parses the object at its file offset or extracts it
    /// from its containing object stream.
    async fn load_object(&self, r: ObjRef, chain: &mut Vec<u32>) -> Result<Object> {
        match self.inner.xref.entries.get(&r.num).copied() {
            None | Some(XrefEntry::Free) => Err(Error::Core(pdfboss_core::Error::ObjectNotFound(
                r.num, r.gen,
            ))),
            Some(XrefEntry::InFile { offset, .. }) => {
                let parsed = self.parse_in_file(offset, chain).await?;
                Ok(parsed.1)
            }
            Some(XrefEntry::InStream { stream_num, index }) => {
                let cache = self.objstm_cache_with_chain(stream_num, chain).await?;
                cache.object(index)
            }
        }
    }

    /// Parses the indirect object at `offset` from a growing window (2 KiB
    /// doubling), returning the object and its physical span
    /// (`N G obj … endobj`, end-exclusive). An indirect `/Length` triggers
    /// exactly one extra object fetch, then a re-parse with the value
    /// known. The parse is only accepted when it provably matches what the
    /// sync parser would produce on the whole file: slack after the parse
    /// end (or true end of file), and stream data honoring its declared
    /// length.
    pub(crate) async fn parse_in_file(
        &self,
        offset: u64,
        chain: &mut Vec<u32>,
    ) -> Result<(Span, Object)> {
        if offset >= self.inner.file_len {
            return Err(Error::Core(pdfboss_core::Error::Other(format!(
                "object offset {offset} lies outside the file"
            ))));
        }
        let fetcher = self.fetcher();
        let mut window = OBJECT_WINDOW;
        let mut known_length: Option<(ObjRef, i64)> = None;
        loop {
            let buf = fetcher.window(offset, window).await?;
            let at_eof = offset + buf.len() as u64 >= self.inner.file_len;
            let probe = LengthProbe::new(known_length);
            let mut parser = Parser::at(&buf, 0);
            match parser.parse_indirect(&probe) {
                Ok((parsed_ref, mut object)) => {
                    let end = parser.pos();
                    if end + PARSE_SLACK <= buf.len() || at_eof {
                        if let Some(missing) = probe.missing() {
                            if let Ok(length_object) =
                                self.fetch_object_cached(missing, chain).await
                            {
                                if let Some(value) = length_object.as_int() {
                                    known_length = Some((missing, value));
                                    continue;
                                }
                            }
                            // Unresolvable length: the recovery-scan result
                            // stands, exactly as in the sync parser.
                        }
                        if at_eof || !stream_dishonors_length(&object, known_length) {
                            // Objects stored directly in the file carry
                            // encrypted strings and stream data; decrypt with
                            // the object's OWN header numbers, exactly as the
                            // synchronous parse does. (Objects living in
                            // object streams are decrypted with their
                            // container, which passes through here.)
                            if let Some(dec) = self.inner.decryptor.get() {
                                let known = self.filter_objects(&object, chain).await;
                                dec.decrypt_object_with(
                                    &mut object,
                                    parsed_ref.num,
                                    parsed_ref.gen,
                                    &|target| known.get(&target).cloned(),
                                );
                            }
                            return Ok((
                                Span {
                                    start: offset,
                                    end: offset + end as u64,
                                },
                                object,
                            ));
                        }
                    }
                }
                Err(parse_error) => {
                    if at_eof {
                        return Err(Error::Core(parse_error));
                    }
                }
            }
            if window as u64 >= MAX_GROWTH_WINDOW {
                return Err(Error::Core(pdfboss_core::Error::Other(format!(
                    "invalid or unrecoverable cross-reference data: object at offset {offset} \
                     exceeded the {MAX_GROWTH_WINDOW}-byte parse window without completing"
                ))));
            }
            window = window.saturating_mul(2);
        }
    }

    /// The decoded container for object stream `stream_num`, fetched,
    /// decoded and header-parsed at most once. Consumed by the element
    /// stream's physical layer.
    pub(crate) async fn objstm_cache(&self, stream_num: u32) -> Result<Arc<ObjStmCache>> {
        let mut chain = Vec::new();
        self.objstm_cache_with_chain(stream_num, &mut chain).await
    }

    async fn objstm_cache_with_chain(
        &self,
        stream_num: u32,
        chain: &mut Vec<u32>,
    ) -> Result<Arc<ObjStmCache>> {
        // Circularity is checked first: a reference chain leading back into
        // a container being decoded must fail fast. The map lock is never
        // held across the build below, so nested container fetches can
        // never deadlock on it; concurrent misses may decode a container
        // twice, and the first insert wins (correctness is unaffected).
        if chain.contains(&stream_num) {
            return Err(Error::Core(pdfboss_core::Error::CircularReference(
                stream_num,
            )));
        }
        if let Some(hit) = self.inner.objstms.lock().await.get(&stream_num) {
            return Ok(Arc::clone(hit));
        }
        let offset = match self.inner.xref.entries.get(&stream_num).copied() {
            Some(XrefEntry::InFile { offset, .. }) => offset,
            // A container cannot itself live in an object stream
            // (ISO 32000 §7.5.7), and a free or absent one has no bytes.
            Some(XrefEntry::InStream { .. }) | Some(XrefEntry::Free) | None => {
                return Err(Error::Core(pdfboss_core::Error::ObjectNotFound(
                    stream_num, 0,
                )))
            }
        };
        chain.push(stream_num);
        let outcome = self.build_objstm_cache(stream_num, offset, chain).await;
        chain.pop();
        let entry = outcome?;
        let mut cache = self.inner.objstms.lock().await;
        let stored = cache
            .entry(stream_num)
            .or_insert_with(|| Arc::clone(&entry));
        Ok(Arc::clone(stored))
    }

    /// Fetches, decodes and header-parses one container. `chain` already
    /// carries the container's number.
    async fn build_objstm_cache(
        &self,
        stream_num: u32,
        offset: u64,
        chain: &mut Vec<u32>,
    ) -> Result<Arc<ObjStmCache>> {
        let (container_span, object) = self.parse_in_file(offset, chain).await?;
        let stream = object
            .as_stream()
            .ok_or(Error::Core(pdfboss_core::Error::TypeMismatch {
                expected: "stream",
                found: object_type_name(&object),
            }))?;
        let n = self
            .resolve_with_chain(stream.dict.get("N").unwrap_or(&Object::Null), chain)
            .await?
            .as_int()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or(Error::Core(pdfboss_core::Error::MissingKey("N")))?;
        let first = self
            .resolve_with_chain(stream.dict.get("First").unwrap_or(&Object::Null), chain)
            .await?
            .as_int()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or(Error::Core(pdfboss_core::Error::MissingKey("First")))?;
        let data = self.decode_stream_with_chain(stream, chain).await?;
        let members = parse_objstm_header(&data, n)?;
        Ok(Arc::new(ObjStmCache {
            container: ObjRef {
                num: stream_num,
                gen: 0,
            },
            container_span,
            first,
            data,
            members,
        }))
    }

    /// Chain-threaded resolve (see [`AsyncDocument::resolve`]).
    pub(crate) async fn resolve_with_chain(
        &self,
        o: &Object,
        chain: &mut Vec<u32>,
    ) -> Result<Object> {
        let mut current = o.clone();
        let mut last_num = 0;
        for _ in 0..MAX_RESOLVE_DEPTH {
            match current {
                Object::Ref(r) => {
                    last_num = r.num;
                    current = match self.fetch_object_cached(r, chain).await {
                        Ok(object) => object,
                        Err(Error::Core(pdfboss_core::Error::CircularReference(n))) => {
                            return Err(Error::Core(pdfboss_core::Error::CircularReference(n)))
                        }
                        Err(_) => return Ok(Object::Null),
                    };
                }
                other => return Ok(other),
            }
        }
        Err(Error::Core(pdfboss_core::Error::CircularReference(
            last_num,
        )))
    }

    /// Decodes a stream through its filter chain. The sync filter pipeline
    /// resolves references synchronously, so every reference reachable
    /// from the filter-relevant dict keys is fetched up front into a map
    /// the pipeline can consult.
    pub(crate) async fn decode_stream_with_chain(
        &self,
        s: &Stream,
        chain: &mut Vec<u32>,
    ) -> Result<Vec<u8>> {
        let resolver = self.prefetch_filter_refs(&s.dict, chain).await;
        pdfboss_core::filters::decode_stream(s, &resolver).map_err(Error::Core)
    }

    /// Transitively resolves references reachable from the stream dict's
    /// filter-relevant keys (bounded rounds; failures resolve to Null,
    /// lenient).
    async fn prefetch_filter_refs(&self, dict: &Dict, chain: &mut Vec<u32>) -> MapResolve {
        const FILTER_KEYS: [&str; 5] = ["Length", "Filter", "DecodeParms", "DP", "F"];
        let mut map: HashMap<ObjRef, Object> = HashMap::new();
        let mut frontier: Vec<Object> = FILTER_KEYS
            .iter()
            .filter_map(|key| dict.get(key).cloned())
            .collect();
        for _ in 0..MAX_RESOLVE_DEPTH {
            let mut next = Vec::new();
            for value in frontier.drain(..) {
                match value {
                    Object::Ref(r) => {
                        if let std::collections::hash_map::Entry::Vacant(entry) = map.entry(r) {
                            let resolved = match self.fetch_object_cached(r, chain).await {
                                Ok(object) => object,
                                Err(_) => Object::Null,
                            };
                            next.push(resolved.clone());
                            entry.insert(resolved);
                        }
                    }
                    Object::Array(items) => next.extend(items),
                    Object::Dict(d) => next.extend(d.iter().map(|(_, v)| v.clone())),
                    _ => {}
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        MapResolve(map)
    }

    /// Decodes a stream's data through its filter chain, resolving indirect
    /// filter parameters against this document.
    pub async fn decode_stream(&self, s: &Stream) -> Result<Vec<u8>> {
        let mut chain = Vec::new();
        self.decode_stream_with_chain(s, &mut chain).await
    }

    /// Raw file bytes for `span` (for hex views), clamped to the file
    /// length.
    pub async fn read_span(&self, span: Span) -> Result<Vec<u8>> {
        let start = span.start.min(self.inner.file_len);
        let end = span.end.min(self.inner.file_len);
        if start >= end {
            return Ok(Vec::new());
        }
        self.fetcher().read_range(start, end).await
    }

    /// Total length of the underlying file in bytes.
    pub fn file_len(&self) -> u64 {
        self.inner.file_len
    }

    /// The printing trap status from the information dictionary, defaulting to Unknown.
    pub async fn trapped(&self) -> pdfboss_core::Trapped {
        pdfboss_core::trapped_with(self, &self.inner.xref.trailer).await
    }

    /// The catalog's decoded XML metadata packet, without interpreting it.
    pub async fn xmp_metadata(&self) -> Result<Option<Vec<u8>>> {
        Ok(pdfboss_core::xmp_metadata_with(self, &self.inner.xref.trailer).await?)
    }

    /// XML metadata for a component such as a page or XObject dictionary.
    pub async fn metadata_stream(&self, owner: &Dict) -> Result<Option<Vec<u8>>> {
        Ok(pdfboss_core::metadata_stream_with(self, owner).await?)
    }

    /// Document metadata from the trailer `/Info` dictionary (lenient:
    /// absent or malformed entries are simply `None`), mirroring the sync
    /// document.
    pub async fn metadata(&self) -> Result<Metadata> {
        let mut meta = Metadata::default();
        let Some(info) = self.inner.xref.trailer.get("Info") else {
            return Ok(meta);
        };
        let Ok(info) = self.resolve(info).await else {
            return Ok(meta);
        };
        let Some(dict) = info.as_dict() else {
            return Ok(meta);
        };
        meta.title = self.meta_string(dict, "Title").await;
        meta.author = self.meta_string(dict, "Author").await;
        meta.subject = self.meta_string(dict, "Subject").await;
        meta.keywords = self.meta_string(dict, "Keywords").await;
        meta.creator = self.meta_string(dict, "Creator").await;
        meta.producer = self.meta_string(dict, "Producer").await;
        meta.creation_date = self.meta_string(dict, "CreationDate").await;
        meta.mod_date = self.meta_string(dict, "ModDate").await;
        Ok(meta)
    }

    /// Reads `key` from an info dictionary as a decoded text string.
    async fn meta_string(&self, dict: &Dict, key: &str) -> Option<String> {
        let value = self.resolve(dict.get(key)?).await.ok()?;
        Some(decode_text_string(value.as_str_bytes()?))
    }

    /// The document's optional-content visibility under its default
    /// configuration, or `None` when the catalog declares no
    /// `/OCProperties` — the async twin of the sync document's `oc_state`.
    /// A rendering caller passes it on through
    /// `pdfboss_render::RenderOptions::oc`.
    pub async fn oc_state(&self) -> Option<pdfboss_core::OcState> {
        pdfboss_core::OcState::load_with(self, &self.inner.xref.trailer).await
    }

    /// The document's optional-content visibility under one usage
    /// application event, or under the default configuration alone for
    /// `None`; the async twin of the sync document's `oc_state_for`.
    pub async fn oc_state_for(
        &self,
        event: Option<pdfboss_core::OcEvent>,
    ) -> Option<pdfboss_core::OcState> {
        pdfboss_core::OcState::load_for_with(self, &self.inner.xref.trailer, event).await
    }

    /// The document's optional content groups in `/OCGs` order, each with
    /// its state under `event`; the async twin of the sync document's
    /// `optional_content_groups`.
    pub async fn optional_content_groups(
        &self,
        event: Option<pdfboss_core::OcEvent>,
    ) -> Vec<pdfboss_core::OcGroup> {
        pdfboss_core::optional_content_groups_with(self, &self.inner.xref.trailer, event).await
    }

    /// The document's structure tree (ISO 32000-1 §14.7), or `None` when the
    /// catalog names no `/StructTreeRoot`: the async twin of the sync
    /// document's `structure_tree()`, read over range fetches. Pass it to
    /// the `_with` extraction entry points for structure-tree reading order.
    pub async fn structure_tree(&self) -> Option<pdfboss_core::StructureTree> {
        pdfboss_core::StructureTree::load_with(self, &self.inner.xref.trailer).await
    }

    /// A page's content items in structure-tree order (ISO 32000-1
    /// §14.7.4), sequences and annotations ranked together: the async twin
    /// of the sync document's `content_items`.
    pub async fn content_items(&self, page: &Page) -> Vec<pdfboss_core::PlacedItem> {
        let Some(tree) = self.structure_tree().await else {
            return Vec::new();
        };
        tree.content_items_with(self, page).await
    }

    /// The object that `key` names in the catalog's `tree` (ISO 32000-1
    /// §7.7.4), resolved: the async twin of the sync document's `named`.
    pub async fn named(&self, tree: pdfboss_core::NameTree, key: &[u8]) -> Option<Object> {
        pdfboss_core::named_with(self, &self.inner.xref.trailer, tree, key).await
    }

    /// Every name in the catalog's `tree` with the object it names,
    /// unresolved, in tree order: the async twin of the sync document's
    /// `names`.
    pub async fn names(&self, tree: pdfboss_core::NameTree) -> Vec<(Vec<u8>, Object)> {
        pdfboss_core::names_with(self, &self.inner.xref.trailer, tree).await
    }

    /// The destination `name` designates (ISO 32000-1 §12.3.2.3): the async
    /// twin of the sync document's `named_destination`.
    pub async fn named_destination(&self, name: &[u8]) -> Option<pdfboss_core::Destination> {
        pdfboss_core::named_destination_with(self, &self.inner.xref.trailer, name).await
    }

    /// Visible named pages and invisible page templates (ISO 32000-1 §12.7.6).
    pub async fn named_pages(&self) -> Vec<pdfboss_core::NamedPage> {
        let pages = self.inner.pages.get().into_iter().flatten().map(|p| p.r);
        pdfboss_core::named_pages_with(self, &self.inner.xref.trailer, pages).await
    }

    /// Every named destination, sorted by name: the async twin of the sync
    /// document's `named_destinations`.
    pub async fn named_destinations(&self) -> Vec<(Vec<u8>, pdfboss_core::Destination)> {
        pdfboss_core::named_destinations_with(self, &self.inner.xref.trailer).await
    }

    /// The destination a `/Dest` or `/D` value denotes: the async twin of
    /// the sync document's `destination`.
    pub async fn destination(&self, value: &Object) -> Option<pdfboss_core::Destination> {
        pdfboss_core::destination_value_with(self, &self.inner.xref.trailer, value).await
    }

    /// The document outline (ISO 32000-1 §12.3.3): the async twin of the
    /// sync document's `outline`.
    pub async fn outline(&self) -> Vec<pdfboss_core::OutlineItem> {
        pdfboss_core::outline_with(self, &self.inner.xref.trailer).await
    }

    /// The document's page labelling ranges (ISO 32000-1 §12.4.2): the
    /// async twin of the sync document's `page_labels`.
    pub async fn page_labels(&self) -> Option<Vec<pdfboss_core::PageLabel>> {
        pdfboss_core::page_labels_with(self, &self.inner.xref.trailer).await
    }

    /// Read a multi-language text array, preserving the order of alternatives.
    pub async fn multi_language_text(
        &self,
        value: &Object,
    ) -> Option<pdfboss_core::MultiLanguageText> {
        pdfboss_core::multi_language_text_with(self, value).await
    }

    /// The language the catalog declares for the document's text (ISO
    /// 32000-1 §14.9.2): the async twin of the sync document's `language`.
    pub async fn language(&self) -> Option<String> {
        pdfboss_core::language_with(self, &self.inner.xref.trailer).await
    }

    /// The developer extensions the catalog declares (ISO 32000-1 §7.12):
    /// the async twin of the sync document's `extensions`.
    pub async fn extensions(&self) -> Vec<pdfboss_core::DeveloperExtension> {
        pdfboss_core::extensions_with(self, &self.inner.xref.trailer).await
    }

    /// The catalog's viewer preferences (ISO 32000-1 §12.2): the async twin
    /// of the sync document's `viewer_preferences`.
    pub async fn viewer_preferences(&self) -> Option<pdfboss_core::ViewerPreferences> {
        pdfboss_core::viewer_preferences_with(self, &self.inner.xref.trailer).await
    }

    /// XFA packet references in document order, without decoding their XML.
    pub async fn xfa_packets(&self) -> Vec<pdfboss_core::XfaPacket> {
        pdfboss_core::xfa_packets_with(self, &self.inner.xref.trailer).await
    }

    /// Decode one packet without interpreting its content.
    pub async fn xfa_packet_data(&self, packet: &pdfboss_core::XfaPacket) -> Result<Vec<u8>> {
        Ok(pdfboss_core::xfa_packet_data_with(self, packet).await?)
    }

    /// The document's interactive form dictionary (ISO 32000-1 §12.7.2):
    /// the async twin of the sync document's `interactive_form`.
    pub async fn interactive_form(&self) -> Option<pdfboss_core::InteractiveForm> {
        pdfboss_core::interactive_form_with(self, &self.inner.xref.trailer).await
    }

    /// Every field of the document's interactive form (ISO 32000-1
    /// §12.7.3): the async twin of the sync document's `form_fields`.
    pub async fn form_fields(&self) -> Vec<pdfboss_core::FormField> {
        pdfboss_core::form_fields_with(self, &self.inner.xref.trailer).await
    }

    /// The catalog's output intents (ISO 32000-1 §14.11.5): the async twin
    /// of the sync document's `output_intents`.
    pub async fn output_intents(&self) -> Vec<pdfboss_core::OutputIntent> {
        pdfboss_core::output_intents_with(self, &self.inner.xref.trailer).await
    }

    /// The catalog's page-piece dictionary (ISO 32000-1 §14.5): the async
    /// twin of the sync document's `piece_info`.
    pub async fn piece_info(&self) -> Vec<pdfboss_core::PagePiece> {
        pdfboss_core::document_piece_info_with(self, &self.inner.xref.trailer).await
    }

    /// A page's page-piece dictionary (ISO 32000-1 §14.5): the async twin
    /// of the sync document's `page_piece_info`.
    pub async fn page_piece_info(&self, page: &Page) -> Vec<pdfboss_core::PagePiece> {
        pdfboss_core::piece_info_with(self, page.dict()).await
    }

    /// A page's thumbnail image (ISO 32000-1 §12.3.4): the async twin of
    /// the sync document's `thumbnail`.
    pub async fn thumbnail(&self, page: &Page) -> Option<pdfboss_core::Thumbnail> {
        pdfboss_core::thumbnail_with(self, page).await
    }

    /// The catalog's article threads (ISO 32000-1 §12.4.3): the async twin
    /// of the sync document's `articles`.
    pub async fn articles(&self) -> Vec<pdfboss_core::ArticleThread> {
        pdfboss_core::articles_with(self, &self.inner.xref.trailer).await
    }

    /// The beads on a page in drawing order (ISO 32000-1 §12.4.3): the
    /// async twin of the sync document's `page_beads`.
    pub async fn page_beads(&self, page: &Page) -> Vec<ObjRef> {
        pdfboss_core::page_beads_with(self, page).await
    }

    /// Size of one page user unit in points. Page boxes stay in user space.
    pub async fn user_unit(&self, page: &Page) -> f64 {
        page.user_unit_with(self).await
    }

    /// The page's declared annotation tab order, if recognized.
    pub async fn tab_order(&self, page: &Page) -> Option<pdfboss_core::TabOrder> {
        page.tab_order_with(self).await
    }

    /// A page's presentation entries (ISO 32000-1 §12.4.4): the async twin
    /// of the sync document's `presentation`.
    pub async fn presentation(&self, page: &Page) -> Option<pdfboss_core::Presentation> {
        pdfboss_core::presentation_with(self, page).await
    }

    /// The viewports of a page's `/VP` array (ISO 32000-1 §12.9): the async
    /// twin of the sync document's `viewports`.
    pub async fn viewports(&self, page: &Page) -> Vec<pdfboss_core::Viewport> {
        pdfboss_core::viewports_with(self, page).await
    }

    /// A page's separation dictionary (ISO 32000-1 §14.11.4): the async twin
    /// of the sync document's `separation_info`.
    pub async fn separation_info(&self, page: &Page) -> Option<pdfboss_core::SeparationInfo> {
        pdfboss_core::separation_info_with(self, page).await
    }

    /// The annotations of a page's `/Annots` array (ISO 32000-1 §12.5.2):
    /// the async twin of the sync document's `annotations`.
    pub async fn annotations(&self, page: &Page) -> Vec<pdfboss_core::Annotation> {
        pdfboss_core::annotations_with(self, &self.inner.xref.trailer, page).await
    }

    /// The annotations in page order with Caret, FreeText and Redact entries.
    /// This reads redaction instructions without applying them.
    pub async fn detailed_annotations(&self, page: &Page) -> Vec<pdfboss_core::DetailedAnnotation> {
        pdfboss_core::detailed_annotations_with(self, &self.inner.xref.trailer, page).await
    }

    /// The actions a page's `/AA` dictionary fires (ISO 32000-1 §12.6.3):
    /// the async twin of the sync document's `page_additional_actions`.
    pub async fn page_additional_actions(&self, page: &Page) -> Vec<pdfboss_core::TriggeredAction> {
        pdfboss_core::page_additional_actions_with(self, &self.inner.xref.trailer, page).await
    }

    /// The actions the catalog's `/AA` dictionary fires (ISO 32000-1
    /// §12.6.3): the async twin of the sync document's
    /// `additional_actions`.
    pub async fn additional_actions(&self) -> Vec<pdfboss_core::TriggeredAction> {
        pdfboss_core::document_additional_actions_with(self, &self.inner.xref.trailer).await
    }

    /// The action an `/A` or `/AA` value holds (ISO 32000-1 §12.6.2): the
    /// async twin of the sync document's `action`.
    pub async fn action(&self, value: &Object) -> Option<pdfboss_core::Action> {
        pdfboss_core::action_with(self, &self.inner.xref.trailer, value).await
    }

    /// Read the catalog's signature references as data. This neither verifies
    /// signatures nor enforces the declared transforms.
    pub async fn permission_references(&self) -> Option<pdfboss_core::PermissionReferences> {
        pdfboss_core::permission_references_with(self, &self.inner.xref.trailer).await
    }

    /// The permission handlers of the catalog's `/Perms` dictionary (ISO
    /// 32000-1 §12.8.4): the async twin of the sync document's
    /// `permission_handlers`.
    pub async fn permission_handlers(&self) -> Option<pdfboss_core::PermissionHandlers> {
        pdfboss_core::permission_handlers_with(self, &self.inner.xref.trailer).await
    }

    /// The requirements the catalog's `/Requirements` array lists (ISO
    /// 32000-1 §12.10.1): the async twin of the sync document's
    /// `requirements`.
    pub async fn requirements(&self) -> Vec<pdfboss_core::Requirement> {
        pdfboss_core::requirements_with(self, &self.inner.xref.trailer).await
    }

    /// The catalog's legal attestation dictionary (ISO 32000-1 §12.8.5): the
    /// async twin of the sync document's `legal_attestation`.
    pub async fn legal_attestation(&self) -> Option<pdfboss_core::LegalAttestation> {
        pdfboss_core::legal_attestation_with(self, &self.inner.xref.trailer).await
    }

    /// The label the page at `index` shows: the async twin of the sync
    /// document's `page_label`.
    pub async fn page_label(&self, index: usize) -> Option<String> {
        if index >= self.page_count() {
            return None;
        }
        let ranges = self.page_labels().await?;
        Some(pdfboss_core::page_label(&ranges, index))
    }

    /// Catalog collection, including the schema and embedded file items
    /// (ISO 32000-1 §12.3.5 and §7.11.6). Absent for ordinary documents.
    pub async fn collection(&self) -> Option<pdfboss_core::Collection> {
        pdfboss_core::collection_with(self, &self.inner.xref.trailer).await
    }

    /// The document-level embedded files (ISO 32000-1 §7.11.4): the async
    /// twin of the sync document's `embedded_files`.
    pub async fn embedded_files(&self) -> Vec<pdfboss_core::EmbeddedFile> {
        pdfboss_core::embedded_files_with(self, &self.inner.xref.trailer).await
    }

    /// The decoded bytes of one embedded file: the async twin of the sync
    /// document's `embedded_file_data`.
    ///
    /// # Errors
    ///
    /// `MissingKey("EF")` when the file specification embeds no stream,
    /// and the stream's own decoding errors.
    pub async fn embedded_file_data(&self, file: &pdfboss_core::EmbeddedFile) -> Result<Vec<u8>> {
        Ok(pdfboss_core::embedded_file_data_with(self, file).await?)
    }

    /// The decoded bytes of the stream a file specification embeds: the
    /// async twin of the sync document's `file_spec_data`.
    ///
    /// # Errors
    ///
    /// `MissingKey("EF")` when the specification embeds no stream, and the
    /// stream's own decoding errors.
    pub async fn file_spec_data(&self, spec: &pdfboss_core::FileSpec) -> Result<Vec<u8>> {
        Ok(pdfboss_core::file_spec_data_with(self, spec).await?)
    }

    /// Number of pages: the flattened page tree's length. The tree is
    /// flattened once at open, so this is synchronous and authoritative —
    /// mirroring the sync document once its tree has been flattened.
    pub fn page_count(&self) -> usize {
        self.inner.pages.get().map_or(0, Vec::len)
    }

    /// The page at 0-based `index`, as the same [`Page`] type the
    /// synchronous document hands out — built by [`Page::from_tree_attrs`],
    /// the one implementation of page defaulting, over attributes this
    /// document resolved while flattening the tree at open. Synchronous
    /// because everything it needs is already resolved.
    ///
    /// With a `Page` in hand, every shared algorithm runs over this
    /// document directly: `extract_text_with(doc.clone(), &page, ..)`,
    /// `render_page_reporting_with(doc.clone(), &page, ..)`, and
    /// `page_content_with(&doc, &page)` — the document is an `Arc` handle,
    /// so the clone is two atomic increments.
    pub fn page(&self, index: usize) -> Result<Page> {
        let Some(record) = self.page_record(index) else {
            return Err(Error::Core(pdfboss_core::Error::PageNotFound(
                index,
                self.page_count(),
            )));
        };
        Ok(Page::from_tree_attrs(
            index,
            Some(record.resources),
            record.media_box,
            record.crop_box,
            record.bleed_box,
            record.trim_box,
            record.art_box,
            record.rotate,
            record.dict,
            record.r,
        )
        .with_document_language(record.document_language))
    }

    /// The flattened record for the page at 0-based `index`. Consumed by
    /// the logical element layer (Plan 02 tasks 11-12).
    pub(crate) fn page_record(&self, index: usize) -> Option<PageRecord> {
        self.inner
            .pages
            .get()
            .and_then(|pages| pages.get(index))
            .cloned()
    }

    /// Flattens the page tree by iterative depth-first traversal of
    /// `/Kids` with a visited-reference cycle guard and a depth cap,
    /// carrying inherited `/Resources`. Any structural problem simply
    /// truncates or skips (lenient) — this never fails. Resolves the catalog
    /// language with the page attributes, without fetching page content.
    async fn flatten_pages(&self) -> Vec<PageRecord> {
        let mut chain = Vec::new();
        let mut pages = Vec::new();
        let Some(root) = self.inner.xref.trailer.get("Root") else {
            return pages;
        };
        let Ok(catalog) = self.resolve_with_chain(root, &mut chain).await else {
            return pages;
        };
        let Some(catalog) = catalog.as_dict() else {
            return pages;
        };
        let Some(tree_root) = catalog.get("Pages").cloned() else {
            return pages;
        };
        let document_language: Option<Arc<str>> =
            pdfboss_core::language::catalog_language_with(self, catalog)
                .await
                .map(Arc::from);
        let mut visited: HashSet<ObjRef> = HashSet::new();
        let mut stack: Vec<(Object, InheritedAttrs, usize)> =
            vec![(tree_root, InheritedAttrs::default(), 0)];
        while let Some((node, mut inherited, depth)) = stack.pop() {
            if depth > MAX_TREE_DEPTH {
                continue;
            }
            let node_ref = node.as_ref();
            if let Some(r) = node_ref {
                if !visited.insert(r) {
                    continue; // cycle: this node was already traversed
                }
            }
            let Ok(resolved) = self.resolve_with_chain(&node, &mut chain).await else {
                continue;
            };
            let Some(dict) = resolved.as_dict() else {
                continue;
            };
            if let Some(value) = dict.get("Resources") {
                if let Ok(res) = self.resolve_with_chain(value, &mut chain).await {
                    if let Some(res) = res.as_dict() {
                        inherited.resources = res.clone();
                    }
                }
            }
            if let Some(mb) = self.rect_value(dict, "MediaBox", &mut chain).await {
                inherited.media_box = Some(mb);
            }
            if let Some(cb) = self.rect_value(dict, "CropBox", &mut chain).await {
                inherited.crop_box = Some(cb);
            }
            if let Some(rot) = self.int_value(dict, "Rotate", &mut chain).await {
                inherited.rotate = Some(rot);
            }
            let is_page = dict.get_name("Type").is_some_and(|n| n.0 == "Page");
            let kids = if is_page {
                None
            } else {
                self.array_value(dict, "Kids", &mut chain).await
            };
            match kids {
                Some(kids) => {
                    // Reverse push so pop order matches document order.
                    for kid in kids.iter().rev() {
                        stack.push((kid.clone(), inherited.clone(), depth + 1));
                    }
                }
                None => {
                    // BleedBox, TrimBox and ArtBox are not inheritable
                    // (ISO 32000 §7.7.3.3, Table 30): read them from the
                    // leaf dictionary only, mirroring the synchronous walk.
                    let bleed_box = self.rect_value(dict, "BleedBox", &mut chain).await;
                    let trim_box = self.rect_value(dict, "TrimBox", &mut chain).await;
                    let art_box = self.rect_value(dict, "ArtBox", &mut chain).await;
                    pages.push(PageRecord {
                        r: node_ref,
                        dict: dict.clone(),
                        resources: inherited.resources.clone(),
                        media_box: inherited.media_box,
                        crop_box: inherited.crop_box,
                        bleed_box,
                        trim_box,
                        art_box,
                        rotate: inherited.rotate,
                        document_language: document_language.clone(),
                    });
                }
            }
        }
        pages
    }

    /// Resolves `dict[key]` to a normalized rectangle: a four-number array
    /// whose elements may themselves be references, mirroring the synchronous
    /// walk's reading exactly.
    async fn rect_value(
        &self,
        dict: &Dict,
        key: &str,
        chain: &mut Vec<u32>,
    ) -> Option<pdfboss_core::Rect> {
        let items = self.array_value(dict, key, chain).await?;
        if items.len() != 4 {
            return None;
        }
        let mut coords = [0.0f32; 4];
        for (slot, item) in coords.iter_mut().zip(&items) {
            let n = self.resolve_with_chain(item, chain).await.ok()?.as_f64()?;
            if !n.is_finite() {
                return None;
            }
            *slot = n as f32;
        }
        Some(pdfboss_core::Rect::new(coords[0], coords[1], coords[2], coords[3]).normalize())
    }

    /// Resolves `dict[key]` to an integer (reals truncate, lenient),
    /// mirroring the synchronous walk's reading exactly.
    async fn int_value(&self, dict: &Dict, key: &str, chain: &mut Vec<u32>) -> Option<i32> {
        let v = self
            .resolve_with_chain(dict.get(key)?, chain)
            .await
            .ok()?
            .as_f64()?;
        if v.is_finite() {
            Some(v as i32)
        } else {
            None
        }
    }

    /// Resolves `dict[key]` to an array, if present and well-formed.
    async fn array_value(
        &self,
        dict: &Dict,
        key: &str,
        chain: &mut Vec<u32>,
    ) -> Option<Vec<Object>> {
        match self.resolve_with_chain(dict.get(key)?, chain).await.ok()? {
            Object::Array(items) => Some(items),
            _ => None,
        }
    }

    /// Lazy element stream mirroring the sync iterator's ordering and
    /// salvage semantics. Physical elements come in file order (header,
    /// objects by offset, xref/trailer sections, startxref, eof); logical
    /// elements follow in document order (pages ascending, and within a
    /// page: fonts, images, annotations, then content ops if enabled).
    /// Nothing is fetched, parsed or decoded before it is yielded.
    ///
    /// The returned stream owns a cheap `Arc` clone of this document rather
    /// than borrowing it, so it is `'static` and outlives `self`.
    pub fn elements(&self, opts: ElementOpts) -> crate::stream::ElementStream {
        crate::stream::element_stream(self, opts)
    }

    /// Fetches an in-file object together with its physical span, caching
    /// the object like [`AsyncDocument::get_object`].
    pub(crate) async fn physical_object(&self, r: ObjRef, offset: u64) -> Result<(Span, Object)> {
        let mut chain = vec![r.num];
        let (span, object) = self.parse_in_file(offset, &mut chain).await?;
        self.cached_objects()
            .insert((r.num, r.gen), Arc::new(object.clone()));
        Ok((span, object))
    }

    /// Span of the `%PDF-` header run; `None` when the file has none (the
    /// Header element is then omitted, adopted rule 1).
    pub(crate) fn header_span(&self) -> Option<Span> {
        self.inner.header_span
    }

    /// All merged xref entries (order unspecified).
    pub(crate) fn xref_entries(&self) -> Vec<(u32, XrefEntry)> {
        self.inner
            .xref
            .entries
            .iter()
            .map(|(&num, &entry)| (num, entry))
            .collect()
    }

    /// Sections in chain order (newest→oldest).
    pub(crate) fn sections(&self) -> &[SectionRecord] {
        &self.inner.sections
    }

    /// The merged trailer dictionary and the span of the newest section's
    /// trailer region, for the single Trailer element (adopted rule 4).
    pub(crate) fn merged_trailer(&self) -> (Dict, Span) {
        (
            self.inner.xref.trailer.clone(),
            self.inner.xref.trailer_span,
        )
    }

    /// The final `startxref` announcement: `(offset, span)`.
    pub(crate) fn startxref_record(&self) -> (u64, Span) {
        (self.inner.startxref.offset, self.inner.startxref.span)
    }

    /// Span of the final `%%EOF`, when one exists.
    pub(crate) fn eof_span(&self) -> Option<Span> {
        self.inner.eof_span
    }
}

/// Initial window for an xref section, doubling until the section parses
/// completely.
const SECTION_WINDOW: usize = 4096;

/// Fetches and parses the section at `offset` through a growing window.
async fn parse_section_at(fetcher: &Fetcher, offset: u64) -> Result<ParsedSection> {
    let mut window = SECTION_WINDOW;
    loop {
        let buf = fetcher.window(offset, window).await?;
        let at_eof = offset + buf.len() as u64 >= fetcher.len;
        if let Some(parsed) = parse_section_window(&buf, offset, fetcher.len, at_eof)? {
            return Ok(parsed);
        }
        // None: the window ended inside the section — double and refetch,
        // unless that has already grown past the shared cap (see
        // `MAX_GROWTH_WINDOW`) without completing or reaching EOF.
        if window as u64 >= MAX_GROWTH_WINDOW {
            return Err(Error::Core(pdfboss_core::Error::Other(format!(
                "invalid or unrecoverable cross-reference data: section at offset {offset} \
                 exceeded the {MAX_GROWTH_WINDOW}-byte parse window without completing"
            ))));
        }
        window = window.saturating_mul(2);
    }
}

/// Walks the section chain newest→oldest starting at `start`, merging every
/// section into one index (first-seen entries and trailer keys win). A
/// classic trailer's `/XRefStm` section (hybrid file, ISO 32000 §7.5.8.4)
/// merges ahead of its table — the table marks the stream's objects free to
/// hide them from readers without stream support — and both merge before
/// `/Prev` is followed. Visited offsets guard against loops. Merge order and
/// emission order are independent: entries still merge hybrid-before-table
/// (so the hybrid's objects win over the table's masking free entries), but
/// sections are *emitted* classic-table-before-its-hybrid-stream, matching
/// pdfboss-core's element iterator — the parity arbiter — which yields
/// `[Table, Stream]` for a hybrid file (see
/// `pdfboss_core::elements::tests::hybrid_xrefstm_yields_both_sections`).
/// Beyond a hybrid pair, sections come back in chain order — newest→oldest
/// — for the element stream. The merged trailer's span is the startxref
/// section's trailer region.
pub(crate) async fn load_xref_chain(
    fetcher: &Fetcher,
    start: u64,
) -> Result<(XrefIndex, Vec<SectionRecord>)> {
    let mut entries: HashMap<u32, XrefEntry> = HashMap::new();
    let mut trailer = Dict::new();
    let mut trailer_span: Option<Span> = None;
    let mut sections: Vec<SectionRecord> = Vec::new();
    let mut visited: HashSet<u64> = HashSet::new();
    let mut next = Some(start);
    while let Some(offset) = next {
        if !visited.insert(offset) {
            break;
        }
        let parsed = match parse_section_at(fetcher, offset).await {
            Ok(parsed) => parsed,
            Err(err) if trailer_span.is_none() => return Err(err),
            Err(_) => break,
        };
        if trailer_span.is_none() {
            trailer_span = Some(parsed.record.trailer_span);
        }
        // Merge (not emit) the hybrid ahead of its table: first-seen-wins
        // means the hybrid's objects must beat the table's masking free
        // entries. Its record is held back and pushed after the table's
        // below, so emission order stays classic-then-hybrid.
        let mut hybrid_record = None;
        if let Some(hybrid_offset) = parsed.xrefstm.filter(|&v| v < fetcher.len) {
            if visited.insert(hybrid_offset) {
                // Lenient: a broken hybrid stream leaves the table alone.
                if let Ok(hybrid) = parse_section_at(fetcher, hybrid_offset).await {
                    merge_section(&mut entries, &mut trailer, &hybrid);
                    hybrid_record = Some(hybrid.record);
                }
            }
        }
        next = parsed.prev.filter(|&v| v < fetcher.len);
        merge_section(&mut entries, &mut trailer, &parsed);
        sections.push(parsed.record);
        if let Some(record) = hybrid_record {
            sections.push(record);
        }
    }
    if entries.is_empty() {
        return Err(Error::Core(pdfboss_core::Error::InvalidXref));
    }
    // Non-empty entries imply at least one parsed section, which set the
    // span before any merge could run.
    let Some(trailer_span) = trailer_span else {
        return Err(Error::Core(pdfboss_core::Error::InvalidXref));
    };
    Ok((
        XrefIndex {
            entries,
            trailer,
            trailer_span,
        },
        sections,
    ))
}

/// Merges a section into the accumulated index: entries and trailer keys
/// already present win (sections are walked newest to oldest).
fn merge_section(
    entries: &mut HashMap<u32, XrefEntry>,
    trailer: &mut Dict,
    parsed: &ParsedSection,
) {
    for (num, entry) in &parsed.entries {
        entries.entry(*num).or_insert(*entry);
    }
    for (key, value) in parsed.record.trailer_dict.iter() {
        if trailer.get(&key.0).is_none() {
            trailer.insert(key.clone(), value.clone());
        }
    }
}

/// Compile-time guarantee that documents can be shared across tasks.
#[allow(dead_code)]
fn assert_document_is_shareable()
where
    AsyncDocument: Send + Sync + Clone,
{
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::MemBackend;
    use pdfboss_testkit::{multi_page_doc, simple_doc};

    fn fetcher_for(data: Vec<u8>) -> Fetcher {
        let len = data.len() as u64;
        Fetcher {
            backend: std::sync::Arc::new(MemBackend::from(data)),
            len,
        }
    }

    /// Offset of the first occurrence of `needle` in `data`.
    fn pos_of(data: &[u8], needle: &[u8]) -> usize {
        data.windows(needle.len())
            .position(|w| w == needle)
            .expect("needle present")
    }

    #[tokio::test]
    async fn read_range_returns_exact_bytes_and_detects_truncation() {
        let fetcher = fetcher_for(b"0123456789".to_vec());
        assert_eq!(fetcher.read_range(2, 6).await.unwrap(), b"2345");
        assert_eq!(fetcher.window(8, 100).await.unwrap(), b"89");
        assert!(fetcher.window(10, 100).await.unwrap().is_empty());
        // A fetcher whose declared length exceeds the real data hits EOF
        // mid-range: TruncatedRead with the range it was fetching.
        let lying = Fetcher {
            backend: std::sync::Arc::new(MemBackend::from(b"0123456789".to_vec())),
            len: 20,
        };
        match lying.read_range(5, 15).await {
            Err(crate::Error::TruncatedRead {
                offset,
                wanted,
                got,
            }) => {
                assert_eq!(offset, 5);
                assert_eq!(wanted, 10);
                assert_eq!(got, 5);
            }
            other => panic!("expected TruncatedRead, got {other:?}"),
        }
    }

    // Covers ISO 32000-1 §7.5.5.
    #[tokio::test]
    async fn tail_scan_finds_startxref_and_eof() {
        let data = simple_doc("tail scan");
        let xref_pos = pos_of(&data, b"xref\n0 ") as u64;
        let startxref_pos = pos_of(&data, b"startxref") as u64;
        let eof_pos = pos_of(&data, b"%%EOF") as u64;
        let fetcher = fetcher_for(data);
        let (record, eof) = find_tail(&fetcher).await.unwrap();
        assert_eq!(record.offset, xref_pos);
        assert_eq!(record.span.start, startxref_pos);
        assert!(record.span.end > startxref_pos + b"startxref".len() as u64);
        assert_eq!(
            eof,
            Some(Span {
                start: eof_pos,
                end: eof_pos + 5
            })
        );
    }

    #[tokio::test]
    async fn tail_scan_grows_past_trailing_padding() {
        let mut data = simple_doc("padded");
        let xref_pos = pos_of(&data, b"xref\n0 ") as u64;
        data.extend_from_slice(&vec![b' '; 8192]);
        let fetcher = fetcher_for(data);
        let (record, eof) = find_tail(&fetcher).await.unwrap();
        assert_eq!(record.offset, xref_pos);
        assert!(eof.is_some());
    }

    #[tokio::test]
    async fn tail_scan_without_startxref_is_invalid_xref() {
        let fetcher = fetcher_for(b"not a pdf at all".to_vec());
        assert!(matches!(
            find_tail(&fetcher).await,
            Err(crate::Error::Core(pdfboss_core::Error::InvalidXref))
        ));
    }

    // Covers ISO 32000-1 Annex I.
    #[test]
    fn version_parse_matches_header_and_defaults() {
        assert_eq!(parse_version(b"%PDF-1.7\nrest"), (1, 7));
        assert_eq!(parse_version(b"junk\n%PDF-2.0\n"), (2, 0));
        assert_eq!(parse_version(b"%QQQ-1.7"), (1, 4));
        assert_eq!(parse_version(b""), (1, 4));
        assert_eq!(parse_version(b"%PDF-1."), (1, 4));
    }

    #[test]
    fn header_span_covers_the_version_run() {
        assert_eq!(
            header_span_in(b"%PDF-1.7\nrest"),
            Some(Span { start: 0, end: 8 })
        );
        assert_eq!(
            header_span_in(b"junk\n%PDF-2.0\n"),
            Some(Span { start: 5, end: 13 })
        );
        assert_eq!(header_span_in(b"%QQQ-1.7"), None);
        assert_eq!(header_span_in(b""), None);
    }

    use pdfboss_core::xref::XrefEntry;

    /// Extracts the section bytes starting at the classic `xref` keyword
    /// (through end of file) plus the section's absolute offset.
    fn classic_section(data: &[u8]) -> (Vec<u8>, u64) {
        let off = pos_of(data, b"xref\n0 ");
        (data[off..].to_vec(), off as u64)
    }

    #[test]
    fn classic_section_window_parses_entries_and_trailer() {
        let data = pdfboss_testkit::simple_doc("sections");
        let (buf, base) = classic_section(&data);
        let file_len = data.len() as u64;
        let parsed = parse_section_window(&buf, base, file_len, true)
            .unwrap()
            .expect("complete section parses");
        assert_eq!(parsed.record.kind, pdfboss_core::elements::XrefKind::Table);
        assert_eq!(parsed.record.entries, 6); // objects 0..=5
        assert_eq!(parsed.entries.len(), 6);
        assert!(matches!(
            parsed.entries.iter().find(|(num, _)| *num == 0),
            Some((0, XrefEntry::Free))
        ));
        let obj1_off = pos_of(&data, b"1 0 obj") as u64;
        assert!(parsed.entries.iter().any(|(num, entry)| *num == 1
            && matches!(entry, XrefEntry::InFile { offset, gen: 0 } if *offset == obj1_off)));
        assert_eq!(
            parsed.record.trailer_dict.get_ref("Root").map(|r| r.num),
            Some(1)
        );
        assert_eq!(parsed.prev, None);
        assert_eq!(parsed.xrefstm, None);
        // Spans: section runs from the xref keyword to the trailer keyword;
        // the trailer span covers `trailer << … >>`.
        assert_eq!(parsed.record.span.start, base);
        let trailer_off = pos_of(&data, b"trailer") as u64;
        assert_eq!(parsed.record.span.end, trailer_off);
        assert_eq!(parsed.record.trailer_span.start, trailer_off);
        let dict_end = pos_of(&data, b"startxref") as u64;
        assert!(parsed.record.trailer_span.end > trailer_off);
        assert!(parsed.record.trailer_span.end <= dict_end);
    }

    #[test]
    fn truncated_classic_section_asks_for_more_bytes() {
        let data = pdfboss_testkit::simple_doc("cut short");
        let (buf, base) = classic_section(&data);
        let file_len = data.len() as u64;
        // Cut mid-table: with more file remaining the parser must ask for a
        // wider window instead of failing or silently succeeding.
        let cut = &buf[..40];
        assert!(parse_section_window(cut, base, file_len, false)
            .unwrap()
            .is_none());
        // The same truncated bytes at real end of file are a hard error.
        assert!(parse_section_window(cut, base, base + 40, true).is_err());
    }

    // Covers ISO 32000-1 §7.5.8.3.
    #[test]
    fn xref_stream_section_window_parses_entries() {
        let (dict, payload) = pdfboss_testkit::objstm_payload(&[
            (1, "<< /Type /Catalog /Pages 2 0 R >>"),
            (2, "<< /Type /Pages /Kids [] /Count 0 >>"),
        ]);
        let mut b = pdfboss_testkit::PdfBuilder::new();
        b.stream(6, &dict, &payload);
        let data = b.build_xref_stream(1);
        let off = pos_of(&data, b"7 0 obj") as u64; // the xref stream object
        let buf = data[off as usize..].to_vec();
        let parsed = parse_section_window(&buf, off, data.len() as u64, true)
            .unwrap()
            .expect("complete stream section parses");
        assert_eq!(parsed.record.kind, pdfboss_core::elements::XrefKind::Stream);
        assert_eq!(parsed.record.span.start, off);
        assert_eq!(parsed.record.trailer_span, parsed.record.span);
        assert!(parsed.entries.iter().any(|(num, entry)| *num == 1
            && matches!(
                entry,
                XrefEntry::InStream {
                    stream_num: 6,
                    index: 0
                }
            )));
        assert!(parsed
            .entries
            .iter()
            .any(|(num, entry)| *num == 6 && matches!(entry, XrefEntry::InFile { .. })));
        assert_eq!(
            parsed
                .record
                .trailer_dict
                .get_name("Type")
                .map(|n| n.0.as_str()),
            Some("XRef")
        );
    }

    #[test]
    fn implausible_subsection_count_is_a_hard_error() {
        // A count no file of this length could hold must fail immediately,
        // not grow the window forever.
        let buf = b"xref\n0 999999999\n".to_vec();
        assert!(parse_section_window(&buf, 0, 4096, false).is_err());
    }

    #[test]
    fn truncated_stream_section_asks_for_more_bytes() {
        // Reviewer's minimal reproducer: a window cut mid-dictionary, before
        // the `stream` keyword is even reached, leniently parses as a plain
        // `Object::Dict` (core's dict parser breaks on `Eof`) — that must
        // ask for a wider window, not hard-error.
        let mid_dict = b"7 0 obj\n<< /Type /XRef /Length 10 ".to_vec();
        assert!(parse_section_window(&mid_dict, 0, 10_000, false)
            .unwrap()
            .is_none());
        // The same truncated bytes at real end of file are a hard error.
        assert!(parse_section_window(&mid_dict, 0, mid_dict.len() as u64, true).is_err());

        // A real stream section cut partway into its (still-encoded) stream
        // data must also ask for a wider window.
        let (dict, payload) = pdfboss_testkit::objstm_payload(&[
            (1, "<< /Type /Catalog /Pages 2 0 R >>"),
            (2, "<< /Type /Pages /Kids [] /Count 0 >>"),
        ]);
        let mut b = pdfboss_testkit::PdfBuilder::new();
        b.stream(6, &dict, &payload);
        let data = b.build_xref_stream(1);
        let off = pos_of(&data, b"7 0 obj");
        let buf = data[off..].to_vec();
        let base = off as u64;
        let file_len = data.len() as u64;
        let stream_kw = find_bytes(&buf, b"stream\n").expect("stream keyword present");
        // Cut a few bytes into the stream data: past the keyword, well
        // short of `endstream`.
        let cut = &buf[..stream_kw + b"stream\n".len() + 4];
        assert!(parse_section_window(cut, base, file_len, false)
            .unwrap()
            .is_none());
    }

    use pdfboss_core::xref::load_xref;

    /// Asserts the async xref agrees with the sync loader entry-for-entry
    /// for object numbers 0..size.
    async fn assert_xref_parity(data: Vec<u8>) {
        let sync_xref = load_xref(&data).unwrap();
        let size = sync_xref.trailer.get_int("Size").unwrap_or(64).max(1) as u32;
        let doc = AsyncDocument::from_bytes(data).await.unwrap();
        for num in 0..size + 2 {
            assert_eq!(
                doc.inner.xref.entries.get(&num).copied(),
                sync_xref.get(num),
                "entry for object {num}"
            );
        }
        assert_eq!(
            doc.inner.xref.trailer.get_ref("Root"),
            sync_xref.trailer.get_ref("Root")
        );
        assert_eq!(
            doc.inner.xref.trailer.get_int("Size"),
            sync_xref.trailer.get_int("Size")
        );
    }

    #[tokio::test]
    async fn classic_document_matches_sync_xref() {
        assert_xref_parity(simple_doc("chain walk")).await;
        let doc = AsyncDocument::from_bytes(simple_doc("chain walk"))
            .await
            .unwrap();
        assert_eq!(doc.version(), (1, 7));
        assert_eq!(doc.inner.sections.len(), 1);
        let clone = doc.clone();
        assert_eq!(clone.version(), (1, 7));
    }

    #[tokio::test]
    async fn xref_stream_document_matches_sync_xref() {
        let (dict, payload) = pdfboss_testkit::objstm_payload(&[
            (1, "<< /Type /Catalog /Pages 2 0 R >>"),
            (2, "<< /Type /Pages /Kids [] /Count 0 >>"),
        ]);
        let mut b = pdfboss_testkit::PdfBuilder::new();
        b.stream(6, &dict, &payload);
        assert_xref_parity(b.build_xref_stream(1)).await;
    }

    /// An incremental update: a classic base section, then an xref stream
    /// whose /Prev points back at it.
    fn prev_chain_doc() -> Vec<u8> {
        let mut data = b"%PDF-1.5\n".to_vec();
        let obj1 = data.len();
        data.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        let obj2_old = data.len();
        data.extend_from_slice(b"2 0 obj\n(old)\nendobj\n");
        let classic_off = data.len();
        data.extend_from_slice(b"xref\n0 3\n0000000000 65535 f\r\n");
        data.extend_from_slice(format!("{obj1:010} 00000 n\r\n").as_bytes());
        data.extend_from_slice(format!("{obj2_old:010} 00000 n\r\n").as_bytes());
        data.extend_from_slice(b"trailer\n<< /Size 3 /Root 1 0 R >>\n");
        let obj2_new = data.len();
        data.extend_from_slice(b"2 0 obj\n(new)\nendobj\n");
        let stream_off = data.len();
        let mut fields = Vec::new();
        for offset in [obj2_new, stream_off] {
            fields.push(1u8);
            fields.extend_from_slice(&(offset as u32).to_be_bytes());
            fields.extend_from_slice(&0u16.to_be_bytes());
        }
        data.extend_from_slice(
            format!(
                "4 0 obj\n<< /Type /XRef /Size 5 /W [1 4 2] /Index [2 1 4 1] \
                 /Prev {} /Root 1 0 R /Length {} >>\nstream\n",
                classic_off,
                fields.len()
            )
            .as_bytes(),
        );
        data.extend_from_slice(&fields);
        data.extend_from_slice(b"\nendstream\nendobj\n");
        data.extend_from_slice(format!("startxref\n{stream_off}\n%%EOF\n").as_bytes());
        data
    }

    #[tokio::test]
    async fn prev_chain_merges_newest_wins() {
        let data = prev_chain_doc();
        let obj2_new = pos_of(&data, b"2 0 obj\n(new)") as u64;
        assert_xref_parity(data.clone()).await;
        let doc = AsyncDocument::from_bytes(data).await.unwrap();
        assert!(matches!(
            doc.inner.xref.entries.get(&2),
            Some(XrefEntry::InFile { offset, .. }) if *offset == obj2_new
        ));
        // Two sections, in chain order: the startxref section (the xref
        // stream) first, then the /Prev classic table (adopted rule 4).
        assert_eq!(doc.inner.sections.len(), 2);
        assert!(doc.inner.sections[0].span.start > doc.inner.sections[1].span.start);
        assert_eq!(
            doc.inner.sections[0].kind,
            pdfboss_core::elements::XrefKind::Stream
        );
        assert_eq!(
            doc.inner.sections[1].kind,
            pdfboss_core::elements::XrefKind::Table
        );
        // The merged trailer's span is the newest (stream) section's own
        // span — stream sections have no separate trailer region.
        assert_eq!(doc.inner.xref.trailer_span, doc.inner.sections[0].span);
    }

    #[tokio::test]
    async fn an_unreadable_prev_keeps_the_newer_section() {
        let mut data = b"%PDF-1.4\n".to_vec();
        let obj1 = data.len();
        data.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        let junk = data.len();
        data.extend_from_slice(b"xref\n0 1\nnot an entry\n");
        let xref_off = data.len();
        data.extend_from_slice(b"xref\n0 2\n0000000000 65535 f\r\n");
        data.extend_from_slice(format!("{obj1:010} 00000 n\r\n").as_bytes());
        data.extend_from_slice(
            format!("trailer\n<< /Size 2 /Root 1 0 R /Prev {junk} >>\n").as_bytes(),
        );
        data.extend_from_slice(format!("startxref\n{xref_off}\n%%EOF\n").as_bytes());
        assert_xref_parity(data.clone()).await;
        let doc = AsyncDocument::from_bytes(data).await.unwrap();
        assert!(matches!(
            doc.inner.xref.entries.get(&1),
            Some(XrefEntry::InFile { offset, .. }) if *offset == obj1 as u64
        ));
    }

    /// A hybrid file: the classic table hides object 2 behind a free entry
    /// while /XRefStm reveals it.
    fn hybrid_doc() -> Vec<u8> {
        let mut data = b"%PDF-1.5\n".to_vec();
        let obj1 = data.len();
        data.extend_from_slice(b"1 0 obj\n<< /Type /Catalog >>\nendobj\n");
        let obj2 = data.len();
        data.extend_from_slice(b"2 0 obj\n(hidden)\nendobj\n");
        let stm_off = data.len();
        let mut fields = Vec::new();
        for offset in [obj2, stm_off] {
            fields.push(1u8);
            fields.extend_from_slice(&(offset as u32).to_be_bytes());
            fields.extend_from_slice(&0u16.to_be_bytes());
        }
        data.extend_from_slice(
            format!(
                "3 0 obj\n<< /Type /XRef /Size 4 /W [1 4 2] /Index [2 1 3 1] \
                 /Root 1 0 R /Length {} >>\nstream\n",
                fields.len()
            )
            .as_bytes(),
        );
        data.extend_from_slice(&fields);
        data.extend_from_slice(b"\nendstream\nendobj\n");
        let classic_off = data.len();
        data.extend_from_slice(b"xref\n0 3\n0000000000 65535 f\r\n");
        data.extend_from_slice(format!("{obj1:010} 00000 n\r\n").as_bytes());
        data.extend_from_slice(b"0000000000 00001 f\r\n");
        data.extend_from_slice(
            format!("trailer\n<< /Size 4 /Root 1 0 R /XRefStm {stm_off} >>\n").as_bytes(),
        );
        data.extend_from_slice(format!("startxref\n{classic_off}\n%%EOF\n").as_bytes());
        data
    }

    // Covers ISO 32000-1 §7.5.8.4.
    #[tokio::test]
    async fn hybrid_xrefstm_beats_the_tables_free_entry() {
        let data = hybrid_doc();
        let obj2 = pos_of(&data, b"2 0 obj\n(hidden)") as u64;
        assert_xref_parity(data.clone()).await;
        let doc = AsyncDocument::from_bytes(data).await.unwrap();
        assert!(matches!(
            doc.inner.xref.entries.get(&2),
            Some(XrefEntry::InFile { offset, .. }) if *offset == obj2
        ));
        // Emission order must match pdfboss-core's element iterator (the
        // parity arbiter): the classic section first, then its hybrid
        // /XRefStm section — even though the hybrid's entries merge ahead
        // of the classic table's masking free entries (asserted above).
        let kinds: Vec<pdfboss_core::elements::XrefKind> =
            doc.inner.sections.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [
                pdfboss_core::elements::XrefKind::Table,
                pdfboss_core::elements::XrefKind::Stream
            ],
            "classic section first, then its hybrid /XRefStm section"
        );
    }

    #[tokio::test]
    async fn open_reads_from_disk() {
        let path =
            std::env::temp_dir().join(format!("pdfboss-aio-doc-test-{}.pdf", std::process::id()));
        std::fs::write(&path, simple_doc("from disk")).unwrap();
        let doc = AsyncDocument::open(&path).await.unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!(doc.version(), (1, 7));
    }

    use pdfboss_core::{ObjRef, Object};

    #[tokio::test]
    async fn objects_match_the_sync_document() {
        for data in [simple_doc("objects"), multi_page_doc(&["a", "b"])] {
            let sync_doc = pdfboss_core::Document::load(data.clone()).unwrap();
            let doc = AsyncDocument::from_bytes(data).await.unwrap();
            for num in 1..=8u32 {
                let r = ObjRef { num, gen: 0 };
                match sync_doc.get(r) {
                    Ok(expected) => {
                        assert_eq!(doc.get_object(r).await.unwrap(), expected, "object {num}")
                    }
                    Err(_) => assert!(doc.get_object(r).await.is_err(), "object {num}"),
                }
            }
        }
    }

    #[tokio::test]
    async fn compressed_objects_are_fetched_from_their_container() {
        let (dict, payload) = pdfboss_testkit::objstm_payload(&[
            (1, "<< /Type /Catalog /Pages 2 0 R >>"),
            (5, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"),
        ]);
        let mut b = pdfboss_testkit::PdfBuilder::new();
        b.stream(6, &dict, &payload);
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>",
        );
        b.stream(4, "", b"BT (compressed) Tj ET");
        let data = b.build_xref_stream(1);
        let sync_doc = pdfboss_core::Document::load(data.clone()).unwrap();
        let doc = AsyncDocument::from_bytes(data).await.unwrap();
        let font = doc.get_object(ObjRef { num: 5, gen: 0 }).await.unwrap();
        assert_eq!(font, sync_doc.get(ObjRef { num: 5, gen: 0 }).unwrap());
        assert_eq!(
            font.as_dict()
                .and_then(|d| d.get_name("BaseFont"))
                .map(|n| n.0.as_str()),
            Some("Helvetica")
        );
        let catalog = doc.get_object(ObjRef { num: 1, gen: 0 }).await.unwrap();
        assert_eq!(catalog, sync_doc.get(ObjRef { num: 1, gen: 0 }).unwrap());
    }

    #[tokio::test]
    async fn indirect_stream_length_triggers_one_extra_fetch() {
        let mut b = pdfboss_testkit::PdfBuilder::new();
        b.object(1, "<< /Type /Catalog >>");
        b.object(4, "<< /Length 7 0 R >>\nstream\nBT ET\nendstream");
        b.object(7, "5");
        let data = b.build(1);
        let sync_doc = pdfboss_core::Document::load(data.clone()).unwrap();
        let doc = AsyncDocument::from_bytes(data).await.unwrap();
        let stream = doc.get_object(ObjRef { num: 4, gen: 0 }).await.unwrap();
        assert_eq!(stream, sync_doc.get(ObjRef { num: 4, gen: 0 }).unwrap());
        assert_eq!(stream.as_stream().unwrap().data, b"BT ET");
    }

    #[tokio::test]
    async fn objects_larger_than_the_initial_window_grow_until_complete() {
        let mut b = pdfboss_testkit::PdfBuilder::new();
        b.object(1, "<< /Type /Catalog >>");
        let big = vec![b'q'; 5000];
        b.stream(4, "", &big);
        let doc = AsyncDocument::from_bytes(b.build(1)).await.unwrap();
        let object = doc.get_object(ObjRef { num: 4, gen: 0 }).await.unwrap();
        assert_eq!(object.as_stream().unwrap().data, big);
    }

    /// A `Backend` wrapper that records the cumulative bytes yielded by
    /// `read_at`, so a test can assert a fetch loop stayed bounded instead
    /// of growing to (or past) the size of a very large file.
    struct RecordingBackend {
        inner: MemBackend,
        bytes_read: Arc<std::sync::atomic::AtomicU64>,
    }

    impl Backend for RecordingBackend {
        fn len(&self) -> BoxFuture<'_, std::io::Result<u64>> {
            self.inner.len()
        }

        fn read_at<'a>(
            &'a self,
            offset: u64,
            buf: &'a mut [u8],
        ) -> BoxFuture<'a, std::io::Result<usize>> {
            Box::pin(async move {
                let n = self.inner.read_at(offset, buf).await?;
                self.bytes_read
                    .fetch_add(n as u64, std::sync::atomic::Ordering::SeqCst);
                Ok(n)
            })
        }
    }

    /// Simulates a corrupt xref entry -- an offset that does not point at
    /// any real object -- inside a file comfortably larger than
    /// `MAX_GROWTH_WINDOW`. `PdfBuilder::build` always places the xref
    /// table and trailer immediately after the last object (so `find_tail`
    /// can find `startxref` near the true end of file), so the huge
    /// garbage span is assembled by hand here, positioned *before* a
    /// normal, valid trailer rather than through the builder.
    ///
    /// Without the cap, `parse_in_file`'s doubling window would grow all
    /// the way to EOF chasing this offset, reading (and, since each
    /// doubling re-fetches from `offset`, re-reading) most of a 300+ MiB
    /// file for one bogus object -- exactly the amplification
    /// `MAX_GROWTH_WINDOW` exists to bound.
    // Covers ISO 32000-1 Annex C.3.
    #[tokio::test]
    async fn corrupt_offset_in_a_huge_file_errors_within_the_growth_cap_instead_of_reading_to_eof()
    {
        let header = b"%PDF-1.7\n".to_vec();
        let obj1 = b"1 0 obj\n<< /Type /Catalog >>\nendobj\n".to_vec();
        let obj1_offset = header.len() as u64;

        let mut data = header;
        data.extend_from_slice(&obj1);

        // `]` can never open a valid `N G obj` header, so the parse fails
        // immediately at every window size -- the loop keeps regrowing the
        // window uselessly, exactly like a truly corrupt offset would,
        // rather than eventually completing on a bigger read.
        let garbage_offset = data.len() as u64;
        let garbage_len = MAX_GROWTH_WINDOW as usize + 32 * 1024 * 1024;
        data.resize(data.len() + garbage_len, b']');

        let xref_offset = data.len();
        data.extend_from_slice(b"xref\n0 2\n");
        data.extend_from_slice(b"0000000000 65535 f\r\n");
        data.extend_from_slice(format!("{obj1_offset:010} {:05} n\r\n", 0).as_bytes());
        data.extend_from_slice(b"trailer\n<< /Size 2 /Root 1 0 R >>\n");
        data.extend_from_slice(format!("startxref\n{xref_offset}\n%%EOF\n").as_bytes());

        let bytes_read = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let backend = RecordingBackend {
            inner: MemBackend::from(data),
            bytes_read: Arc::clone(&bytes_read),
        };
        let doc = AsyncDocument::with_backend(backend)
            .await
            .expect("a valid one-object catalog with no /Pages still opens");

        let mut chain = Vec::new();
        let err = doc
            .parse_in_file(garbage_offset, &mut chain)
            .await
            .expect_err("a run of `]` bytes must never parse as an object");
        assert!(
            err.to_string().contains(&garbage_offset.to_string()),
            "error does not name the offending offset: {err}"
        );

        // A doubling loop capped at `MAX_GROWTH_WINDOW` reads at most
        // roughly 2x the cap across all its attempts (each attempt
        // re-fetches from `offset` rather than accumulating). Anywhere
        // near the file's true size (well over 300 MiB) would mean the
        // cap did not apply and the loop ran all the way to EOF instead.
        let total = bytes_read.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            total < 3 * MAX_GROWTH_WINDOW,
            "read {total} bytes chasing one bogus offset -- the growth cap did not bound it"
        );
    }

    #[tokio::test]
    async fn resolve_mirrors_sync_lenient_semantics() {
        let mut b = pdfboss_testkit::PdfBuilder::new();
        b.object(1, "<< /Type /Catalog >>");
        b.object(6, "6 0 R");
        let doc = AsyncDocument::from_bytes(b.build(1)).await.unwrap();
        let missing = Object::Ref(ObjRef { num: 99, gen: 0 });
        assert_eq!(doc.resolve(&missing).await.unwrap(), Object::Null);
        let loops = Object::Ref(ObjRef { num: 6, gen: 0 });
        assert!(matches!(
            doc.resolve(&loops).await,
            Err(Error::Core(pdfboss_core::Error::CircularReference(6)))
        ));
        // Generation mismatch is tolerated (lenient), like the sync model.
        let catalog = doc.get_object(ObjRef { num: 1, gen: 7 }).await.unwrap();
        assert!(catalog.as_dict().is_some());
    }

    #[tokio::test]
    async fn decode_stream_matches_sync_stream_data() {
        let data = simple_doc("stream parity");
        let sync_doc = pdfboss_core::Document::load(data.clone()).unwrap();
        let doc = AsyncDocument::from_bytes(data).await.unwrap();
        let object = doc.get_object(ObjRef { num: 4, gen: 0 }).await.unwrap();
        let stream = object.as_stream().unwrap();
        assert_eq!(
            doc.decode_stream(stream).await.unwrap(),
            sync_doc.stream_data(stream).unwrap()
        );
    }

    #[tokio::test]
    async fn read_span_returns_raw_file_bytes() {
        let data = simple_doc("raw bytes");
        let doc = AsyncDocument::from_bytes(data.clone()).await.unwrap();
        let slice = doc.read_span(Span { start: 0, end: 8 }).await.unwrap();
        assert_eq!(slice, b"%PDF-1.7");
        // Spans are clamped to the file length, which is also public.
        let file_len = data.len() as u64;
        assert_eq!(doc.file_len(), file_len);
        let tail = doc
            .read_span(Span {
                start: file_len - 6,
                end: file_len + 50,
            })
            .await
            .unwrap();
        assert_eq!(tail, b"%%EOF\n");
        assert!(doc
            .read_span(Span {
                start: file_len + 1,
                end: file_len + 2
            })
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn metadata_matches_the_sync_document() {
        let mut b = pdfboss_testkit::PdfBuilder::new().trailer_extra("/Info 6 0 R");
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [] /Count 0 >>");
        // /Title is UTF-16BE with BOM; /Author is a plain string.
        b.object(6, "<< /Title <FEFF00480151> /Author (plain author) >>");
        let data = b.build(1);
        let sync_doc = pdfboss_core::Document::load(data.clone()).unwrap();
        let doc = AsyncDocument::from_bytes(data).await.unwrap();
        let meta = doc.metadata().await.unwrap();
        assert_eq!(meta, sync_doc.metadata());
        assert_eq!(meta.title.as_deref(), Some("H\u{151}"));
        assert_eq!(meta.author.as_deref(), Some("plain author"));
        assert_eq!(meta.subject, None);
    }

    #[tokio::test]
    async fn metadata_without_info_is_all_none() {
        let doc = AsyncDocument::from_bytes(simple_doc("x")).await.unwrap();
        assert_eq!(
            doc.metadata().await.unwrap(),
            pdfboss_core::Metadata::default()
        );
    }

    #[tokio::test]
    async fn page_count_matches_the_sync_document() {
        for (data, expected) in [
            (simple_doc("one"), 1usize),
            (multi_page_doc(&["a", "b", "c"]), 3usize),
        ] {
            let sync_doc = pdfboss_core::Document::load(data.clone()).unwrap();
            let doc = AsyncDocument::from_bytes(data).await.unwrap();
            assert_eq!(doc.page_count(), expected);
            assert_eq!(doc.page_count(), sync_doc.page_count());
        }
    }

    // Covers ISO 32000-1 §14.9.2.3.
    #[tokio::test]
    async fn pages_share_the_catalog_language() {
        let mut b = pdfboss_testkit::PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R /Lang 5 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>");
        b.object(3, "<< /Type /Page /Parent 2 0 R >>");
        b.object(4, "<< /Type /Page /Parent 2 0 R >>");
        b.object(5, "<FEFF00640065>");
        let doc = AsyncDocument::from_bytes(b.build(1)).await.unwrap();
        let first = doc.page(0).unwrap();
        let second = doc.page(1).unwrap();
        assert_eq!(first.document_language(), Some("de"));
        assert!(std::ptr::eq(
            first.document_language().unwrap(),
            second.document_language().unwrap()
        ));
    }

    #[tokio::test]
    async fn page_records_carry_inherited_resources_and_refs() {
        let mut b = pdfboss_testkit::PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(
            2,
            "<< /Type /Pages /Kids [3 0 R] /Count 1 \
             /Resources << /Font << /F1 5 0 R >> >> >>",
        );
        b.object(3, "<< /Type /Page /Parent 2 0 R >>");
        b.object(5, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
        let doc = AsyncDocument::from_bytes(b.build(1)).await.unwrap();
        assert_eq!(doc.page_count(), 1);
        let record = doc.page_record(0).unwrap();
        assert_eq!(record.r, Some(ObjRef { num: 3, gen: 0 }));
        assert!(
            record.resources.get("Font").is_some(),
            "inherited resources"
        );
        assert!(doc.page_record(1).is_none());
    }

    #[tokio::test]
    async fn kids_cycle_truncates_without_hanging() {
        let mut b = pdfboss_testkit::PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        // 2 → 3 → {4, back to 2}: the back-edge must be ignored.
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(3, "<< /Type /Pages /Kids [4 0 R 2 0 R] /Count 1 >>");
        b.object(4, "<< /Type /Page /Parent 3 0 R /MediaBox [0 0 100 100] >>");
        let doc = AsyncDocument::from_bytes(b.build(1)).await.unwrap();
        assert_eq!(doc.page_count(), 1, "cycle back-edge yields no extra pages");
    }

    #[tokio::test]
    async fn page_count_is_the_flattened_length() {
        // The tree declares five pages but supplies one kid. The async
        // document always flattens at open and reports that length, as the
        // sync document does.
        let mut b = pdfboss_testkit::PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 5 >>");
        b.object(3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>");
        let doc = AsyncDocument::from_bytes(b.build(1)).await.unwrap();
        assert_eq!(doc.page_count(), 1);
    }

    #[tokio::test]
    async fn encrypted_documents_are_rejected_at_open() {
        // The dummy /U entry cannot verify under the empty user password, so
        // this stands in for a genuinely password-protected file: the open
        // must decline rather than decrypt with a wrong key.
        let mut b = pdfboss_testkit::PdfBuilder::new().trailer_extra("/Encrypt 9 0 R");
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [] /Count 0 >>");
        b.object(
            9,
            "<< /Filter /Standard /V 1 /R 2 /O (dummydummydummydummydummydummyd) \
             /U (dummydummydummydummydummydummyd) /P -3904 >>",
        );
        let data = b.build(1);
        assert!(
            matches!(
                AsyncDocument::from_bytes(data).await,
                Err(Error::Core(pdfboss_core::Error::Encrypted))
            ),
            "an encrypted document must be rejected at open, not opened with garbage reads"
        );
    }
}
