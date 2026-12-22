//! Font loading from a page's `/Font` resource dictionary: simple fonts
//! (byte codes, `/Encoding` + `/Differences`, `/Widths`) and Type0/CID
//! fonts (`/Encoding` CMap code splitting and code-to-CID, `/ToUnicode`
//! plus the collection's own CID-to-Unicode, descendant `/W` + `/DW` and
//! the vertical `/W2` + `/DW2`).

use crate::cmap::ToUnicode;
use crate::sfnt;
use crate::FontStretch;
use pdfboss_core::cmap::{cid_to_unicode, type0_encoding, CidCmap, CidToUnicode};
use pdfboss_core::{decoded_stream_data_with, AsyncObjectSource, Dict, FastMap, Object};
use pdfboss_encoding as encodings;
use std::sync::Arc;

/// One character code split out of a show string: its value and how many
/// bytes it occupied (two codes with equal values but different widths are
/// different codes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharCode {
    pub code: u32,
    pub len: u8,
}

/// One show string's codes, yielded in order; built by [`Font::codes_in`].
pub(crate) struct Codes<'f> {
    bytes: &'f [u8],
    pos: usize,
    split: Split<'f>,
}

/// How the active font splits a show string into codes.
#[derive(Clone, Copy)]
enum Split<'f> {
    /// One byte per code (simple fonts).
    Single,
    /// The `/Encoding` CMap's codespaces (Type0 fonts with one).
    Codespaces(&'f CidCmap),
    /// Two bytes per code, a trailing odd byte its own code.
    Pairs,
}

impl Iterator for Codes<'_> {
    type Item = CharCode;

    fn next(&mut self) -> Option<CharCode> {
        let rest = &self.bytes[self.pos..];
        let first = *rest.first()?;
        let (code, len) = match self.split {
            Split::Single => (u32::from(first), 1),
            Split::Codespaces(cmap) => cmap.code_at(self.bytes, self.pos),
            Split::Pairs => match rest.get(1) {
                Some(&second) => (u32::from(u16::from_be_bytes([first, second])), 2),
                None => (u32::from(first), 1),
            },
        };
        self.pos += usize::from(len);
        Some(CharCode { code, len })
    }
}

/// The descriptor `/StemV` (glyph-space units) at which a face reads as
/// bold. Regular text faces report dominant vertical stems up to ~110 and
/// bold faces from ~140, so the cut sits in the gap between the clusters.
const BOLD_STEM_WIDTH: f64 = 120.0;
/// The `/StemV` beyond which the value is not a stem width at all. The
/// blackest display faces stay under ~250; producers that write 346 on
/// Arial or 900 on an unnamed CID font wrote a number, not a measurement,
/// and it says nothing about weight.
const BOLD_STEM_MAX: f64 = 300.0;

/// A loaded font: everything needed to decode show-string bytes to
/// Unicode and to advance the text position.
pub struct Font {
    /// True for simple (1-byte-code) fonts; false for Type0/CID fonts,
    /// whose code widths the `/Encoding` CMap decides (two bytes when
    /// there is none).
    pub simple: bool,
    /// `/ToUnicode` CMap when present — the highest-priority mapping,
    /// keyed by character code.
    to_unicode: Option<ToUnicode>,
    /// The Type0 `/Encoding` CMap: code splitting and code-to-CID.
    /// `None` for simple fonts and for the Identity assumption.
    cmap: Option<Arc<CidCmap>>,
    /// The character collection's CID-to-Unicode mapping (from
    /// `/CIDSystemInfo`), consulted for codes `/ToUnicode` misses.
    cid_to_unicode: Option<Arc<CidToUnicode>>,
    /// False when the Type0 `/Encoding` named a CMap that did not resolve
    /// (or was absent), so the code==CID reading is a guess rather than
    /// what the file states.
    pub encoding_known: bool,
    /// Writing mode 1: shown text advances downward by [`Font::vwidth`].
    pub vertical: bool,
    /// Per-code Unicode from the `/Encoding` base table plus
    /// `/Differences` (simple fonts only).
    encoding: Option<Box<[Option<Decoded>; 256]>>,
    /// Explicit widths in glyph-space units (1/1000 em), keyed by code for
    /// simple fonts and by CID for Type0 (`/W`).
    widths: FastMap<u32, f32>,
    /// Width used for codes without an explicit entry.
    default_width: f32,
    /// Vertical displacements (`/W2` w1, negative for downward), keyed by
    /// CID.
    vwidths: FastMap<u32, f32>,
    /// `/DW2`'s displacement, default -1000 (ISO 32000-1 §9.7.4.3).
    default_vwidth: f32,
    /// The code that triggers word spacing (single-byte code 32).
    space_code: Option<u32>,
    /// The font states no `/Encoding`, but its embedded program advertises a
    /// Microsoft `cmap` — so codes StandardEncoding leaves undefined are read
    /// as WinAnsiEncoding. See [`Font::decode_into`] for why that evidence is
    /// required rather than assumed.
    winansi_high_codes: bool,
    /// Style evidence for extraction: the FontDescriptor's Flags/FontWeight/
    /// ItalicAngle when present (ISO 32000-1 §9.8.1, Table 123), with
    /// BaseFont-name substrings as fallback.
    pub bold: bool,
    pub italic: bool,
    /// `/BaseFont` verbatim — subset prefix included — falling back to the
    /// FontDescriptor's `/FontName`; empty when the file states neither.
    pub base_name: String,
    /// Upper edge of the em box in per-mille units: `/Ascent`, else the
    /// `/FontBBox` top, else `/CapHeight`, else 800.
    pub ascent: f32,
    /// Lower edge of the em box in per-mille units, never positive:
    /// `/Descent`, else the `/FontBBox` bottom, else -200.
    pub descent: f32,
    /// FontDescriptor `/Flags` FixedPitch (ISO 32000-1 Table 123 bit 1).
    pub monospace: bool,
    /// FontDescriptor `/Flags` Serif (ISO 32000-1 Table 123 bit 2).
    pub serif: bool,
    /// FontDescriptor `/FontFamily` (ISO 32000-1 Table 122), a byte string
    /// decoded as a text string; empty when absent.
    pub family: String,
    /// FontDescriptor `/FontStretch` (ISO 32000-1 Table 122); `None` when
    /// absent or not one of the table's names.
    pub stretch: Option<FontStretch>,
    /// FontDescriptor `/FontWeight` (ISO 32000-1 Table 122) as written;
    /// `None` when absent or not a number.
    pub weight: Option<f32>,
}

/// Everything [`Font::style`] reads in one descriptor pass: the font's
/// stated name, the weight/slant evidence, and the vertical metrics
/// extraction turns into span boxes.
struct Style {
    name: String,
    bold: bool,
    italic: bool,
    ascent: f32,
    descent: f32,
    monospace: bool,
    serif: bool,
    family: String,
    stretch: Option<FontStretch>,
    weight: Option<f32>,
}

/// One `/Encoding` table cell. Base-table entries and most `/Differences`
/// names decode to one scalar; AGL underscore ligatures (`f_i`, `T_h`) and
/// multi-group `uniXXXX` names decode to several.
#[derive(Clone)]
enum Decoded {
    Char(char),
    Text(Box<str>),
}

impl Decoded {
    /// Keeps the common single-scalar case on the allocation-free path.
    fn from_text(text: String) -> Decoded {
        let mut chars = text.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => Decoded::Char(c),
            _ => Decoded::Text(text.into_boxed_str()),
        }
    }
}

/// What a code reads as when a Type 1 program's own encoding names `name`
/// there: the name's text, or U+FFFD for a name nothing resolves. A code
/// the program maps to `.notdef` draws nothing and stays unmapped.
fn program_glyph(name: &str) -> Option<Decoded> {
    if name == ".notdef" {
        return None;
    }
    let decoded = encodings::glyph_to_text(name)
        .map(Decoded::from_text)
        .unwrap_or(Decoded::Char('\u{FFFD}'));
    Some(decoded)
}

/// The one code WinAnsiEncoding assigns to the bullet. Its unused codes
/// also name the bullet, but only in a font that declares the encoding
/// (ISO 32000-1 Annex D.2), not in one guessed to use it.
const WIN_ANSI_BULLET: u8 = 0x95;

/// Resolves `dict[key]`, treating resolution failures and `null` as absent.
///
/// Internal functions borrow their source rather than owning it: they
/// are helpers reached from an entry point that already owns one, and the
/// `'static` question is settled at that boundary. See
/// `pdfboss_core::source`'s "Signing a shared algorithm".
async fn rv<S: AsyncObjectSource>(src: &S, dict: &Dict, key: &str) -> Option<Object> {
    let obj = dict.get(key)?;
    let resolved = src.resolve(obj).await.ok()?;
    (!resolved.is_null()).then_some(resolved)
}

/// The family class and subclass from OS/2 sFamilyClass, followed by
/// the ten PANOSE classification bytes (ISO 32000-1 §9.8.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CidPanose {
    pub family_class: u8,
    pub family_subclass: u8,
    pub classification: [u8; 10],
}

impl CidPanose {
    async fn read<S: AsyncObjectSource>(src: &S, descriptor: &Dict) -> Option<Self> {
        let Object::Dict(style) = rv(src, descriptor, "Style").await? else {
            return None;
        };
        let value = rv(src, &style, "Panose").await?;
        let [family_class, family_subclass, classification @ ..]: [u8; 12] =
            value.as_str_bytes()?.try_into().ok()?;
        Some(Self {
            family_class,
            family_subclass,
            classification,
        })
    }
}

/// CIDFont descriptor entries (ISO 32000-1 §9.8.3, Table 124). Read on
/// request so ordinary text extraction need not fetch the subset stream.
#[derive(Debug, Clone, PartialEq)]
pub struct CidFontDescriptor {
    /// The font's /Lang name, independent of the document's text language.
    pub lang: Option<crate::LanguageTag>,
    /// The /Style dictionary's binary /Panose string.
    pub panose: Option<CidPanose>,
    /// Decoded /CIDSet bits, when the font declares a readable set.
    pub cid_set: Option<Vec<u8>>,
    /// Font-wide numeric metrics and /FontBBox, with references resolved.
    pub metrics: Dict,
    /// /FD class names mapped to just the metrics each class overrides.
    pub fd: Dict,
}

impl CidFontDescriptor {
    /// Follows a resolved Type 0 font's /DescendantFonts to its CIDFont's
    /// /FontDescriptor (ISO 32000-1 §9.7.4.1 and §9.8.3.1).
    pub async fn from_type0<S: AsyncObjectSource>(src: S, font: &Dict) -> Option<Self> {
        let descendant = Font::load_descendant(&src, font).await?;
        let Object::Dict(descriptor) = rv(&src, &descendant, "FontDescriptor").await? else {
            return None;
        };
        Some(Self::from_descriptor(src, &descriptor).await)
    }

