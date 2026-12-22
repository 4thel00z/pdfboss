//! Portable collections and file-specific values (ISO 32000-1 §12.3.5 and §7.11.6).

use std::collections::BTreeMap;

use super::bytes_entry;
use crate::date::Date;
use crate::names::{names_with, NameTree};
use crate::object::{decode_text_string, Dict, Object};
use crate::source::AsyncObjectSource;
use crate::tree::{resolved_dict, Entries};

/// The initial `/View` (ISO 32000-1 §12.3.5, Table 155).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CollectionView {
    #[default]
    Details,
    Tiles,
    Hidden,
}

/// A schema entry (ISO 32000-1 §12.3.5, Tables 156 and 157).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionField {
    /// `/Subtype`: S, D or N for item data; F, Desc, ModDate, CreationDate
    /// or Size for file metadata. Other names are retained as written.
    pub subtype: String,
    /// `/N`, the decoded column title.
    pub name: String,
    /// `/O`, the relative column position, if specified.
    pub order: Option<i64>,
    /// `/V`, initially true unless specified otherwise.
    pub visible: bool,
    /// `/E`, initially false unless specified otherwise.
    pub editable: bool,
}

/// One field in the declared sort order (ISO 32000-1 §12.3.5, Table 158).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionSortKey {
    pub field: String,
    pub ascending: bool,
}

/// Item data without the display prefix (ISO 32000-1 §7.11.6, Tables 48 and 49).
#[derive(Debug, Clone, PartialEq)]
pub enum CollectionValue {
    Text(String),
    Date(Date),
    Integer(i64),
    Real(f64),
}

/// A plain value or a subitem dictionary (ISO 32000-1 §7.11.6, Table 49).
#[derive(Debug, Clone, PartialEq)]
pub struct CollectionSubitem {
    /// The plain value or the dictionary's optional `/D`.
    pub value: Option<CollectionValue>,
    /// `/P` is for display only, never part of the sort value.
    pub prefix: Option<String>,
}

/// A file specification's `/CI`, keyed by schema field (ISO 32000-1 §7.11.6).
pub type CollectionItem = BTreeMap<String, CollectionSubitem>;

/// The catalog's `/Collection` (ISO 32000-1 §12.3.5, Table 155).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Collection {
    pub view: CollectionView,
    /// `/D` as a byte-exact `/EmbeddedFiles` key. None selects the containing PDF.
    pub initial_file: Option<Vec<u8>>,
    /// `/Schema` by field key, without synthesizing absent columns.
    pub schema: BTreeMap<String, CollectionField>,
    /// `/Sort` in priority order. The reader does not reorder files.
    pub sort: Vec<CollectionSortKey>,
    /// Explicit `/CI` dictionaries by raw `/EmbeddedFiles` key. Files without
    /// `/CI` are still collection members; see [super::embedded_files_with].
    pub items: BTreeMap<Vec<u8>, CollectionItem>,
}

async fn has_type<S: AsyncObjectSource>(entries: &Entries<'_, S>, expected: &str) -> bool {
    match entries.value("Type").await {
        None | Some(Object::Null) => true,
        Some(Object::Name(name)) => name.0 == expected,
        _ => false,
    }
}

async fn dictionary<S: AsyncObjectSource>(
    src: &S,
    object: &Object,
    expected: &str,
) -> Option<Dict> {
    let Object::Dict(dict) = src.resolve(object).await.ok()? else {
        return None;
    };
    has_type(&Entries { src, dict: &dict }, expected)
        .await
        .then_some(dict)
}

// Covers ISO 32000-1 §12.3.5, Tables 156 and 157.
async fn schema_with<S: AsyncObjectSource>(
    src: &S,
    object: &Object,
) -> BTreeMap<String, CollectionField> {
    let mut fields = BTreeMap::new();
    let Some(schema) = dictionary(src, object, "CollectionSchema").await else {
        return fields;
    };
    for (key, object) in schema.iter() {
        if key.0 == "Type" {
            continue;
        }
        let Some(dict) = dictionary(src, object, "CollectionField").await else {
            continue;
        };
        let entries = Entries { src, dict: &dict };
        let Some(Object::Name(subtype)) = entries.value("Subtype").await else {
            continue;
        };
        let Some(name) = entries.text("N").await else {
            continue;
        };
        fields.insert(
            key.0.clone(),
            CollectionField {
                subtype: subtype.0,
                name,
                order: entries.value("O").await.and_then(|o| o.as_int()),
                visible: entries.flag("V").await.unwrap_or(true),
                editable: entries.flag("E").await.unwrap_or(false),
            },
        );
    }
    fields
}

