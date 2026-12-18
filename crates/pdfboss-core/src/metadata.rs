//! Optional metadata outside the text fields of the information dictionary.

use crate::tree::{resolved_dict, Entries};
use crate::{decoded_stream_data_with, AsyncObjectSource, Dict, Object, Result};

/// Whether the document has been trapped for printing (ISO 32000-1 §14.3.3,
/// Table 317). The value is a PDF name, not a boolean.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Trapped {
    True,
    False,
    #[default]
    Unknown,
}

impl Trapped {
    /// PDF name without the leading slash.
    pub fn as_name(self) -> &'static str {
        match self {
            Self::True => "True",
            Self::False => "False",
            Self::Unknown => "Unknown",
        }
    }
}

/// Read `/Info /Trapped`, defaulting missing or malformed entries to
/// `/Unknown` (ISO 32000-1 §14.3.3).
pub async fn trapped_with<S: AsyncObjectSource>(src: S, trailer: &Dict) -> Trapped {
    let Some(info) = trailer.get("Info") else {
        return Trapped::Unknown;
    };
    let Some(dict) = resolved_dict(&src, info).await else {
        return Trapped::Unknown;
    };
    Entries {
        src: &src,
        dict: &dict,
    }
    .named("Trapped", |name| match name {
        "True" => Some(Trapped::True),
        "False" => Some(Trapped::False),
        _ => None,
    })
    .await
    .unwrap_or_default()
}

/// The catalog's decoded XMP packet, independent of `/Info` (ISO 32000-1 §14.3.2).
pub async fn xmp_metadata_with<S: AsyncObjectSource>(
    src: S,
    trailer: &Dict,
) -> Result<Option<Vec<u8>>> {
    let Some(root) = trailer.get("Root") else {
        return Ok(None);
    };
    let Object::Dict(catalog) = src.resolve(root).await? else {
        return Ok(None);
    };
    metadata_stream_with(src, &catalog).await
}

/// Decoded XML bytes from a catalog, page, XObject or other component's
/// `/Metadata` entry (ISO 32000-1 §14.3.2). Missing or mistyped entries
/// return `None`. Filter errors propagate. The XML is not interpreted.
pub async fn metadata_stream_with<S: AsyncObjectSource>(
    src: S,
    owner: &Dict,
) -> Result<Option<Vec<u8>>> {
    let Some(entry) = owner.get("Metadata") else {
        return Ok(None);
    };
    let Object::Stream(stream) = src.resolve(entry).await? else {
        return Ok(None);
    };
    for (key, expected) in [("Type", "Metadata"), ("Subtype", "XML")] {
        let Some(value) = stream.dict.get(key) else {
            return Ok(None);
        };
        if !matches!(src.resolve(value).await?, Object::Name(name) if name.0 == expected) {
            return Ok(None);
        }
    }
    decoded_stream_data_with(src, &stream).await.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Document, Error};
    use pdfboss_testkit::PdfBuilder;

    // Covers ISO 32000-1 §14.3.3.
    #[test]
    fn trapped_is_a_name_and_defaults_to_unknown() {
        for (entry, expected) in [
            ("/Trapped /True", Trapped::True),
            ("/Trapped 4 0 R", Trapped::False),
            ("/Trapped /Unknown", Trapped::Unknown),
            ("/Trapped true", Trapped::Unknown),
            ("/Trapped /Other", Trapped::Unknown),
            ("", Trapped::Unknown),
        ] {
            let mut b = PdfBuilder::new().trailer_extra("/Info 3 0 R");
            b.object(1, "<< /Type /Catalog >>");
            b.object(3, &format!("<< /Title (Report) {entry} >>"));
            b.object(4, "/False");
            let doc = Document::load(b.build(1)).unwrap();
            assert_eq!(doc.trapped(), expected, "{entry}");
            assert_eq!(doc.metadata().title.as_deref(), Some("Report"));
        }
    }

    // Covers ISO 32000-1 §14.3.2.
    #[test]
    fn catalog_and_component_metadata_are_independent() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R /Metadata 4 0 R >>");
        b.object(2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
        b.object(3, "<< /Type /Page /Parent 2 0 R /Metadata 5 0 R >>");
        b.stream(4, "/Type /Metadata /Subtype 6 0 R", b"\xef\xbb\xbf<doc/>");
        b.stream(
            5,
            "/Type /Metadata /Subtype /XML /Filter /ASCIIHexDecode",
            b"3C702F3E>",
        );
        b.object(6, "/XML");
        let doc = Document::load(b.build(1)).unwrap();
        assert_eq!(doc.xmp_metadata().unwrap().unwrap(), b"\xef\xbb\xbf<doc/>");
        let page = doc.page(0).unwrap();
        assert_eq!(doc.metadata_stream(page.dict()).unwrap().unwrap(), b"<p/>");
        assert_eq!(doc.metadata_stream(&Dict::new()).unwrap(), None);
        assert_eq!(doc.trapped(), Trapped::Unknown);
    }

    // Covers ISO 32000-1 §14.3.2.
    #[test]
    fn metadata_rejects_other_streams_and_reports_filter_errors() {
        for attrs in [
            "/Subtype /XML",
            "/Type /Metadata /Subtype /Other",
            "/Type /XObject /Subtype /XML",
        ] {
            let mut b = PdfBuilder::new();
            b.object(1, "<< /Type /Catalog /Metadata 2 0 R >>");
            b.stream(2, attrs, b"<x/>");
            assert_eq!(
                Document::load(b.build(1)).unwrap().xmp_metadata().unwrap(),
                None
            );
        }
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Metadata 2 0 R >>");
        b.stream(
            2,
            "/Type /Metadata /Subtype /XML /Filter /DCTDecode",
            b"not XML",
        );
        let doc = Document::load(b.build(1)).unwrap();
        assert!(matches!(
            doc.xmp_metadata(),
            Err(Error::UnsupportedFilter(_))
        ));
    }
}