    /// Reads a resolved /FontDescriptor dictionary. A malformed optional
    /// entry does not discard its siblings (ISO 32000-1 §9.8.3.1).
    pub async fn from_descriptor<S: AsyncObjectSource>(src: S, descriptor: &Dict) -> Self {
        let lang = rv(&src, descriptor, "Lang")
            .await
            .and_then(|o| crate::LanguageTag::parse(&o.as_name()?.0));
        let panose = CidPanose::read(&src, descriptor).await;
        let cid_set = match rv(&src, descriptor, "CIDSet").await {
            Some(Object::Stream(stream)) => decoded_stream_data_with(&src, &stream).await.ok(),
            _ => None,
        };
        let metrics = Self::read_metrics(&src, descriptor).await;
        let mut fd = Dict::new();
        if let Some(Object::Dict(classes)) = rv(&src, descriptor, "FD").await {
            for (name, value) in classes.iter() {
                if let Ok(Object::Dict(class)) = src.resolve(value).await {
                    let overrides = Self::read_metrics(&src, &class).await;
                    fd.insert(name.clone(), Object::Dict(overrides));
                }
            }
        }
        Self {
            lang,
            panose,
            cid_set,
            metrics,
            fd,
        }
    }

    /// ISO 32000-1 §9.8.3.1: CID 0 is the high bit of byte 0. A missing
    /// or unreadable /CIDSet leaves membership unknown, not false.
    pub fn contains_cid(&self, cid: u16) -> Option<bool> {
        let bits = self.cid_set.as_ref()?;
        Some(
            bits.get(usize::from(cid / 8))
                .is_some_and(|b| b & (0x80 >> (cid % 8)) != 0),
        )
    }

    /// Looks up a metric by glyph class and key (without leading slashes).
    /// The caller identifies the collection-specific class, e.g. Proportional.
    /// Only that class can override the default (ISO 32000-1 §9.8.3.3, Table 125).
    pub fn metric(&self, class: &str, key: &str) -> Option<&Object> {
        self.fd
            .get_dict(class)
            .and_then(|d| d.get(key))
            .or_else(|| self.metrics.get(key))
    }

    /// ISO 32000-1 §9.8.3.3: /FD entries are metrics only. Never follow
    /// font programs or nested /FD entries as class overrides.
    async fn read_metrics<S: AsyncObjectSource>(src: &S, descriptor: &Dict) -> Dict {
        let mut metrics = Dict::new();
        for key in [
            "ItalicAngle",
            "Ascent",
            "Descent",
            "Leading",
            "CapHeight",
            "XHeight",
            "StemV",
            "StemH",
            "AvgWidth",
            "MaxWidth",
            "MissingWidth",
        ] {
            if let Some(value) = rv(src, descriptor, key).await {
                if value.as_f64().is_some_and(f64::is_finite) {
                    metrics.insert(pdfboss_core::Name(key.into()), value);
                }
            }
        }
        if let Some(edges) = Font::font_bbox(src, descriptor).await {
            metrics.insert(
                pdfboss_core::Name("FontBBox".into()),
                Object::Array(edges.map(Object::Real).into()),
            );
        }
        metrics
    }
}

impl Font {
    /// A last-resort font for missing or unloadable font resources:
    /// 1-byte codes, StandardEncoding fallback, width 500.
    pub fn fallback() -> Font {
        Font {
            simple: true,
            to_unicode: None,
            cmap: None,
            cid_to_unicode: None,
            encoding_known: true,
            vertical: false,
            encoding: None,
            widths: FastMap::default(),
            default_width: 500.0,
            vwidths: FastMap::default(),
            default_vwidth: -1000.0,
            space_code: Some(32),
            winansi_high_codes: false,
            bold: false,
            italic: false,
            base_name: String::new(),
            ascent: 800.0,
            descent: -200.0,
            monospace: false,
            serif: false,
            family: String::new(),
            stretch: None,
            weight: None,
        }
    }

    /// Loads a font from its (resolved) font dictionary. Lenient: anything
    /// missing or malformed degrades to defaults rather than failing.
    ///
    /// Covers ISO 32000-1 §9.5, §9.6.2.3 and §9.7.6.1.
    pub async fn load<S: AsyncObjectSource>(src: &S, dict: &Dict) -> Font {
        let subtype = rv(src, dict, "Subtype").await;
        let is_type0 = subtype
            .as_ref()
            .and_then(|o| o.as_name())
            .is_some_and(|n| n.0 == "Type0");
        let to_unicode = Font::load_to_unicode(src, dict).await;
        if is_type0 {
            Font::load_type0(src, dict, to_unicode).await
        } else {
            Font::load_simple(src, dict, to_unicode).await
        }
    }

    /// Reads and parses `/ToUnicode`, treating an empty CMap as absent so that
    /// the lower-priority mappings still get their chance. Fetched through the
    /// checked fetch, not raw `stream_data`: a CMap whose trailing `/Filter`
    /// is an image codec holds a passthrough codestream, and token-scanning
    /// one yields an empty — or in principle a bogus — mapping.
    ///
    /// Covers ISO 32000-1 §14.8.2.4.2.
    async fn load_to_unicode<S: AsyncObjectSource>(src: &S, dict: &Dict) -> Option<ToUnicode> {
        let obj = rv(src, dict, "ToUnicode").await?;
        let data = decoded_stream_data_with(src, obj.as_stream()?).await.ok()?;
        let cmap = ToUnicode::parse(&data);
        (!cmap.is_empty()).then_some(cmap)
    }

    /// Splits a show-string into character codes as a list (test helper;
    /// lib code iterates [`Font::codes_in`] to avoid the allocation).
    #[cfg(test)]
    pub fn codes(&self, bytes: &[u8]) -> Vec<CharCode> {
        self.codes_in(bytes).collect()
    }

    /// Splits a show-string into character codes: one byte each for simple
    /// fonts, the `/Encoding` CMap's codespaces for Type0 fonts with one,
    /// and two bytes otherwise (a trailing odd byte becomes its own code).
    /// An iterator because the show loop reads each code once — the hottest
    /// operator on a text page never pays a per-string list allocation.
    pub(crate) fn codes_in<'f>(&'f self, bytes: &'f [u8]) -> Codes<'f> {
        let split = if self.simple {
            Split::Single
        } else if let Some(cmap) = self.cmap.as_deref() {
            Split::Codespaces(cmap)
        } else {
            Split::Pairs
        };
        Codes {
            bytes,
            pos: 0,
            split,
        }
    }

    /// The CID a code selects in the descendant font: through the
    /// `/Encoding` CMap when there is one (unmapped codes are CID 0, the
    /// notdef), the code itself otherwise (simple fonts and Identity).
    fn cid(&self, cc: CharCode) -> u32 {
        match &self.cmap {
            Some(cmap) => cmap.cid(cc.code, cc.len).unwrap_or(0),
            None => cc.code,
        }
    }

    /// Decodes one code to Unicode as a fresh `String` (test helper; lib code
    /// uses [`Font::decode_into`] to avoid the per-glyph allocation).
    #[cfg(test)]
    pub fn decode(&self, code: u32) -> String {
        let mut out = String::new();
        let len = if self.simple { 1 } else { 2 };
        self.decode_into(CharCode { code, len }, &mut out);
        out
    }

    /// Decodes one code to Unicode, appending to `out`. Priority:
    /// `/ToUnicode`, then the `/Encoding`-derived table, then StandardEncoding,
    /// then WinAnsiEncoding for the codes StandardEncoding leaves undefined
    /// (simple fonts), then U+FFFD. The common single-glyph paths push one
    /// `char` with no allocation; only a multi-unit `/ToUnicode` mapping copies
    /// a string.
    ///
    /// # Why WinAnsiEncoding needs evidence before it is consulted
    ///
    /// A simple font carrying neither `/ToUnicode` nor `/Encoding` leaves the
    /// text with no mapping the file states outright, and ISO 32000-1 9.6.6.4
    /// sends the reader to the font program's own built-in encoding. For the
    /// subset TrueType fonts that dominate real documents that route stops
    /// short of Unicode: the `cmap` maps a code to a *glyph index*, and with a
    /// version 3.0 `post` table carrying no glyph names, nothing in the font
    /// says which character that glyph draws.
    ///
    /// What the program does say is which platform it was built for, and that
    /// is the whole basis for the guess made here. A Microsoft `cmap` subtable
    /// means the producer indexed the subset by Windows code points, so the
    /// codes StandardEncoding leaves undefined — 0x80 to 0x9F, where Windows
    /// documents keep their curly quotes and dashes — are WinAnsiEncoding's.
    ///
    /// Absent that evidence the guess is not made, because measuring it against
    /// a 259-file corpus showed it is a coin flip: of the documents it changed,
    /// it read some degree signs and apostrophes correctly and turned a
    /// Macintosh-encoded bulletin's apostrophes into `Õ` and its em dashes into
    /// `Ñ`, and four documents' Symbol and dingbat fonts into thorns and
    /// slashed Os. Every one of those fonts was **non-embedded** — the file
    /// offered nothing to read — so requiring a font program is what separates
    /// the case with evidence from the case without it. U+FFFD is the worse
    /// answer only when something better is actually known.
    ///
    /// Even with the evidence this only ever fills gaps: it is reached solely
    /// for codes StandardEncoding leaves undefined, so no mapping that already
    /// resolved can change.
    ///
    /// # Why this is `#[inline]`
    ///
    /// This and the two accessors below run once per character code — tens of
    /// thousands of times per page of text — and converting font *loading* to
    /// `async fn` cost 4.9% on `extract_text_warm_500_lines` without adding any
    /// work to this path: that page loads exactly one font. The regression was
    /// codegen fallout, and asking for these three back explicitly recovers
    /// about 1.9% of it. Measured by interleaved A/B runs of prebuilt
    /// benchmark binaries, which is the only method this machine's drift permits.
    ///
    /// Covers ISO 32000-1 §14.8.2.4, §14.8.2.4.2 and §9.10.2.
    #[inline]
    pub fn decode_into(&self, cc: CharCode, out: &mut String) {
        let code = cc.code;
        if let Some(c) = self.to_unicode.as_ref() {
            if let Some(s) = c.lookup(code) {
                out.push_str(&s);
                return;
            }
        }
        if !self.simple {
            if let Some(c) = self.collection_unicode(cc) {
                out.push(c);
                return;
            }
        }
        if self.simple {
            if let Ok(byte) = u8::try_from(code) {
                match self.encoding.as_ref().map(|t| &t[byte as usize]) {
                    Some(Some(Decoded::Char(c))) => {
                        out.push(*c);
                        return;
                    }
                    Some(Some(Decoded::Text(s))) => {
                        out.push_str(s);
                        return;
                    }
                    _ => {}
                }
                let fallback = encodings::standard(byte).or_else(|| {
                    self.winansi_high_codes
                        .then(|| encodings::win_ansi(byte))
                        .flatten()
                        .filter(|&c| c != '\u{2022}' || byte == WIN_ANSI_BULLET)
                });
                if let Some(c) = fallback {
                    out.push(c);
                    return;
                }
            }
        }
        out.push('\u{FFFD}');
    }

