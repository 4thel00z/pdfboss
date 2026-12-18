//! The document's natural language (ISO 32000-1 §14.9.2): the catalog's
//! `/Lang`, the default for every piece of text a structure element or a
//! marked-content sequence does not tag with a language of its own,
//! and language selection in multi-language text arrays.

use crate::hash::FastSet;
use crate::object::{decode_text_string, Dict, Object};
use crate::source::AsyncObjectSource;
use crate::tree::resolved_dict;

/// The language the catalog declares for the document's text (`/Lang`),
/// decoded as a text string, or `None` when the catalog declares none or
/// the entry is not a string. A structure element's or a marked-content
/// sequence's own `/Lang` overrides it for their text (`Placement::lang`,
/// and `lang` on the text crate's spans).
///
/// Covers ISO 32000-1 §14.9.2.
pub async fn language_with<S: AsyncObjectSource>(src: &S, trailer: &Dict) -> Option<String> {
    let catalog = resolved_dict(src, trailer.get("Root")?).await?;
    catalog_language_with(src, &catalog).await
}

/// Reads the default language from an already resolved document catalog.
///
/// Covers ISO 32000-1 §14.9.2.3.
pub async fn catalog_language_with<S: AsyncObjectSource>(
    src: &S,
    catalog: &Dict,
) -> Option<String> {
    text_string_with(src, catalog.get("Lang")?).await
}

async fn text_string_with<S: AsyncObjectSource>(src: &S, value: &Object) -> Option<String> {
    let value = src.resolve(value).await.ok()?;
    Some(decode_text_string(value.as_str_bytes()?))
}

/// A language identifier as `/Lang` entries spell it (ISO 32000-1
/// §14.9.2.2, the RFC 3066 form): a primary language subtag, then subtags
/// separated by hyphens, the second one a country code when it has two
/// letters. Case carries no meaning in a tag; the language comes out in
/// lower case and the country in upper case, as they are usually written,
/// and the other subtags as written.
///
/// Covers ISO 32000-1 §14.9.2.2.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LanguageTag {
    /// The primary subtag: an ISO 639 language code, or `i` for a registered
    /// and `x` for a private-use tag.
    pub language: String,
    /// The ISO 3166 country code, when the second subtag has two letters.
    pub country: Option<String>,
    /// The subtags after the language and the country, as written.
    pub subtags: Vec<String>,
}

impl LanguageTag {
    /// Longest subtag RFC 3066 allows.
    const MAX_SUBTAG: usize = 8;

    /// Parses `tag`, surrounding whitespace ignored; `None` when it is not a
    /// well-formed tag: an empty subtag, a subtag longer than eight
    /// characters, a character outside ASCII letters (and digits after the
    /// first subtag), or a separator other than the hyphen.
    pub fn parse(tag: &str) -> Option<LanguageTag> {
        let mut subtags = tag.trim().split('-');
        let language = subtags.next()?;
        if !Self::is_subtag(language, false) {
            return None;
        }
        let mut rest: Vec<&str> = subtags.collect();
        if !rest.iter().all(|subtag| Self::is_subtag(subtag, true)) {
            return None;
        }
        let country = match rest.first() {
            Some(second)
                if second.len() == 2 && second.bytes().all(|b| b.is_ascii_alphabetic()) =>
            {
                Some(rest.remove(0).to_ascii_uppercase())
            }
            _ => None,
        };
        Some(LanguageTag {
            language: language.to_ascii_lowercase(),
            country,
            subtags: rest.into_iter().map(str::to_string).collect(),
        })
    }

    /// One to eight ASCII letters, digits allowed too after the first subtag.
    fn is_subtag(subtag: &str, digits: bool) -> bool {
        !subtag.is_empty()
            && subtag.len() <= Self::MAX_SUBTAG
            && subtag
                .bytes()
                .all(|b| b.is_ascii_alphabetic() || (digits && b.is_ascii_digit()))
    }
}