// Covers ISO 32000-1 §12.3.5, Table 158.
async fn sort_with<S: AsyncObjectSource>(src: &S, object: &Object) -> Vec<CollectionSortKey> {
    let Some(dict) = dictionary(src, object, "CollectionSort").await else {
        return Vec::new();
    };
    let entries = Entries { src, dict: &dict };
    let fields = match entries.value("S").await {
        Some(Object::Array(fields)) => fields,
        Some(name @ Object::Name(_)) => vec![name],
        _ => return Vec::new(),
    };
    let directions = entries.value("A").await;
    let mut sort = Vec::new();
    // Preserve array positions even when a malformed field is skipped.
    for (index, field) in fields.iter().enumerate() {
        let Ok(Object::Name(name)) = src.resolve(field).await else {
            continue;
        };
        let ascending = match &directions {
            Some(Object::Bool(ascending)) => *ascending,
            Some(Object::Array(values)) if index < values.len() => {
                !matches!(src.resolve(&values[index]).await, Ok(Object::Bool(false)))
            }
            _ => true,
        };
        sort.push(CollectionSortKey {
            field: name.0,
            ascending,
        });
    }
    sort
}

// Covers ISO 32000-1 §7.11.6, Tables 48 and 49.
fn item_value(value: Object, subtype: Option<&str>) -> Option<CollectionValue> {
    match (subtype, value) {
        (Some("D"), Object::String(bytes)) => {
            Date::parse_pdf(&decode_text_string(&bytes)).map(CollectionValue::Date)
        }
        (Some("S") | None, Object::String(bytes)) => {
            Some(CollectionValue::Text(decode_text_string(&bytes)))
        }
        (Some("N") | None, Object::Int(n)) => Some(CollectionValue::Integer(n)),
        (Some("N") | None, Object::Real(n)) => Some(CollectionValue::Real(n)),
        _ => None,
    }
}

// A prefix may be present even when the optional /D is not.
async fn subitem_with<S: AsyncObjectSource>(
    src: &S,
    value: Object,
    subtype: Option<&str>,
) -> Option<CollectionSubitem> {
    if let Object::Dict(dict) = value {
        let entries = Entries { src, dict: &dict };
        if !has_type(&entries, "CollectionSubitem").await {
            return None;
        }
        let prefix = entries.text("P").await;
        let value = match entries.value("D").await {
            None | Some(Object::Null) => None,
            Some(data) => Some(item_value(data, subtype)?),
        };
        return Some(CollectionSubitem { value, prefix });
    }
    Some(CollectionSubitem {
        value: Some(item_value(value, subtype)?),
        prefix: None,
    })
}

/// Read a file specification's `/CI`, or return None for a missing or invalid
/// dictionary. The specification's own `/Type` is not checked, as in
/// [`super::file_spec_with`]. A declared field must match its schema type.
/// With no matching field, retain numbers and text without guessing whether
/// a string is a date.
///
/// Covers ISO 32000-1 §7.11.6.
pub async fn collection_item_with<S: AsyncObjectSource>(
    src: &S,
    file_spec: &Object,
    schema: &BTreeMap<String, CollectionField>,
) -> Option<CollectionItem> {
    let spec = resolved_dict(src, file_spec).await?;
    let dict = dictionary(src, spec.get("CI")?, "CollectionItem").await?;
    let mut item = CollectionItem::new();
    for (key, object) in dict.iter() {
        if key.0 == "Type" {
            continue;
        }
        let subtype = schema.get(&key.0).map(|field| field.subtype.as_str());
        let Ok(value) = src.resolve(object).await else {
            continue;
        };
        if let Some(subitem) = subitem_with(src, value, subtype).await {
            item.insert(key.0.clone(), subitem);
        }
    }
    Some(item)
}