    /// The character collection's Unicode for the CID `cc` selects, when
    /// the collection is known. The deepest `usecmap` layer answers first:
    /// a vertical CMap only swaps in rotated-variant CIDs — presentation
    /// forms to the collection's Unicode mapping, when it knows them at
    /// all — while its horizontal base names the character itself.
    ///
    /// Covers ISO 32000-1 §9.10.2.
    fn collection_unicode(&self, cc: CharCode) -> Option<char> {
        let inv = self.cid_to_unicode.as_ref()?;
        let Some(cmap) = &self.cmap else {
            return inv.lookup(cc.code); // Identity: the code is the CID
        };
        let mut layers = Vec::new();
        let mut layer = Some(cmap);
        while let Some(l) = layer {
            layers.push(l);
            layer = l.parent();
        }
        layers
            .iter()
            .rev()
            .find_map(|l| l.cid(cc.code, cc.len).and_then(|cid| inv.lookup(cid)))
    }

    /// Glyph-space width (1/1000 em) of `cc` — `/W` and `/DW` key on the
    /// CID, so the code maps first. `#[inline]` for the reason given on
    /// [`Font::decode_into`].
    #[inline]
    pub fn width(&self, cc: CharCode) -> f32 {
        self.widths
            .get(&self.cid(cc))
            .copied()
            .unwrap_or(self.default_width)
    }

    /// Glyph-space vertical displacement (1/1000 em, negative downward) of
    /// `cc`, from `/W2` keyed by CID, else `/DW2`.
    pub fn vwidth(&self, cc: CharCode) -> f32 {
        self.vwidths
            .get(&self.cid(cc))
            .copied()
            .unwrap_or(self.default_vwidth)
    }

    /// True when showing `cc` applies word spacing (`Tw`): the single-byte
    /// code 32 (ISO 32000-1 §9.3.3 — a 2-byte code with value 32 is not a
    /// space). `#[inline]` for the reason given on [`Font::decode_into`].
    #[inline]
    pub fn is_space(&self, cc: CharCode) -> bool {
        self.space_code == Some(cc.code) && cc.len == 1
    }

    /// Whether `/BaseFont` names a face whose glyphs are pictures rather than
    /// letters, for which no byte-to-character encoding means anything.
    ///
    /// The name is matched on its family part: a subset prefix (six capitals
    /// and a plus sign, ISO 32000-1 9.6.4) and any `,Bold` style suffix are
    /// stripped first, so `JOGDGG+Wingdings` and `Symbol,Italic` both match.
    async fn is_picture_font<S: AsyncObjectSource>(src: &S, dict: &Dict) -> bool {
        /// Families whose code points index a picture set. Anything absent
        /// from this list is treated as text, which is the safe direction:
        /// the worst case is a code that stays U+FFFD.
        const PICTURE_FAMILIES: [&str; 7] = [
            "symbol",
            "zapfdingbats",
            "dingbats",
            "wingdings",
            "wingdings2",
            "wingdings3",
            "webdings",
        ];
        match Font::base_family(src, dict).await {
            Some(family) => PICTURE_FAMILIES.contains(&family.as_str()),
            None => false,
        }
    }

    /// The family part of `/BaseFont`, lowercased: a subset prefix (six
    /// capitals and a plus sign, ISO 32000-1 9.6.4) and any `,Bold` or
    /// `-Bold` style suffix are stripped first.
    async fn base_family<S: AsyncObjectSource>(src: &S, dict: &Dict) -> Option<String> {
        let name = rv(src, dict, "BaseFont")
            .await
            .and_then(|o| o.as_name().map(|n| n.0.clone()))?;
        let family = name
            .split_once('+')
            .map_or(name.as_str(), |(prefix, rest)| {
                if prefix.len() == 6 && prefix.bytes().all(|b| b.is_ascii_uppercase()) {
                    rest
                } else {
                    name.as_str()
                }
            })
            .split(&[',', '-'][..])
            .next()
            .unwrap_or_default()
            .replace(' ', "")
            .to_ascii_lowercase();
        Some(family)
    }

    /// The built-in encoding of the two standard 14 faces that have one:
    /// Symbol's (Annex D.5) and ZapfDingbats' (Annex D.6), by `/BaseFont`
    /// family. Every other face has none the reader can know.
    ///
    /// Covers ISO 32000-1 Annex D.5 and Annex D.6.
    async fn standard_symbol_encoding<S: AsyncObjectSource>(
        src: &S,
        dict: &Dict,
    ) -> Option<fn(u8) -> Option<char>> {
        match Font::base_family(src, dict).await?.as_str() {
            "symbol" => Some(encodings::symbol),
            "zapfdingbats" | "dingbats" => Some(encodings::zapf_dingbats),
            _ => None,
        }
    }

    /// Bold/italic evidence for `dict` (whose `/BaseFont` is read directly):
    /// BaseFont name substrings first, then `descriptor_holder`'s own
    /// `/FontDescriptor` — the font's own dict for simple fonts, the
    /// already-resolved descendant dict for Type0 — refining the guess with
    /// `/Flags`, `/FontWeight`, and `/ItalicAngle` (ISO 32000-1 §9.8.1,
    /// Table 123).
    ///
    /// Covers ISO 32000-1 §14.8.2.4, §14.8.2.4.3 and §9.8.2.
    async fn style<S: AsyncObjectSource>(src: &S, dict: &Dict, descriptor_holder: &Dict) -> Style {
        let name = rv(src, dict, "BaseFont")
            .await
            .and_then(|o| o.as_name().map(|n| n.0.clone()))
            .unwrap_or_default();
        let mut style = Style {
            bold: name.contains("Bold"),
            italic: name.contains("Italic") || name.contains("Oblique"),
            name,
            ascent: 800.0,
            descent: -200.0,
            monospace: false,
            serif: false,
            family: String::new(),
            stretch: None,
            weight: None,
        };
        let Some(descriptor) = rv(src, descriptor_holder, "FontDescriptor")
            .await
            .and_then(|o| o.as_dict().cloned())
        else {
            return style;
        };
        if style.name.is_empty() {
            style.name = rv(src, &descriptor, "FontName")
                .await
                .and_then(|o| o.as_name().map(|n| n.0.clone()))
                .unwrap_or_default();
        }
        // A stated, nonzero /Ascent or /Descent wins. Without one, the
        // /FontBBox (Table 122: the smallest box enclosing every glyph)
        // gives an edge every glyph stays inside, which /CapHeight does not:
        // the math extension fonts of tectonic documents state /Ascent 0
        // /Descent 0, and their display integrals hang two em below the
        // baseline. A Type 3 font's box is in its own /FontMatrix glyph
        // space, which this crate does not read, so it is no evidence there.
        let type3 = rv(src, dict, "Subtype")
            .await
            .and_then(|o| o.as_name().map(|n| n.0 == "Type3"))
            .unwrap_or(false);
        let bbox = if type3 {
            None
        } else {
            Font::font_bbox_vertical(src, &descriptor).await
        };
        let ascent = match rv(src, &descriptor, "Ascent")
            .await
            .and_then(|o| o.as_f64())
        {
            Some(a) if a != 0.0 => Some(a as f32),
            _ => bbox.map(|(_, top)| top).filter(|top| *top > 0.0),
        };
        let ascent = match ascent {
            Some(a) => Some(a),
            None => rv(src, &descriptor, "CapHeight")
                .await
                .and_then(|o| o.as_f64())
                .filter(|c| *c != 0.0)
                .map(|c| c as f32),
        };
        if let Some(a) = ascent {
            style.ascent = a;
        }
        let descent = match rv(src, &descriptor, "Descent")
            .await
            .and_then(|o| o.as_f64())
            .filter(|d| *d != 0.0)
        {
            // Stated as negative (ISO 32000-1 Table 122); some producers
            // write the magnitude.
            Some(d) => Some(-(d as f32).abs()),
            None => bbox
                .map(|(bottom, _)| bottom)
                .filter(|bottom| *bottom <= 0.0),
        };
        if let Some(d) = descent {
            style.descent = d;
        }
        let mut bold = style.bold;
        let mut italic = style.italic;
        if let Some(flags) = rv(src, &descriptor, "Flags").await.and_then(|o| o.as_int()) {
            italic = italic || flags & (1 << 6) != 0; // Table 123 bit 7: Italic
            bold = bold || flags & (1 << 18) != 0; // Table 123 bit 19: ForceBold
            style.monospace = flags & 1 != 0; // Table 123 bit 1: FixedPitch
            style.serif = flags & 2 != 0; // Table 123 bit 2: Serif
        }
        let weight = rv(src, &descriptor, "FontWeight")
            .await
            .and_then(|o| o.as_f64());
        if let Some(weight) = weight {
            bold = bold || weight >= 600.0;
        }
        // Table 122: the family, stretch and weight a tagged-PDF consumer
        // reads off the descriptor (14.8.2.4.3); the family is a byte
        // string, read as a text string.
        style.weight = weight.map(|w| w as f32);
        style.family = rv(src, &descriptor, "FontFamily")
            .await
            .and_then(|o| {
                o.as_str_bytes()
                    .map(pdfboss_core::object::decode_text_string)
            })
            .unwrap_or_default();
        style.stretch = rv(src, &descriptor, "FontStretch")
            .await
            .and_then(|o| o.as_name().and_then(|n| FontStretch::from_name(&n.0)));
        // Table 122: StemV is the thickness of the dominant vertical stems.
        // Text faces stay under ~110 glyph-space units and bold faces start
        // around 140, so a thick stem marks bold fonts whose descriptors
        // carry neither a weight nor a telling name (URW's -Medi faces).
        // A stated weight or a name that states a non-bold weight outranks
        // the stem: design tools export junk stem widths on faces named
        // Regular or Roman, and on faces whose descriptor says 400. The
        // word must end where the match ends — a following lowercase letter
        // means a family name (Bookman), not the weight.
        let name_says_regular = ["Regular", "Light", "Thin", "Book", "Hairline", "Roman"]
            .iter()
            .any(|marker| {
                style.name.match_indices(marker).any(|(at, _)| {
                    style.name[at + marker.len()..]
                        .chars()
                        .next()
                        .is_none_or(|c| !c.is_lowercase())
                })
            });
        if weight.is_none() && !name_says_regular {
            if let Some(stem) = rv(src, &descriptor, "StemV").await.and_then(|o| o.as_f64()) {
                bold = bold || (BOLD_STEM_WIDTH..BOLD_STEM_MAX).contains(&stem);
            }
        }
        if let Some(angle) = rv(src, &descriptor, "ItalicAngle")
            .await
            .and_then(|o| o.as_f64())
        {
            italic = italic || angle != 0.0;
        }
        style.bold = bold;
        style.italic = italic;
        style
    }

    /// The four finite /FontBBox coordinates (ISO 32000-1 §9.8.1, Table 122).
    async fn font_bbox<S: AsyncObjectSource>(src: &S, descriptor: &Dict) -> Option<[f64; 4]> {
        let Some(Object::Array(items)) = rv(src, descriptor, "FontBBox").await else {
            return None;
        };
        if items.len() != 4 {
            return None;
        }
        let mut edges = [0f64; 4];
        for (edge, item) in edges.iter_mut().zip(&items) {
            *edge = src.resolve(item).await.ok()?.as_f64()?;
        }
        if edges.iter().any(|edge| !edge.is_finite()) {
            return None;
        }
        Some(edges)
    }