/// A multi-language text array, such as the alternate descriptions in a
/// media clip's `/Alt` entry.
///
/// Covers ISO 32000-1 §14.9.2.4.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiLanguageText {
    /// Decoded (language identifier, text) pairs in array order. The empty
    /// identifier marks the default text.
    pub entries: Vec<(String, String)>,
}

impl MultiLanguageText {
    /// Selects text for `language` without regard to ASCII case. An exact
    /// match takes priority over the first more specific tag, then the
    /// default. Requesting `en` can select `en-GB`, but not vice versa.
    ///
    /// Covers ISO 32000-1 §14.9.2.4.
    pub fn select(&self, language: &str) -> Option<&str> {
        let mut prefix = None;
        let mut default = None;
        for (tag, text) in &self.entries {
            if tag.eq_ignore_ascii_case(language) {
                return Some(text);
            }
            if tag.is_empty() {
                default = Some(text.as_str());
            } else if prefix.is_none()
                && tag
                    .split_at_checked(language.len())
                    .is_some_and(|(head, tail)| {
                        tail.starts_with('-') && head.eq_ignore_ascii_case(language)
                    })
            {
                prefix = Some(text.as_str());
            }
        }
        prefix.or(default)
    }
}

/// Reads a multi-language text array, resolving both the array and its
/// strings. Returns `None` for a non-array. Skips incomplete or malformed
/// pairs and keeps the first readable pair for each identifier.
///
/// Covers ISO 32000-1 §14.9.2.4.
pub async fn multi_language_text_with<S: AsyncObjectSource>(
    src: &S,
    value: &Object,
) -> Option<MultiLanguageText> {
    let array = src.resolve(value).await.ok()?;
    let mut entries = Vec::new();
    let mut seen = FastSet::default();
    for [identifier, text] in array.as_array()?.as_chunks::<2>().0 {
        let Some(tag) = text_string_with(src, identifier).await else {
            continue;
        };
        if !tag.is_empty() && (tag.trim() != tag || LanguageTag::parse(&tag).is_none()) {
            continue;
        }
        let Some(text) = text_string_with(src, text).await else {
            continue;
        };
        if seen.insert(tag.to_ascii_lowercase()) {
            entries.push((tag, text));
        }
    }
    Some(MultiLanguageText { entries })
}

#[cfg(test)]
mod tests {
    use super::{multi_language_text_with, LanguageTag, MultiLanguageText};
    use crate::{block_on, Document, Immediate, ObjRef};
    use pdfboss_testkit::PdfBuilder;