/// Read the catalog's collection and explicit file items. A missing or
/// malformed collection returns None. An unknown initial file selects the
/// containing document. Field definitions and sort keys are not applied to
/// the file list.
///
/// Covers ISO 32000-1 §12.3.5 and §7.11.6.
pub async fn collection_with<S: AsyncObjectSource>(src: &S, trailer: &Dict) -> Option<Collection> {
    let catalog = resolved_dict(src, trailer.get("Root")?).await?;
    let dict = dictionary(src, catalog.get("Collection")?, "Collection").await?;
    let entries = Entries { src, dict: &dict };
    let view = entries
        .named("View", |name| match name {
            "T" => Some(CollectionView::Tiles),
            "H" => Some(CollectionView::Hidden),
            _ => None,
        })
        .await
        .unwrap_or_default();
    let schema = match dict.get("Schema") {
        Some(object) => schema_with(src, object).await,
        None => BTreeMap::new(),
    };
    let sort = match dict.get("Sort") {
        Some(object) => sort_with(src, object).await,
        None => Vec::new(),
    };
    let requested = bytes_entry(src, &dict, "D").await;
    let mut initial_file = None;
    let mut items = BTreeMap::new();
    for (key, spec) in names_with(src, trailer, NameTree::EmbeddedFiles).await {
        if requested.as_ref() == Some(&key) {
            initial_file = Some(key.clone());
        }
        if let Some(item) = collection_item_with(src, &spec, &schema).await {
            items.insert(key, item);
        }
    }
    Some(Collection {
        view,
        initial_file,
        schema,
        sort,
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{block_on, Document, Immediate, ObjRef};
    use pdfboss_testkit::PdfBuilder;

    fn doc(extra: &str, objects: &[(u32, &str)]) -> Document {
        let mut b = PdfBuilder::new();
        b.object(1, &format!("<< /Type /Catalog /Pages 2 0 R {extra} >>"));
        b.object(2, "<< /Type /Pages /Kids [] /Count 0 >>");
        for (num, body) in objects {
            b.object(*num, body);
        }
        b.stream(30, "/Type /EmbeddedFile", b"content");
        Document::load(b.build(1)).unwrap()
    }

    fn read(doc: &Document) -> Option<Collection> {
        block_on(collection_with(&Immediate(doc), &doc.xref().trailer))
    }

    // Covers ISO 32000-1 §12.3.5 and §7.11.6.
    #[test]
    fn collection_reads_indirect_schema_sort_and_file_items() {
        let doc = doc(
            "/Collection 3 0 R /Names << /EmbeddedFiles 4 0 R >>",
            &[
                (3, "<< /Type /Collection /View 5 0 R /D 6 0 R /Schema 7 0 R /Sort 8 0 R >>"),
                (4, "<< /Names [(other) 9 0 R <FEFF00E9> 10 0 R] >>"),
                (5, "/T"),
                (6, "<FEFF00E9>"),
                (7, "<< /Type /CollectionSchema /Subject 11 0 R /Sent << /Subtype /D /N (Sent) >> \
                     /Cost << /Subtype /N /N (Cost) >> /File << /Subtype /F /N (Name) >> >>"),
                (8, "<< /Type /CollectionSort /S 12 0 R /A 13 0 R >>"),
                (9, "<< /Type /Filespec /F (other) /EF << /F 30 0 R >> >>"),
                (10, "<< /Type /Filespec /F (letter.txt) /EF << /F 30 0 R >> /CI 14 0 R >>"),
                (11, "<< /Type /CollectionField /Subtype 15 0 R /N 16 0 R /O 17 0 R /V 18 0 R /E true >>"),
                (12, "[19 0 R /Sent /Cost]"),
                (13, "[18 0 R true]"),
                (14, "<< /Type /CollectionItem /Subject 20 0 R /Sent 21 0 R /Cost 22 0 R >>"),
                (15, "/S"),
                (16, "<FEFF005400E9>"),
                (17, "2"),
                (18, "false"),
                (19, "/Subject"),
                (20, "<< /Type /CollectionSubitem /D 23 0 R /P 24 0 R >>"),
                (21, "(D:20250301)"),
                (22, "12.5"),
                (23, "<FEFF00430061006600E9>"),
                (24, "(Re: )"),
            ],
        );
        let collection = read(&doc).unwrap();
        assert_eq!(collection.view, CollectionView::Tiles);
        let key = [0xfe, 0xff, 0, 0xe9].as_slice();
        assert_eq!(collection.initial_file.as_deref(), Some(key));
        assert_eq!(collection.schema.len(), 4);
        assert_eq!(
            collection.schema["Subject"],
            CollectionField {
                subtype: "S".into(),
                name: "Té".into(),
                order: Some(2),
                visible: false,
                editable: true,
            }
        );
        assert!(collection.schema["File"].visible);
        assert!(!collection.schema["File"].editable);
        assert_eq!(collection.schema["File"].order, None);
        let keys: Vec<_> = collection
            .sort
            .iter()
            .map(|s| (s.field.as_str(), s.ascending))
            .collect();
        assert_eq!(keys, [("Subject", false), ("Sent", true), ("Cost", true)]);
        assert_eq!(collection.items.len(), 1);
        let item = &collection.items[key];
        assert_eq!(item.len(), 3);
        assert_eq!(
            item["Subject"].value,
            Some(CollectionValue::Text("Café".into()))
        );
        assert_eq!(item["Subject"].prefix.as_deref(), Some("Re: "));
        assert_eq!(
            item["Sent"].value,
            Date::parse_pdf("D:20250301").map(CollectionValue::Date)
        );
        assert_eq!(item["Cost"].value, Some(CollectionValue::Real(12.5)));
        assert_eq!(doc.embedded_files().len(), 2);
    }

    // Covers ISO 32000-1 §7.11.6.
    #[test]
    fn collection_item_keeps_optional_prefix_and_skips_bad_values() {
        let doc = doc(
            "",
            &[
                (
                    3,
                    "<< /CI << /Count 9007199254740993 /Empty << /P (USD) >> /Text (2025) \
                 /Bad true /Nested << /D << /D (bad) >> >> /Wrong << /Type /Other /D 1 >> \
                 /Missing 70 0 R >> >>",
                ),
                (4, "<< /CI 8 >>"),
                (5, "<< /CI << /Type /Other >> >>"),
                (6, "(plain.txt)"),
            ],
        );
        let read = |num| {
            block_on(collection_item_with(
                &Immediate(&doc),
                &Object::Ref(ObjRef { num, gen: 0 }),
                &BTreeMap::new(),
            ))
        };
        let item = read(3).unwrap();
        assert_eq!(item.len(), 3);
        assert_eq!(
            item["Count"].value,
            Some(CollectionValue::Integer(9_007_199_254_740_993))
        );
        assert_eq!(item["Empty"].value, None);
        assert_eq!(item["Empty"].prefix.as_deref(), Some("USD"));
        assert_eq!(
            item["Text"].value,
            Some(CollectionValue::Text("2025".into()))
        );
        for num in 4..=6 {
            assert_eq!(read(num), None);
        }
    }

    // Covers ISO 32000-1 §12.3.5 and §7.11.6.
    #[test]
    fn malformed_collection_entries_do_not_shift_sort_directions() {
        let doc = doc(
            "/Collection << /D (unknown) /View /Other /Schema << /Bad 42 /NoName << /Subtype /N >> \
             /NoType << /N (title) >> /A << /Subtype /N /N (A) >> /B << /Subtype /D /N (B) >> >> \
             /Sort << /S [/A 7 /B] /A [true true false true] >> >> \
             /Names << /EmbeddedFiles << /Names [(x) 3 0 R] >> >>",
            &[(3, "<< /F (x) /CI << /A (7) /B << /D (not a date) >> >> >>")],
        );
        let collection = read(&doc).unwrap();
        assert_eq!(collection.view, CollectionView::Details);
        assert!(collection.initial_file.is_none());
        assert_eq!(collection.schema.len(), 2);
        assert_eq!(collection.sort.len(), 2);
        assert_eq!(collection.sort[1].field, "B");
        assert!(!collection.sort[1].ascending);
        assert!(collection.items[b"x".as_slice()].is_empty());
    }

    /// The collection covers the files `embedded_files` lists, whatever
    /// `/Type` their specifications carry.
    // Covers ISO 32000-1 §12.3.5 and §7.11.6.
    #[test]
    fn collection_covers_every_listed_file_whatever_its_type() {
        for ty in ["", "/Type /F", "/Type /FileSpec", "/Type /Filespec"] {
            let doc = doc(
                "/Collection << /D (a) >> /Names << /EmbeddedFiles << /Names [(a) 3 0 R] >> >>",
                &[(
                    3,
                    &format!("<< {ty} /F (a.txt) /EF << /F 30 0 R >> /CI << /N 7 >> >>"),
                )],
            );
            assert_eq!(doc.embedded_files().len(), 1, "{ty}");
            let collection = read(&doc).unwrap();
            assert_eq!(
                collection.initial_file.as_deref(),
                Some(b"a".as_slice()),
                "{ty}"
            );
            assert_eq!(
                collection.items[b"a".as_slice()]["N"].value,
                Some(CollectionValue::Integer(7)),
                "{ty}"
            );
        }
    }

    // Covers ISO 32000-1 §12.3.5.
    #[test]
    fn collection_defaults_and_single_sort_key() {
        for extra in ["", "/Collection 5", "/Collection << /Type /Other >>"] {
            assert!(read(&doc(extra, &[])).is_none());
        }
        assert_eq!(
            read(&doc("/Collection << >>", &[])),
            Some(Collection::default())
        );
        let collection = read(&doc(
            "/Collection << /View /H /D (file) /Sort << /S /Name /A false >> \
             /Schema << /Name << /Subtype /F /N (File) >> >> >> \
             /Names << /EmbeddedFiles << /Names [(file) << /F (actual.txt) /EF << /F 30 0 R >> >>] >> >>",
            &[],
        )).unwrap();
        assert_eq!(collection.view, CollectionView::Hidden);
        assert_eq!(collection.initial_file.as_deref(), Some(b"file".as_slice()));
        assert_eq!(
            collection.sort,
            [CollectionSortKey {
                field: "Name".into(),
                ascending: false
            }]
        );
        assert!(collection.items.is_empty());
    }
}