    /// The vertical extent of the descriptor's `/FontBBox` as `(bottom,
    /// top)` in glyph-space units (ISO 32000-1 Table 122), when the array
    /// holds four finite numbers enclosing a positive height. An all-zero
    /// placeholder box, which some producers write, is no evidence and
    /// yields `None`.
    ///
    /// Covers ISO 32000-1 §9.8.1.
    async fn font_bbox_vertical<S: AsyncObjectSource>(
        src: &S,
        descriptor: &Dict,
    ) -> Option<(f32, f32)> {
        let edges = Self::font_bbox(src, descriptor).await?;
        let (bottom, top) = (edges[1].min(edges[3]), edges[1].max(edges[3]));
        (top > bottom).then_some((bottom as f32, top as f32))
    }

    /// Loads a Type1/TrueType/Type3 font: 1-byte codes, `/Encoding` base
    /// plus `/Differences`, widths from `/FirstChar` + `/Widths`, or, for a
    /// standard-14 face that declares no `/Widths` (ISO 32000-1 §9.6.2.2
    /// lets those fourteen omit them), from the Adobe Core-14 AFM tables.
    ///
    /// Covers ISO 32000-1 §9.6.2.1 and §9.6.2.2.
    async fn load_simple<S: AsyncObjectSource>(
        src: &S,
        dict: &Dict,
        to_unicode: Option<ToUnicode>,
    ) -> Font {
        let encoding = Font::load_encoding(src, dict).await;
        let style = Font::style(src, dict, dict).await;

        let mut widths = FastMap::default();
        let first = rv(src, dict, "FirstChar")
            .await
            .and_then(|o| o.as_int())
            .unwrap_or(0)
            .max(0) as u32;
        let mut declared = false;
        if let Some(Object::Array(items)) = rv(src, dict, "Widths").await {
            declared = true;
            for (i, item) in items.iter().enumerate() {
                let Some(code) = first.checked_add(i as u32) else {
                    break; // /FirstChar so large the codes overflow u32
                };
                if let Some(w) = src.resolve(item).await.ok().and_then(|o| o.as_f64()) {
                    widths.insert(code, w as f32);
                }
            }
        }
        if !declared && encodings::is_standard_14(&style.name) {
            Font::fill_standard_14_widths(src, dict, &style.name, &mut widths).await;
        }
        let descriptor = rv(src, dict, "FontDescriptor")
            .await
            .and_then(|o| o.as_dict().cloned());
        let default_width = match &descriptor {
            Some(fd) => rv(src, fd, "MissingWidth")
                .await
                .and_then(|o| o.as_f64())
                .map_or(500.0, |w| w as f32),
            None => 500.0,
        };

        // Only a font that states no `/Encoding` has anything to gain here, and
        // only then is the embedded program worth inflating.
        let winansi_high_codes = encoding.is_none() && Font::built_for_windows(src, dict).await;

        Font {
            simple: true,
            to_unicode,
            cmap: None,
            cid_to_unicode: None,
            encoding_known: true,
            vertical: false,
            encoding,
            widths,
            default_width,
            vwidths: FastMap::default(),
            default_vwidth: -1000.0,
            space_code: Some(32),
            winansi_high_codes,
            bold: style.bold,
            italic: style.italic,
            base_name: style.name,
            ascent: style.ascent,
            descent: style.descent,
            monospace: style.monospace,
            serif: style.serif,
            family: style.family,
            stretch: style.stretch,
            weight: style.weight,
        }
    }

    /// Whether the font's embedded program advertises a Microsoft `cmap`,
    /// which is the evidence [`Font::decode_into`] requires before reading a
    /// code StandardEncoding leaves undefined as WinAnsiEncoding.
    ///
    /// A font with no program at all answers `false`: there is nothing to read,
    /// and the measurement recorded on `decode_into` is that guessing without
    /// it goes wrong about as often as it goes right. A program advertising
    /// only a Macintosh subtable answers `false` too — those are the documents
    /// the guess actively damaged.
    ///
    /// A picture font answers `false` by name, which deserves an explanation
    /// because naming fonts is exactly the sort of special-casing that usually
    /// signals a missing principle. Here there is no principle left to find. A
    /// Wingdings subset and a Times New Roman subset from the same producer are
    /// structurally identical: both symbolic, both `/FontFile2`, both carrying a
    /// Macintosh and a Microsoft subtable, and both mapping the private-use
    /// range 0xF020 to 0xF0FF rather than raw codes — that last was measured
    /// against a real pair of them, in the hope it would separate the two, and
    /// it does not. With no glyph names and no Unicode subtable, nothing inside
    /// either font says whether its glyphs are letters or pictures. The
    /// `/BaseFont` name is the only thing left that does.
    async fn built_for_windows<S: AsyncObjectSource>(src: &S, dict: &Dict) -> bool {
        if Font::is_picture_font(src, dict).await {
            return false;
        }
        let Some(descriptor) = rv(src, dict, "FontDescriptor")
            .await
            .and_then(|o| o.as_dict().cloned())
        else {
            return false;
        };
        // `/FontFile` is a Type 1 program, which is not an sfnt and carries no
        // `cmap`; only the two sfnt-bearing entries are worth reading.
        for key in ["FontFile2", "FontFile3"] {
            // Absent, not a stream, and undecodable all mean the same thing
            // here: this entry says nothing, try the next one.
            let Some(data) = Font::font_program(src, &descriptor, key).await else {
                continue;
            };
            let platforms = sfnt::cmap_platforms(&data);
            if platforms.microsoft {
                return true;
            }
        }
        false
    }

    /// Decoded bytes of `descriptor[key]` when it is a readable stream.
    /// Fetched through the checked fetch, not raw `stream_data`: a font
    /// program whose trailing `/Filter` is an image codec holds a
    /// passthrough codestream, and reading one as an sfnt table directory
    /// would let arbitrary JPEG bytes decide the WinAnsi guess.
    async fn font_program<S: AsyncObjectSource>(
        src: &S,
        descriptor: &Dict,
        key: &str,
    ) -> Option<Vec<u8>> {
        let obj = rv(src, descriptor, key).await?;
        decoded_stream_data_with(src, obj.as_stream()?).await.ok()
    }

    /// Fills `widths` for a standard-14 face from the Adobe Core-14 AFM
    /// tables, for every code that has no entry yet: a code's glyph name is
    /// its `/Differences` entry, else the base encoding's name for the code
    /// (WinAnsi, MacRoman, or Standard, the text faces' built-in encoding
    /// and so the answer when the PDF states no `/Encoding`). Codes whose
    /// name the face has no metric for keep the caller's default. This is
    /// the advance the rasterizer paints such a face with, so the extracted
    /// `end_x` stops where the ink does. A subset-tagged name (an embedded
    /// clone of a standard face) qualifies too, the clones being metric-
    /// compatible.
    ///
    /// Covers ISO 32000-1 §9.6.2.2.
    async fn fill_standard_14_widths<S: AsyncObjectSource>(
        src: &S,
        dict: &Dict,
        base_font: &str,
        widths: &mut FastMap<u32, f32>,
    ) {
        let enc = rv(src, dict, "Encoding").await;
        let base_glyph_name: fn(u8) -> Option<&'static str> =
            match Font::base_encoding_name(src, enc.as_ref()).await.as_deref() {
                Some("WinAnsiEncoding") => encodings::win_ansi_glyph_name,
                Some("MacRomanEncoding") => encodings::mac_roman_glyph_name,
                _ => encodings::standard_encoding_name,
            };
        let differences = Font::differences_names(src, enc.as_ref()).await;
        for code in 0u8..=255 {
            if widths.contains_key(&u32::from(code)) {
                continue;
            }
            let name = differences
                .iter()
                .rev()
                .find(|(c, _)| *c == code)
                .map(|(_, name)| name.as_str())
                .or_else(|| base_glyph_name(code));
            let Some(name) = name else {
                continue;
            };
            if let Some(width) = encodings::standard_14_width(base_font, name) {
                widths.insert(u32::from(code), width);
            }
        }
    }

    /// The base encoding a font's `/Encoding` names: the name itself, or a
    /// dictionary's `/BaseEncoding`. `None` when it names neither.
    async fn base_encoding_name<S: AsyncObjectSource>(
        src: &S,
        enc: Option<&Object>,
    ) -> Option<String> {
        match enc {
            Some(Object::Name(n)) => Some(n.0.clone()),
            Some(Object::Dict(d)) => rv(src, d, "BaseEncoding")
                .await
                .and_then(|o| o.as_name().map(|n| n.0.clone())),
            _ => None,
        }
    }

    /// `/Encoding /Differences` as `(code, glyph name)` pairs in array order:
    /// each number restarts the code, each name takes the current code and
    /// advances it (ISO 32000-1 §9.6.6.1). Codes past 255 are dropped.
    async fn differences_names<S: AsyncObjectSource>(
        src: &S,
        enc: Option<&Object>,
    ) -> Vec<(u8, String)> {
        let mut out = Vec::new();
        let Some(Object::Dict(d)) = enc else {
            return out;
        };
        let Some(Object::Array(diffs)) = rv(src, d, "Differences").await else {
            return out;
        };
        let mut code: u32 = 0;
        for item in &diffs {
            match src.resolve(item).await.ok() {
                Some(Object::Int(n)) => code = n.max(0) as u32,
                Some(Object::Real(n)) => code = n.max(0.0) as u32,
                Some(Object::Name(name)) => {
                    if let Ok(code) = u8::try_from(code) {
                        out.push((code, name.0));
                    }
                    code = code.saturating_add(1);
                }
                _ => {}
            }
        }
        out
    }

    /// The built-in encoding of the font's embedded Type 1 program
    /// (`/FontFile`), code to glyph name, when it embeds one that states an
    /// `/Encoding`.
    ///
    /// Covers ISO 32000-1 §9.6.6.2.
    async fn program_encoding<S: AsyncObjectSource>(
        src: &S,
        dict: &Dict,
    ) -> Option<Box<[Option<String>; 256]>> {
        let descriptor = rv(src, dict, "FontDescriptor").await?.as_dict().cloned()?;
        let data = Font::font_program(src, &descriptor, "FontFile").await?;
        encodings::type1_builtin_encoding(&data)
    }