    fn doc(catalog_extra: &str, objects: &[(u32, &str)]) -> Document {
        let mut b = PdfBuilder::new();
        b.object(
            1,
            &format!("<< /Type /Catalog /Pages 2 0 R {catalog_extra} >>"),
        );
        b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        b.object(3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>");
        for (num, body) in objects {
            b.object(*num, body);
        }
        Document::load(b.build(1)).unwrap()
    }

    fn clip_alt(value: &str, objects: &[(u32, &str)]) -> Option<MultiLanguageText> {
        let document = doc(
            &format!("/Clip << /Type /MediaClip /S /MCD /Alt {value} >>"),
            objects,
        );
        let root = document.get(ObjRef { num: 1, gen: 0 }).unwrap();
        let alt = root.as_dict()?.get_dict("Clip")?.get("Alt")?;
        block_on(multi_language_text_with(&Immediate(&document), alt))
    }

    // Covers ISO 32000-1 §14.9.2.4.
    #[test]
    fn multi_language_text_prefers_exact_then_first_more_specific_then_default() {
        let alt = clip_alt(
            "[() (default) (en-GB) (British) (EN) (English) (fr-CA) (Canada) (fr-FR) (France)]",
            &[],
        )
        .unwrap();
        assert_eq!(alt.select("en"), Some("English"));
        assert_eq!(alt.select("EN-gb"), Some("British"));
        assert_eq!(alt.select("FR"), Some("Canada"));
        assert_eq!(alt.select("en-US"), Some("default"));
        assert_eq!(alt.select("fr-C"), Some("default"));
        assert_eq!(alt.select(""), Some("default"));
    }

    // Covers ISO 32000-1 §14.9.2.4.
    #[test]
    fn multi_language_text_resolves_and_decodes_both_strings() {
        let alt = clip_alt(
            "4 0 R",
            &[
                (4, "[5 0 R 6 0 R (de) <A0> (zh-Hant-TW) ()]"),
                (5, "<FEFF00660072>"),
                (6, "<FEFF00C9007400E9>"),
            ],
        )
        .unwrap();
        assert_eq!(alt.select("fr"), Some("Été"));
        assert_eq!(alt.select("de"), Some("€"));
        assert_eq!(alt.select("ZH-hant"), Some(""));
        assert_eq!(alt.select("fr-CA"), None);
    }

    // Covers ISO 32000-1 §14.9.2.4.
    #[test]
    fn multi_language_text_skips_bad_pairs_without_shifting_identifiers() {
        assert!(clip_alt("(not an array)", &[]).is_none());
        assert!(clip_alt("99 0 R", &[]).is_none());
        let alt = clip_alt(
            concat!(
                "[/en (name) (bad_tag) (invalid) ( ) (space) (de) null (fr) 99 0 R ",
                "(de) (first) (DE) (second) () (fallback) () (duplicate) (es)]",
            ),
            &[],
        )
        .unwrap();
        assert_eq!(
            alt.entries,
            [
                ("de".to_string(), "first".to_string()),
                (String::new(), "fallback".to_string()),
            ]
        );
    }

    // Covers ISO 32000-1 §14.9.2.
    #[test]
    fn the_catalog_lang_is_the_document_language() {
        assert_eq!(
            doc("/Lang (en-US)", &[]).language().as_deref(),
            Some("en-US")
        );
        assert_eq!(
            doc("/Lang <FEFF00640065>", &[]).language().as_deref(),
            Some("de")
        );
        assert_eq!(
            doc("/Lang 4 0 R", &[(4, "(fr)")]).language().as_deref(),
            Some("fr")
        );
        assert_eq!(doc("", &[]).language(), None);
        assert_eq!(doc("/Lang 7", &[]).language(), None);
    }

    // Covers ISO 32000-1 §14.9.2.2.
    #[test]
    fn language_tags_split_into_language_and_country() {
        let tag = LanguageTag::parse("en-US").unwrap();
        assert_eq!(tag.language, "en");
        assert_eq!(tag.country.as_deref(), Some("US"));
        assert!(tag.subtags.is_empty());
        // Case is not significant; the usual spelling comes out.
        let tag = LanguageTag::parse(" EN-us ").unwrap();
        assert_eq!(
            (tag.language.as_str(), tag.country.as_deref()),
            ("en", Some("US"))
        );
        let tag = LanguageTag::parse("de").unwrap();
        assert_eq!((tag.language.as_str(), tag.country), ("de", None));
        // A second subtag of another length is not a country; later subtags
        // stay as written.
        let tag = LanguageTag::parse("zh-Hant-TW").unwrap();
        assert_eq!(tag.language, "zh");
        assert_eq!(tag.country, None);
        assert_eq!(tag.subtags, ["Hant", "TW"]);
        // The registered and private-use prefixes are primary subtags too.
        let tag = LanguageTag::parse("x-pdfboss").unwrap();
        assert_eq!(
            (tag.language.as_str(), tag.subtags.as_slice()),
            ("x", ["pdfboss".to_string()].as_slice())
        );
        assert_eq!(LanguageTag::parse("i-klingon").unwrap().language, "i");
        for bad in [
            "",
            "-en",
            "en-",
            "en--US",
            "en_US",
            "toolongsubtag",
            "en-1234567890",
            "en US",
            "éé",
        ] {
            assert!(LanguageTag::parse(bad).is_none(), "{bad:?}");
        }
        assert_eq!(
            doc("/Lang (en-GB)", &[])
                .language_tag()
                .unwrap()
                .country
                .as_deref(),
            Some("GB")
        );
        assert!(doc("/Lang (not a tag)", &[]).language_tag().is_none());
    }
}