    /// Builds the 256-entry Unicode table from `/Encoding`: a base table
    /// with `/Differences` glyph names applied on top. The base is the
    /// encoding named directly or via `/BaseEncoding`; failing that, the
    /// embedded Type 1 program's own encoding (ISO 32000-1 9.6.6.2); failing
    /// that, Symbol's or ZapfDingbats' built-in encoding when `/BaseFont`
    /// names one of them (Annex D.5 and D.6); failing that, Standard. A font
    /// naming no `/Encoding` with none of those has no table and decodes
    /// through StandardEncoding directly.
    ///
    /// Covers ISO 32000-1 §9.6.6.1.
    async fn load_encoding<S: AsyncObjectSource>(
        src: &S,
        dict: &Dict,
    ) -> Option<Box<[Option<Decoded>; 256]>> {
        let enc = rv(src, dict, "Encoding").await;
        let base_name = Font::base_encoding_name(src, enc.as_ref()).await;
        let program = match base_name {
            Some(_) => None,
            None => Font::program_encoding(src, dict).await,
        };
        let builtin = match (&base_name, &program) {
            (None, None) => Font::standard_symbol_encoding(src, dict).await,
            _ => None,
        };
        if enc.is_none() && program.is_none() && builtin.is_none() {
            return None;
        }
        let mut table: Box<[Option<Decoded>; 256]> = Box::new(std::array::from_fn(|_| None));
        match program {
            Some(names) => {
                for (slot, name) in table.iter_mut().zip(names.iter()) {
                    *slot = name.as_deref().and_then(program_glyph);
                }
            }
            None => {
                let base: fn(u8) -> Option<char> = match base_name.as_deref() {
                    Some("WinAnsiEncoding") => encodings::win_ansi,
                    Some("MacRomanEncoding") => encodings::mac_roman,
                    _ => builtin.unwrap_or(encodings::standard),
                };
                for (code, slot) in table.iter_mut().enumerate() {
                    *slot = base(code as u8).map(Decoded::Char);
                }
            }
        }
        for (code, name) in Font::differences_names(src, enc.as_ref()).await {
            table[usize::from(code)] = encodings::glyph_to_text(&name).map(Decoded::from_text);
        }
        Some(table)
    }

    /// Loads a Type0/CID font: `/Encoding` decides code splitting and the
    /// code-to-CID mapping (Identity stays 2-byte code==CID; predefined
    /// names and embedded CMap streams resolve through `pdfboss_core::
    /// cmap`; anything unresolvable keeps the Identity guess, noted on
    /// `encoding_known`). Unicode comes from `/ToUnicode` first, then the
    /// `/CIDSystemInfo` collection's own mapping. Widths are the
    /// descendant's `/W` + `/DW` keyed by CID; vertical displacements its
    /// `/W2` + `/DW2`.
    ///
    /// Covers ISO 32000-1 §9.7.2, §9.7.3, §9.7.4.1, §9.7.6.1 and §9.8.3.1.
    async fn load_type0<S: AsyncObjectSource>(
        src: &S,
        dict: &Dict,
        to_unicode: Option<ToUnicode>,
    ) -> Font {
        let descendant = Font::load_descendant(src, dict).await;
        let encoding = type0_encoding(src, dict).await;

        let mut widths = FastMap::default();
        let mut default_width = 1000.0;
        let mut vwidths = FastMap::default();
        let mut default_vwidth = -1000.0;
        let mut ordering = None;
        if let Some(desc) = &descendant {
            if let Some(dw) = rv(src, desc, "DW").await.and_then(|o| o.as_f64()) {
                default_width = dw as f32;
            }
            if let Some(Object::Array(w)) = rv(src, desc, "W").await {
                Font::parse_cid_widths(src, &w, &mut widths).await;
            }
            if let Some(Object::Array(dw2)) = rv(src, desc, "DW2").await {
                if let Some(w1) = dw2.get(1).and_then(|o| o.as_f64()) {
                    default_vwidth = w1 as f32;
                }
            }
            if let Some(Object::Array(w2)) = rv(src, desc, "W2").await {
                Font::parse_cid_vwidths(src, &w2, &mut vwidths).await;
            }
            if let Some(info) = rv(src, desc, "CIDSystemInfo")
                .await
                .and_then(|o| o.as_dict().cloned())
            {
                ordering = rv(src, &info, "Ordering")
                    .await
                    .and_then(|o| o.as_str_bytes().map(|b| b.to_vec()));
            }
        }
        // The descendant already holds the /FontDescriptor for a Type0 font
        // (ISO 32000-1 §9.7.4); reuse the dict just resolved above rather
        // than resolving /DescendantFonts a second time.
        let descriptor_holder = descendant.as_ref().unwrap_or(dict);
        let style = Font::style(src, dict, descriptor_holder).await;

        let space_code = encoding
            .cmap
            .as_ref()
            .is_some_and(|c| c.single_byte(32))
            .then_some(32);
        let collection = ordering
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|o| cid_to_unicode(&o));
        Font {
            simple: false,
            to_unicode,
            cid_to_unicode: collection,
            encoding_known: encoding.known,
            vertical: encoding.vertical,
            cmap: encoding.cmap,
            encoding: None,
            widths,
            default_width,
            vwidths,
            default_vwidth,
            space_code,
            // Composite codes never reach the single-byte fallbacks.
            winansi_high_codes: false,
            bold: style.bold,
            italic: style.italic,
            base_name: style.name,
            ascent: style.ascent,
            descent: style.descent,
            monospace: style.monospace,
            serif: style.serif,
            family: style.family,
            stretch: style.stretch,
            weight: style.weight,
        }
    }

    /// The first entry of `/DescendantFonts`, which is where a Type0 font keeps
    /// its widths. ISO 32000-1 9.7.4 allows the array exactly one element.
    ///
    /// Covers ISO 32000-1 §9.7.4.1.
    async fn load_descendant<S: AsyncObjectSource>(src: &S, dict: &Dict) -> Option<Dict> {
        let obj = rv(src, dict, "DescendantFonts").await?;
        let first = obj.as_array()?.first()?.clone();
        src.resolve(&first).await.ok()?.as_dict().cloned()
    }

    /// Parses a CID `/W` array: `c [w1 w2 …]` gives consecutive widths
    /// from CID `c`; `c1 c2 w` gives every CID in `c1..=c2` width `w`
    /// (ranges capped at 65536 entries).
    ///
    /// Covers ISO 32000-1 §9.7.4.3.
    async fn parse_cid_widths<S: AsyncObjectSource>(
        src: &S,
        items: &[Object],
        widths: &mut FastMap<u32, f32>,
    ) {
        let mut resolved: Vec<Object> = Vec::with_capacity(items.len());
        for item in items {
            resolved.push(src.resolve(item).await.unwrap_or(Object::Null));
        }
        let mut i = 0;
        while i < resolved.len() {
            let Some(first) = resolved[i].as_int() else {
                i += 1;
                continue;
            };
            let first = first.max(0) as u32;
            match resolved.get(i + 1) {
                Some(Object::Array(list)) => {
                    for (j, item) in list.iter().enumerate() {
                        let Some(cid) = first.checked_add(j as u32) else {
                            break; // start CID so large the CIDs overflow u32
                        };
                        if let Some(w) = src.resolve(item).await.ok().and_then(|o| o.as_f64()) {
                            widths.insert(cid, w as f32);
                        }
                    }
                    i += 2;
                }
                Some(other) if other.as_f64().is_some() => {
                    let last = other.as_int().unwrap_or(first as i64).max(0) as u32;
                    let w = resolved.get(i + 2).and_then(|o| o.as_f64());
                    if let Some(w) = w {
                        let end = last.min(first.saturating_add(65535));
                        for c in first..=end.max(first) {
                            widths.insert(c, w as f32);
                        }
                    }
                    i += 3;
                }
                _ => i += 1,
            }
        }
    }

    /// Parses a CID `/W2` array (ISO 32000-1 §9.7.4.3): `c [w1 vx vy …]`
    /// gives per-CID triples from CID `c`; `c1 c2 w1 vx vy` gives every CID
    /// in `c1..=c2` the same metrics (ranges capped at 65536 entries). Only
    /// the vertical displacement `w1` matters to extraction; the position
    /// vector shifts where the glyph paints, not where the text goes next.
    async fn parse_cid_vwidths<S: AsyncObjectSource>(
        src: &S,
        items: &[Object],
        vwidths: &mut FastMap<u32, f32>,
    ) {
        let mut resolved: Vec<Object> = Vec::with_capacity(items.len());
        for item in items {
            resolved.push(src.resolve(item).await.unwrap_or(Object::Null));
        }
        let mut i = 0;
        while i < resolved.len() {
            let Some(first) = resolved[i].as_int() else {
                i += 1;
                continue;
            };
            let first = first.max(0) as u32;
            match resolved.get(i + 1) {
                Some(Object::Array(list)) => {
                    for (j, triple) in list.chunks(3).enumerate() {
                        let Some(cid) = first.checked_add(j as u32) else {
                            break; // start CID so large the CIDs overflow u32
                        };
                        if let Some(w1) =
                            src.resolve(&triple[0]).await.ok().and_then(|o| o.as_f64())
                        {
                            vwidths.insert(cid, w1 as f32);
                        }
                    }
                    i += 2;
                }
                Some(other) if other.as_f64().is_some() => {
                    let last = other.as_int().unwrap_or(first as i64).max(0) as u32;
                    let w1 = resolved.get(i + 2).and_then(|o| o.as_f64());
                    if let Some(w1) = w1 {
                        let end = last.min(first.saturating_add(65535));
                        for c in first..=end.max(first) {
                            vwidths.insert(c, w1 as f32);
                        }
                    }
                    i += 5;
                }
                _ => i += 1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfboss_core::{block_on, Document, Immediate, ObjRef};
    use pdfboss_testkit::PdfBuilder;

    fn one(code: u32) -> CharCode {
        CharCode { code, len: 1 }
    }

    fn two(code: u32) -> CharCode {
        CharCode { code, len: 2 }
    }

    /// Builds a document whose object 5 is `font_body`. `extra` adds stream
    /// objects (ToUnicode CMaps, font programs) and `objects` adds plain
    /// ones (font descriptors); either can reference or be referenced by it.
    fn font_from(font_body: &str, extra: &[(u32, &[u8])], objects: &[(u32, &str)]) -> Font {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> >>",
        );
        b.object(5, font_body);
        for &(num, data) in extra {
            b.stream(num, "", data);
        }
        for &(num, body) in objects {
            b.object(num, body);
        }
        let doc = Document::load(b.build(1)).unwrap();
        let obj = doc.get(ObjRef { num: 5, gen: 0 }).unwrap();
        // Loading is the shared asynchronous implementation; a synchronous
        // caller reaches it the same way the public entry points do. Every
        // assertion below is unaffected by that.
        block_on(Font::load(&Immediate(&doc), obj.as_dict().unwrap()))
    }

    fn cid_descriptor(entries: &str, objects: &[(u32, &str)]) -> CidFontDescriptor {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [] /Count 0 >>");
        b.object(
            3,
            "<< /Type /Font /Subtype /Type0 /DescendantFonts 4 0 R >>",
        );
        b.object(4, "[5 0 R]");
        b.object(5, "<< /Subtype /CIDFontType2 /FontDescriptor 6 0 R >>");
        b.object(6, &format!("<< /Type /FontDescriptor {entries} >>"));
        b.stream(7, "/Filter /ASCIIHexDecode", b"8180>");
        b.stream(8, "/Filter /DCTDecode", &[0xff]);
        for &(num, body) in objects {
            b.object(num, body);
        }
        let doc = Document::load(b.build(1)).unwrap();
        let font = doc.get(ObjRef { num: 3, gen: 0 }).unwrap();
        block_on(crate::CidFontDescriptor::from_type0(
            Immediate(&doc),
            font.as_dict().unwrap(),
        ))
        .unwrap()
    }

    // Covers ISO 32000-1 §9.8.3.1 and §9.8.3.2.
    #[test]
    fn cid_descriptor_reads_panose_language_and_subset_bits() {
        let d = cid_descriptor(
            "/Style 9 0 R /Lang 11 0 R /CIDSet 7 0 R",
            &[
                (9, "<< /Panose 10 0 R >>"),
                (10, "<0105020304050607080900ff>"),
                (11, "/ja-JP"),
            ],
        );
        assert_eq!(d.lang, crate::LanguageTag::parse("ja-JP"));
        assert_eq!(
            d.panose,
            Some(crate::CidPanose {
                family_class: 1,
                family_subclass: 5,
                classification: [2, 3, 4, 5, 6, 7, 8, 9, 0, 255],
            })
        );
        assert_eq!(d.cid_set, Some(vec![0x81, 0x80]));
        for cid in [0, 7, 8] {
            assert_eq!(d.contains_cid(cid), Some(true));
        }
        for cid in [1, 6, 9, 15, 16, u16::MAX] {
            assert_eq!(d.contains_cid(cid), Some(false));
        }
    }

    // Covers ISO 32000-1 §9.8.3.3, Table 125.
    #[test]
    fn cid_fd_overrides_only_the_named_class_metrics() {
        let d = cid_descriptor(
            "/Ascent 900 /Descent 12 0 R /FD 9 0 R",
            &[
                (9, "<< /Proportional 10 0 R /HKana << /Ascent 750 >> /Kanji 42 >>"),
                (10, "<< /Ascent 11 0 R /Descent null /FontBBox [0 12 0 R 500 700] /FontFile2 7 0 R /FD 9 0 R >>"),
                (11, "700.5"),
                (12, "-200"),
            ],
        );
        assert_eq!(
            d.metric("Proportional", "Ascent"),
            Some(&Object::Real(700.5))
        );
        assert_eq!(
            d.metric("Proportional", "Descent"),
            Some(&Object::Int(-200))
        );
        let bbox = d
            .metric("Proportional", "FontBBox")
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(bbox[1].as_f64(), Some(-200.0));
        assert_eq!(d.metric("HKana", "Ascent"), Some(&Object::Int(750)));
        assert_eq!(d.metric("Kanji", "Ascent"), Some(&Object::Int(900)));
        assert_eq!(d.fd.len(), 2);
        assert_eq!(d.metric("Proportional", "FontFile2"), None);
        assert_eq!(d.metric("Proportional", "FD"), None);
    }

    // Covers ISO 32000-1 §9.8.3.1, §9.8.3.2 and §9.8.3.3.
    #[test]
    fn cid_descriptor_ignores_invalid_optional_entries_independently() {
        let d = cid_descriptor(
            "/Style << /Panose (short) >> /Lang /de /CIDSet 8 0 R /FD null",
            &[],
        );
        assert_eq!(d.panose, None);
        assert_eq!(d.lang, crate::LanguageTag::parse("de"));
        assert_eq!(d.contains_cid(0), None);
        assert!(d.fd.is_empty());
        let d = cid_descriptor("/Style << /Panose (1234567890123) >> /Lang (de)", &[]);
        assert_eq!(d.panose, None);
        assert_eq!(d.lang, None);
        assert_eq!(d.contains_cid(0), None);
    }

    // Covers ISO 32000-1 §9.5, §9.6.2.1 and Annex D.2.
    #[test]
    fn simple_winansi_font() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding >>",
            &[],
            &[],
        );
        assert!(f.simple);
        assert_eq!(f.decode(65), "A");
        assert_eq!(f.decode(0x93), "\u{201C}");
        assert_eq!(f.width(one(65)), 667.0); // Helvetica A, from the AFM table
        assert!(f.is_space(one(32)));
        assert!(!f.is_space(one(65)));
        assert_eq!(f.codes(b"AB"), vec![one(65), one(66)]);
    }

    /// A standard-14 face with no `/Widths` advances by the AFM metrics of
    /// each code's glyph, not by a flat 500: Times `A` is 722, its space
    /// 250, and Courier is 600 throughout.
    // Covers ISO 32000-1 §9.6.2.2.
    #[test]
    fn standard_14_font_without_widths_uses_afm_metrics() {
        let times = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman \
             /Encoding /WinAnsiEncoding >>",
            &[],
            &[],
        );
        assert_eq!(times.width(one(65)), 722.0);
        assert_eq!(times.width(one(32)), 250.0);
        let courier = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Courier \
             /Encoding /WinAnsiEncoding >>",
            &[],
            &[],
        );
        assert_eq!(courier.width(one(65)), 600.0);
        assert_eq!(courier.width(one(105)), 600.0);
        let bold = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold \
             /Encoding /WinAnsiEncoding >>",
            &[],
            &[],
        );
        assert_eq!(bold.width(one(65)), 722.0);
    }

    /// The AFM lookup goes by glyph name, so a `/Differences` entry decides
    /// the width of its code: Helvetica `W` is 944 where `A` is 667.
    // Covers ISO 32000-1 §9.6.2.2 and §9.6.6.1.
    #[test]
    fn standard_14_widths_follow_differences_names() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding << /BaseEncoding /WinAnsiEncoding /Differences [65 /W] >> >>",
            &[],
            &[],
        );
        assert_eq!(f.width(one(65)), 944.0);
        assert_eq!(f.width(one(66)), 667.0);
    }

    /// With no `/Encoding` the text faces use StandardEncoding, whose 0xAA
    /// is `quotedblleft` (Times 444), not WinAnsi's `ordfeminine` (276);
    /// a stated `/MacRomanEncoding` names 0xA5 `bullet` (Times 350).
    // Covers ISO 32000-1 §9.6.2.2 and §9.6.6.2.
    #[test]
    fn standard_14_widths_follow_the_base_encoding() {
        let standard = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>",
            &[],
            &[],
        );
        assert_eq!(standard.width(one(0xAA)), 444.0);
        let win = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman \
             /Encoding /WinAnsiEncoding >>",
            &[],
            &[],
        );
        assert_eq!(win.width(one(0xAA)), 276.0);
        let mac = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman \
             /Encoding /MacRomanEncoding >>",
            &[],
            &[],
        );
        assert_eq!(mac.width(one(0xA5)), 350.0);
        assert_eq!(mac.width(one(0x8E)), 444.0); // eacute
    }

    /// A declared `/Widths` array is authoritative even for a standard-14
    /// face: its entries win, and codes it leaves out take `/MissingWidth`
    /// rather than the AFM metric.
    // Covers ISO 32000-1 §9.6.2.2 and §9.8.1.
    #[test]
    fn declared_widths_beat_afm_metrics_on_a_standard_14_face() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding /WinAnsiEncoding /FirstChar 65 /Widths [100] \
             /FontDescriptor << /Type /FontDescriptor /MissingWidth 300 >> >>",
            &[],
            &[],
        );
        assert_eq!(f.width(one(65)), 100.0);
        assert_eq!(f.width(one(66)), 300.0);
    }

    /// A subset-tagged name still selects the AFM table (`is_standard_14`
    /// strips the tag), and a face outside the fourteen keeps the flat
    /// default.
    #[test]
    fn afm_widths_apply_to_aliases_only() {
        let tagged = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+Arial-BoldMT \
             /Encoding /WinAnsiEncoding >>",
            &[],
            &[],
        );
        assert_eq!(tagged.width(one(65)), 722.0);
        let other = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Garamond \
             /Encoding /WinAnsiEncoding >>",
            &[],
            &[],
        );
        assert_eq!(other.width(one(65)), 500.0);
    }

    /// A minimal sfnt whose `cmap` advertises exactly `platforms`. Enough for
    /// [`Font::built_for_windows`], which reads no further than the subtable
    /// records.
    fn sfnt_program(platforms: &[(u16, u16)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&[0; 6]);
        out.extend_from_slice(b"cmap");
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&28u32.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&(platforms.len() as u16).to_be_bytes());
        for &(pid, eid) in platforms {
            out.extend_from_slice(&pid.to_be_bytes());
            out.extend_from_slice(&eid.to_be_bytes());
            out.extend_from_slice(&0u32.to_be_bytes());
        }
        out
    }

    /// A TrueType subset stating no `/Encoding` and no `/ToUnicode`, whose
    /// embedded program says it was built for Windows. Its curly quotes and
    /// dashes sit at codes StandardEncoding does not define, and used to
    /// extract as U+FFFD.
    // Covers ISO 32000-1 §9.6.3 and §9.6.6.4.
    #[test]
    fn an_embedded_windows_font_reads_its_high_codes_as_winansi() {
        let f = font_from(
            "<< /Type /Font /Subtype /TrueType /BaseFont /OPPEKN+TimesNewRoman \
             /FirstChar 32 /LastChar 215 /FontDescriptor 7 0 R >>",
            &[(6, &sfnt_program(&[(1, 0), (3, 0)]))],
            &[(7, "<< /Type /FontDescriptor /Flags 6 /FontFile2 6 0 R >>")],
        );
        assert_eq!(f.decode(0x92), "\u{2019}", "right single quote");
        assert_eq!(f.decode(0x96), "\u{2013}", "en dash");
        assert_eq!(f.decode(0x97), "\u{2014}", "em dash");
    }

    /// The clear-text head of a TeX symbol font's program: its own
    /// `/Encoding` names `universal` at code 56 and `copyright` at 169,
    /// codes StandardEncoding reads as `8` and `quotesingle`.
    const TYPE1_SYMBOL_PROGRAM: &[u8] = b"%!PS-AdobeFont-1.0: CMSY10\n\
        /FontName /CMSY10 def\n/Encoding 256 array\n\
        0 1 255 {1 index exch /.notdef put} for\n\
        dup 56 /universal put\ndup 169 /copyright put\nreadonly def\n\
        currentdict end\ncurrentfile eexec\n";

    /// A simple font stating no `/Encoding` reads its embedded Type 1
    /// program's own encoding (ISO 32000-1 9.6.6.2), so a symbol font's
    /// codes are the glyphs the program names rather than StandardEncoding's
    /// characters at those codes.
    #[test]
    fn an_embedded_type1_program_supplies_the_base_encoding() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /MOMGJX+CMSY10 \
             /FirstChar 56 /LastChar 169 /FontDescriptor 7 0 R >>",
            &[(6, TYPE1_SYMBOL_PROGRAM)],
            &[(7, "<< /Type /FontDescriptor /Flags 4 /FontFile 6 0 R >>")],
        );
        assert_eq!(f.decode(56), "\u{2200}", "universal, not the digit eight");
        assert_eq!(f.decode(0xA9), "\u{A9}", "copyright, not quotesingle");
    }

    /// `/Differences` without a `/BaseEncoding` apply on top of the
    /// program's encoding, not on top of StandardEncoding.
    // Covers ISO 32000-1 §9.6.6.2.
    #[test]
    fn differences_apply_over_the_embedded_program_encoding() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /MOMGJX+CMSY10 \
             /Encoding << /Differences [56 /bullet] >> /FontDescriptor 7 0 R >>",
            &[(6, TYPE1_SYMBOL_PROGRAM)],
            &[(7, "<< /Type /FontDescriptor /Flags 4 /FontFile 6 0 R >>")],
        );
        assert_eq!(f.decode(56), "\u{2022}", "the difference wins at its code");
        assert_eq!(
            f.decode(0xA9),
            "\u{A9}",
            "the program's encoding stays the base"
        );
    }

    /// A named `/Encoding` replaces the program's encoding outright.
    // Covers ISO 32000-1 §9.6.6.2 and Annex D.2.
    #[test]
    fn a_named_encoding_outranks_the_embedded_program_encoding() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /MOMGJX+CMSY10 \
             /Encoding /WinAnsiEncoding /FontDescriptor 7 0 R >>",
            &[(6, TYPE1_SYMBOL_PROGRAM)],
            &[(7, "<< /Type /FontDescriptor /Flags 4 /FontFile 6 0 R >>")],
        );
        assert_eq!(f.decode(56), "8");
    }

    /// `/Differences` names using the AGL conventions — underscore-joined
    /// ligature components and period-suffixed variants — decode to the text
    /// they represent. Modeled on a real Garamond Premier Pro subset whose
    /// low codes carry `/f_i`, `/T_h`, and `/eight.oldstyle` and used to
    /// extract as U+FFFD.
    // Covers ISO 32000-1 §14.8.2.4.2, §9.10.2 and §9.6.6.1.
    #[test]
    fn differences_agl_ligatures_and_variants_decode() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /MCDWFT+GaramondPremrPro \
             /Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding \
             /Differences [ 1 /f_i /T_h /eight.oldstyle /x.sc ] >> >>",
            &[],
            &[],
        );
        assert_eq!(f.decode(1), "fi");
        assert_eq!(f.decode(2), "Th");
        assert_eq!(f.decode(3), "8");
        assert_eq!(f.decode(4), "x");
        assert_eq!(f.decode(65), "A"); // the base table is untouched
    }

    /// A `/ToUnicode` entry of `<FFFD>` outranks nothing: the `/Differences`
    /// name for the same code is real evidence and must win. Modeled on a
    /// Brill journal header whose page number `314` extracted as `3\u{FFFD}4`
    /// because the producer wrote `<13> <FFFD>` for `/one.SP`.
    #[test]
    fn a_differences_name_outranks_a_replacement_tounicode_entry() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /GKDCHH+Brill-Roman \
             /ToUnicode 6 0 R \
             /Encoding << /Type /Encoding /Differences [ 19 /one.SP ] >> >>",
            &[(6, b"1 beginbfchar <13> <FFFD> endbfchar")],
            &[],
        );
        assert_eq!(f.decode(0x13), "1");
    }

    /// The guess requires evidence. A font with no program at all offers none,
    /// and measuring the guess without it against a real corpus turned one
    /// document's apostrophes into `Õ` and four documents' dingbats into
    /// thorns — so these codes stay U+FFFD rather than become plausible-looking
    /// nonsense.
    #[test]
    fn a_font_with_no_program_does_not_guess_at_its_high_codes() {
        let f = font_from(
            "<< /Type /Font /Subtype /TrueType /BaseFont /TimesNewRoman \
             /FirstChar 32 /LastChar 215 >>",
            &[],
            &[],
        );
        assert_eq!(f.decode(0x92), "\u{FFFD}");
        assert_eq!(f.decode(0x96), "\u{FFFD}");
    }

    /// A dingbat face is structurally indistinguishable from a text subset by
    /// the same producer, so it is excluded by name. Reading its bullets as
    /// WinAnsi turned a real document's list markers into `Ø`.
    #[test]
    fn a_picture_font_does_not_guess_at_its_high_codes() {
        for base in ["/JOGDGG+Wingdings", "/Wingdings", "/Webdings"] {
            let f = font_from(
                &format!(
                    "<< /Type /Font /Subtype /TrueType /BaseFont {base} \
                     /FontDescriptor 7 0 R >>"
                ),
                &[(6, &sfnt_program(&[(1, 0), (3, 0)]))],
                &[(7, "<< /Type /FontDescriptor /Flags 4 /FontFile2 6 0 R >>")],
            );
            assert!(!f.winansi_high_codes, "{base} must not guess");
            assert_eq!(f.decode(0xD8), "\u{FFFD}", "{base}");
        }
    }

    /// Symbol and ZapfDingbats carry the built-in encodings of Annex D.5 and
    /// D.6, so their codes read as the glyphs those tables name whether or
    /// not a program is embedded, with `/Differences` still applied on top.
    // Covers ISO 32000-1 Annex D.5, Annex D.6 and §9.6.6.4.
    #[test]
    fn symbol_and_zapf_dingbats_decode_through_their_built_in_encodings() {
        let symbol = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Symbol >>",
            &[],
            &[],
        );
        assert_eq!(symbol.decode(0o141), "\u{03B1}", "alpha");
        assert_eq!(symbol.decode(0o127), "\u{2126}", "Omega");
        assert_eq!(symbol.decode(0o240), "\u{20AC}", "Euro");
        assert_eq!(symbol.decode(0o060), "0");
        assert_eq!(symbol.decode(0o360), "\u{FFFD}", "unassigned");
        assert!(!symbol.winansi_high_codes);

        let embedded = font_from(
            "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Symbol,Italic \
             /FontDescriptor 7 0 R /Encoding << /Differences [97 /beta] >> >>",
            &[(6, &sfnt_program(&[(1, 0), (3, 0)]))],
            &[(7, "<< /Type /FontDescriptor /Flags 4 /FontFile2 6 0 R >>")],
        );
        assert_eq!(embedded.decode(0o141), "\u{03B2}", "the difference wins");
        assert_eq!(
            embedded.decode(0o142),
            "\u{03B2}",
            "the table fills the rest"
        );
        assert_eq!(embedded.decode(0xD8), "\u{00AC}", "logicalnot, not a guess");

        let dingbats = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >>",
            &[],
            &[],
        );
        assert_eq!(dingbats.decode(0o041), "\u{2701}", "a1");
        assert_eq!(dingbats.decode(0o315), "\u{278D}", "a153");
        assert_eq!(dingbats.decode(0o200), "\u{FFFD}", "unassigned");
        assert_eq!(dingbats.decode(0o040), " ");
    }

    /// The name check keys on the family, so a text face is not excluded just
    /// for containing a picture family's name inside a longer one.
    #[test]
    fn the_picture_font_names_do_not_swallow_text_faces() {
        for base in ["/ABCDEF+SymbolicSans", "/Wingding", "/TimesNewRoman,Bold"] {
            let f = font_from(
                &format!(
                    "<< /Type /Font /Subtype /TrueType /BaseFont {base} \
                     /FontDescriptor 7 0 R >>"
                ),
                &[(6, &sfnt_program(&[(3, 0)]))],
                &[(7, "<< /Type /FontDescriptor /Flags 6 /FontFile2 6 0 R >>")],
            );
            assert!(f.winansi_high_codes, "{base} is a text face");
        }
    }

    /// Nor does a program built for the Macintosh: 0x92 is `í` there, not an
    /// apostrophe, so WinAnsiEncoding would be actively wrong.
    #[test]
    fn a_macintosh_only_font_does_not_guess_at_its_high_codes() {
        let f = font_from(
            "<< /Type /Font /Subtype /TrueType /BaseFont /Palatino \
             /FirstChar 32 /LastChar 215 /FontDescriptor 7 0 R >>",
            &[(6, &sfnt_program(&[(1, 0)]))],
            &[(7, "<< /Type /FontDescriptor /Flags 34 /FontFile2 6 0 R >>")],
        );
        assert_eq!(f.decode(0x92), "\u{FFFD}");
        assert_eq!(f.decode(0xD5), "\u{FFFD}");
    }

    /// The fallback fills gaps and nothing else: every code StandardEncoding
    /// defines must still decode to what it says, even for the font that is
    /// allowed to guess, or a font that was reading correctly would quietly
    /// change meaning.
    // Covers ISO 32000-1 Annex D.2.
    #[test]
    fn the_winansi_fallback_never_overrides_standard_encoding() {
        let f = font_from(
            "<< /Type /Font /Subtype /TrueType /BaseFont /OPPEKN+TimesNewRoman \
             /FontDescriptor 7 0 R >>",
            &[(6, &sfnt_program(&[(3, 0)]))],
            &[(7, "<< /Type /FontDescriptor /Flags 6 /FontFile2 6 0 R >>")],
        );
        assert!(f.winansi_high_codes, "this font is allowed to guess");
        for byte in 0..=255u8 {
            let Some(want) = encodings::standard(byte) else {
                continue;
            };
            assert_eq!(
                f.decode(u32::from(byte)),
                want.to_string(),
                "code {byte:#04X} must keep its StandardEncoding character",
            );
        }
        assert_eq!(f.decode(0x95), "\u{2022}");
        for unused in [0x7F, 0x81, 0x8D, 0x8F, 0x90, 0x9D] {
            assert_eq!(f.decode(unused), "\u{FFFD}", "{unused:#04X} is a guess");
        }
    }

    /// A `/FontFile2` whose trailing `/Filter` is an image codec is refused
    /// by the checked fetch, so its bytes — a passthrough codestream, here
    /// deliberately a valid sfnt to prove the refusal happens on the label —
    /// contribute no WinAnsi evidence. Before the refusal, whatever the
    /// codestream happened to contain decided how codes >= 128 read.
    #[test]
    fn an_image_codec_font_program_offers_no_winansi_evidence() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> >>",
        );
        b.object(
            5,
            "<< /Type /Font /Subtype /TrueType /BaseFont /OPPEKN+TimesNewRoman \
             /FontDescriptor 7 0 R >>",
        );
        b.stream(6, "/Filter /DCTDecode", &sfnt_program(&[(3, 0)]));
        b.object(7, "<< /Type /FontDescriptor /Flags 6 /FontFile2 6 0 R >>");
        let doc = Document::load(b.build(1)).unwrap();
        let obj = doc.get(ObjRef { num: 5, gen: 0 }).unwrap();
        let f = block_on(Font::load(&Immediate(&doc), obj.as_dict().unwrap()));
        assert!(
            !f.winansi_high_codes,
            "a refused program is no evidence at all"
        );
        assert_eq!(f.decode(0x92), "\u{FFFD}");
    }

    /// Builds a document whose object 5 is a Type1 font carrying the given
    /// `/ToUnicode` stream. The CMap maps code 65 to U+03A9, so the two
    /// outcomes read apart: `Ω` when the mapping is honored, `A` (falling
    /// through to StandardEncoding) when the stream is refused.
    fn font_with_tounicode(stream_dict: &str, data: &[u8]) -> Font {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> >>",
        );
        b.object(
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 8 0 R >>",
        );
        b.stream(8, stream_dict, data);
        let doc = Document::load(b.build(1)).unwrap();
        let obj = doc.get(ObjRef { num: 5, gen: 0 }).unwrap();
        block_on(Font::load(&Immediate(&doc), obj.as_dict().unwrap()))
    }

    const OMEGA_CMAP: &[u8] = b"1 begincodespacerange <00> <FF> endcodespacerange\n\
                                1 beginbfchar <41> <03A9> endbfchar";

    /// A `/ToUnicode` whose trailing `/Filter` is an image codec is refused,
    /// never token-scanned: the bytes here are deliberately a valid CMap to
    /// prove the refusal happens on the label, not on the content.
    #[test]
    fn an_image_codec_tounicode_is_refused_not_parsed() {
        let f = font_with_tounicode("/Filter /DCTDecode", OMEGA_CMAP);
        assert_eq!(f.decode(65), "A", "the mapping must not apply");
    }

    /// The inverse of the refusal: a benign trailing filter the decoder can
    /// run (here ASCIIHexDecode) must keep working — over-refusal would
    /// silently strip the mappings from every compressed ToUnicode.
    // Covers ISO 32000-1 §9.10.3.
    #[test]
    fn a_hex_encoded_tounicode_still_reads() {
        let hex: Vec<u8> = OMEGA_CMAP
            .iter()
            .flat_map(|b| format!("{b:02X}").into_bytes())
            .chain(*b">")
            .collect();
        let f = font_with_tounicode("/Filter /ASCIIHexDecode", &hex);
        assert_eq!(f.decode(65), "\u{3A9}", "the mapping must apply");
    }

    // Covers ISO 32000-1 §9.2.4, §9.6.2.1 and §9.6.6.1.
    #[test]
    fn differences_and_widths() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Custom \
             /Encoding << /BaseEncoding /WinAnsiEncoding \
             /Differences [65 /alpha /uni0042] >> \
             /FirstChar 65 /Widths [600 700] >>",
            &[],
            &[],
        );
        assert_eq!(f.decode(65), "\u{3B1}"); // /alpha
        assert_eq!(f.decode(66), "B"); // /uni0042
        assert_eq!(f.decode(67), "C"); // untouched base
        assert_eq!(f.width(one(65)), 600.0);
        assert_eq!(f.width(one(66)), 700.0);
        assert_eq!(f.width(one(67)), 500.0); // default
    }

    // Covers ISO 32000-1 §9.6.2.1 and §9.8.1.
    #[test]
    fn missing_width_from_descriptor() {
        let f = font_from(
            "<< /Type /Font /Subtype /TrueType /BaseFont /X \
             /FontDescriptor << /Type /FontDescriptor /MissingWidth 300 >> >>",
            &[],
            &[],
        );
        assert_eq!(f.width(one(65)), 300.0);
    }

    // Covers ISO 32000-1 §14.8.2.4, §14.8.2.4.2 and §9.10.2.
    #[test]
    fn tounicode_beats_encoding() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /X \
             /Encoding /WinAnsiEncoding /ToUnicode 6 0 R >>",
            &[(6, b"1 beginbfchar <41> <0058> endbfchar")],
            &[],
        );
        assert_eq!(f.decode(0x41), "X"); // ToUnicode wins over WinAnsi 'A'
        assert_eq!(f.decode(0x42), "B"); // falls through to WinAnsi
    }

    // Covers ISO 32000-1 §9.5, §9.7.2, §9.7.4.1, §9.7.4.3 and §9.7.6.1.
    #[test]
    fn type0_font() {
        let cmap: &[u8] = b"1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
                            1 beginbfchar <0001> <03A9> endbfchar";
        let f = font_from(
            "<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /Identity-H \
             /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 \
             /DW 800 /W [1 [500 600] 10 12 250] >>] /ToUnicode 6 0 R >>",
            &[(6, cmap)],
            &[],
        );
        assert!(!f.simple);
        assert_eq!(f.codes(b"\x00\x01\x00\x02"), vec![two(1), two(2)]);
        assert_eq!(
            f.codes(b"\x00\x01\x07"),
            vec![two(1), CharCode { code: 7, len: 1 }]
        ); // odd tail
        assert_eq!(f.decode(1), "\u{3A9}");
        assert_eq!(f.decode(2), "\u{FFFD}"); // ToUnicode only for Type0
        assert_eq!(f.width(two(1)), 500.0);
        assert_eq!(f.width(two(2)), 600.0);
        assert_eq!(f.width(two(10)), 250.0);
        assert_eq!(f.width(two(12)), 250.0);
        assert_eq!(f.width(two(99)), 800.0); // /DW
        assert!(!f.is_space(two(32)));
    }

    /// A predefined Shift-JIS CMap: 1-byte and 2-byte codes split by the
    /// codespaces, `/W` keys on the CID the CMap yields (843 for あ, not
    /// the code 0x82A0), and with no `/ToUnicode` the Japan1 collection's
    /// own mapping supplies the Unicode.
    // Covers ISO 32000-1 §9.10.2, §9.3.3, §9.7.3 and §9.7.5.2.
    #[test]
    fn type0_predefined_rksj_maps_codes_to_cids() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /90ms-RKSJ-H \
             /DescendantFonts [<< /Type /Font /Subtype /CIDFontType0 \
             /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 2 >> \
             /DW 1000 /W [843 [750]] >>] >>",
            &[],
            &[],
        );
        assert!(!f.simple);
        assert!(!f.vertical);
        assert!(f.encoding_known);
        assert_eq!(f.codes(b"A\x82\xA0"), vec![one(65), two(0x82A0)]);
        assert_eq!(f.width(two(0x82A0)), 750.0);
        assert_eq!(f.width(two(0x82A1)), 1000.0); // /DW
        let mut s = String::new();
        f.decode_into(two(0x82A0), &mut s);
        assert_eq!(s, "あ");
        assert!(f.is_space(one(32)), "RKSJ reads byte 32 as a 1-byte code");
        assert!(!f.is_space(two(32)));
    }

    /// The vertical form: WMode from the CMap, `/W2` displacements keyed
    /// on the CID (the rotated variant's), `/DW2` for the rest, and
    /// Unicode answered by the horizontal base so punctuation reads as
    /// the character rather than a presentation form.
    // Covers ISO 32000-1 §9.7.4.3.
    #[test]
    fn type0_predefined_rksj_vertical() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /90ms-RKSJ-V \
             /DescendantFonts [<< /Type /Font /Subtype /CIDFontType0 \
             /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) >> \
             /DW2 [880 -1200] /W2 [7887 [-500 250 880]] >>] >>",
            &[],
            &[],
        );
        assert!(f.vertical);
        assert_eq!(f.vwidth(two(0x8141)), -500.0); // 、 maps to CID 7887
        assert_eq!(f.vwidth(two(0x82A0)), -1200.0); // /DW2
        let mut s = String::new();
        f.decode_into(two(0x8141), &mut s);
        assert_eq!(s, "、");
    }

    /// The `c1 c2 w1 vx vy` form of `/W2`, and the -1000 default without
    /// a `/DW2`.
    // Covers ISO 32000-1 §9.7.4.3.
    #[test]
    fn w2_range_form_and_default() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /Identity-V \
             /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 \
             /W2 [10 12 -800 500 880] >>] >>",
            &[],
            &[],
        );
        assert!(f.vertical, "Identity-V is writing mode 1");
        assert_eq!(f.vwidth(two(10)), -800.0);
        assert_eq!(f.vwidth(two(12)), -800.0);
        assert_eq!(f.vwidth(two(13)), -1000.0); // default
    }

    /// An embedded CMap stream as `/Encoding`: 1-byte codes split per its
    /// codespace and map through its cidranges — previously ignored and
    /// read as 2-byte identity.
    // Covers ISO 32000-1 §9.7.5.3.
    #[test]
    fn type0_embedded_cmap_stream() {
        let cmap: &[u8] = b"1 begincodespacerange <00> <FF> endcodespacerange\n\
                            1 begincidrange <41> <5A> 100 endcidrange";
        let f = font_from(
            "<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding 6 0 R \
             /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 \
             /DW 1000 /W [100 [650]] >>] >>",
            &[(6, cmap)],
            &[],
        );
        assert!(f.encoding_known);
        assert_eq!(f.codes(b"AB"), vec![one(0x41), one(0x42)]);
        assert_eq!(f.width(one(0x41)), 650.0); // /W keys on CID 100
        assert_eq!(f.width(one(0x42)), 1000.0);
    }

    /// A named CMap that resolves to nothing keeps today's behavior —
    /// 2-byte code==CID — and says so on the loaded font.
    #[test]
    fn type0_unresolvable_encoding_stays_identity_and_is_noted() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /NotACMap-H \
             /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 \
             /DW 800 >>] >>",
            &[],
            &[],
        );
        assert!(!f.encoding_known);
        assert!(!f.vertical);
        assert_eq!(f.codes(b"\x00\x41"), vec![two(0x41)]);
        assert_eq!(f.width(two(0x41)), 800.0);
    }

    #[test]
    fn huge_first_char_widths_do_not_overflow() {
        // /FirstChar u32::MAX: the second /Widths entry would overflow.
        let f = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Custom \
             /FirstChar 4294967295 /Widths [600 700] >>",
            &[],
            &[],
        );
        assert_eq!(f.width(one(u32::MAX)), 600.0);
        assert_eq!(f.width(one(65)), 500.0); // overflowed entry dropped
    }

    #[test]
    fn differences_start_at_u32_max_does_not_overflow() {
        let f = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding << /Differences [4294967295 /a /b] >> >>",
            &[],
            &[],
        );
        assert_eq!(f.decode(65), "A"); // base table untouched, no panic
                                       // Same start code reached via a Real that saturates to u32::MAX.
        let g = font_from(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding << /Differences [5000000000.0 /a /b] >> >>",
            &[],
            &[],
        );
        assert_eq!(g.decode(65), "A");
    }

    #[test]
    fn huge_cid_w_list_start_does_not_overflow() {
        // List form of /W with start CID u32::MAX: the second width
        // entry would overflow.
        let f = font_from(
            "<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /Identity-H \
             /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 \
             /DW 800 /W [4294967295 [10 20]] >>] >>",
            &[],
            &[],
        );
        assert_eq!(f.width(two(u32::MAX)), 10.0);
        assert_eq!(f.width(two(0)), 800.0); // overflowed entry dropped -> /DW
    }

    #[test]
    fn fallback_font_uses_standard() {
        let f = Font::fallback();
        assert_eq!(f.decode(65), "A");
        assert_eq!(f.decode(0xA9), "\u{27}"); // Standard quotesingle
        assert_eq!(f.decode(0), "\u{FFFD}");
        assert_eq!(f.width(one(65)), 500.0);
    }
}
