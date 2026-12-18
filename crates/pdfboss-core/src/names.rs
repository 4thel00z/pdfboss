//! The document's name dictionary (ISO 32000-1 §7.7.4): the catalog's
//! `/Names` entry, whose entries are the roots of name trees, one per
//! category of object that can be referred to by name.

use crate::hash::FastMap;
use crate::object::{Dict, ObjRef, Object};
use crate::source::AsyncObjectSource;
use crate::tree::{self, resolved_dict, Entries};

/// The name trees of Table 31, named by their key in the name dictionary.
///
/// Covers ISO 32000-1 §7.7.4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NameTree {
    /// `/Dests`: name strings to destinations (§12.3.2.3).
    Dests,
    /// `/AP`: name strings to annotation appearance streams (§12.5.5).
    Ap,
    /// `/JavaScript`: name strings to document-level JavaScript actions.
    JavaScript,
    /// `/Pages`: name strings to visible pages used as templates.
    Pages,
    /// `/Templates`: name strings to invisible template pages.
    Templates,
    /// `/IDS`: digital identifiers to Web Capture content sets.
    Ids,
    /// `/URLS`: URLs to Web Capture content sets.
    Urls,
    /// `/EmbeddedFiles`: name strings to file specifications (§7.11.4).
    EmbeddedFiles,
    /// `/AlternatePresentations`: name strings to alternate presentations.
    AlternatePresentations,
    /// `/Renditions`: name strings to rendition objects (§13.2.3).
    Renditions,
}

impl NameTree {
    /// Every tree of Table 31, in the table's order.
    pub const ALL: [NameTree; 10] = [
        NameTree::Dests,
        NameTree::Ap,
        NameTree::JavaScript,
        NameTree::Pages,
        NameTree::Templates,
        NameTree::Ids,
        NameTree::Urls,
        NameTree::EmbeddedFiles,
        NameTree::AlternatePresentations,
        NameTree::Renditions,
    ];

    /// The tree's key in the name dictionary.
    pub fn key(self) -> &'static str {
        match self {
            NameTree::Dests => "Dests",
            NameTree::Ap => "AP",
            NameTree::JavaScript => "JavaScript",
            NameTree::Pages => "Pages",
            NameTree::Templates => "Templates",
            NameTree::Ids => "IDS",
            NameTree::Urls => "URLS",
            NameTree::EmbeddedFiles => "EmbeddedFiles",
            NameTree::AlternatePresentations => "AlternatePresentations",
            NameTree::Renditions => "Renditions",
        }
    }
}

/// The root node of `tree` in the catalog's name dictionary, or `None`
/// when the catalog, its `/Names` entry or the tree's entry is missing or
/// not a dictionary.
///
/// Covers ISO 32000-1 §7.7.4.
pub async fn name_tree_root_with<S: AsyncObjectSource>(
    src: &S,
    trailer: &Dict,
    tree: NameTree,
) -> Option<Dict> {
    let catalog = resolved_dict(src, trailer.get("Root")?).await?;
    let names = resolved_dict(src, catalog.get("Names")?).await?;
    resolved_dict(src, names.get(tree.key())?).await
}

/// The object that `key` names in `tree`, resolved; `None` when the tree
/// or the name is absent.
///
/// Covers ISO 32000-1 §7.7.4.
pub async fn named_with<S: AsyncObjectSource>(
    src: &S,
    trailer: &Dict,
    tree: NameTree,
    key: &[u8],
) -> Option<Object> {
    let root = name_tree_root_with(src, trailer, tree).await?;
    let value = tree::lookup(src, &root, &key.to_vec()).await?;
    src.resolve(&value).await.ok()
}

/// Every name in `tree` with the object it names, unresolved, in tree
/// order; empty when the tree is absent.
///
/// Covers ISO 32000-1 §7.7.4.
pub async fn names_with<S: AsyncObjectSource>(
    src: &S,
    trailer: &Dict,
    tree: NameTree,
) -> Vec<(Vec<u8>, Object)> {
    match name_tree_root_with(src, trailer, tree).await {
        Some(root) => tree::entries(src, &root).await,
        None => Vec::new(),
    }
}

/// A page named for use in interactive forms. The original key bytes identify
/// the name even when it is not a text string (§7.9.6).
///
/// Covers ISO 32000-1 §12.7.6.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedPage {
    /// The name tree key, as stored.
    pub name: Vec<u8>,
    /// The page or template dictionary's indirect reference.
    pub page: ObjRef,
    pub kind: NamedPageKind,
}

/// The two kinds of named page in the name dictionary (Table 31).
///
/// Covers ISO 32000-1 §12.7.6.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedPageKind {
    /// A `/Page` in the document's page tree, at its zero-based index.
    Visible { index: usize },
    /// An invisible `/Template` outside the page tree.
    Template,
}

/// Reads `/Pages` followed by `/Templates`, in each name tree's order.
/// `pages` supplies the flattened page tree in document order, including
/// `None` for inline pages so subsequent indices stay correct. Malformed
/// entries are skipped. No templates are instantiated.
///
/// Covers ISO 32000-1 §12.7.6.
pub async fn named_pages_with<S: AsyncObjectSource>(
    src: &S,
    trailer: &Dict,
    pages: impl Iterator<Item = Option<ObjRef>>,
) -> Vec<NamedPage> {
    let visible = names_with(src, trailer, NameTree::Pages).await;
    let templates = names_with(src, trailer, NameTree::Templates).await;
    if visible.is_empty() && templates.is_empty() {
        return Vec::new();
    }
    let mut indices = FastMap::default();
    for (index, page) in pages.enumerate() {
        if let Some(page) = page {
            indices.entry(page).or_insert(index);
        }
    }
    let mut found = Vec::new();
    for (tree, entries) in [(NameTree::Pages, visible), (NameTree::Templates, templates)] {
        for (name, value) in entries {
            let Object::Ref(page) = value else {
                continue;
            };
            let index = indices.get(&page).copied();
            if let Some(kind) = named_page_kind(src, tree, page, index).await {
                found.push(NamedPage { name, page, kind });
            }
        }
    }
    found
}

/// Covers ISO 32000-1 §12.7.6. The tree and the dictionary's `/Type` must
/// agree; a `/Parent` pointer alone does not establish page tree membership.
async fn named_page_kind<S: AsyncObjectSource>(
    src: &S,
    tree: NameTree,
    page: ObjRef,
    index: Option<usize>,
) -> Option<NamedPageKind> {
    let Object::Dict(dict) = src.get(page).await.ok()? else {
        return None;
    };
    let entries = Entries { src, dict: &dict };
    let ty = entries.value("Type").await?;
    match (tree, ty.as_name()?.0.as_str(), index) {
        (NameTree::Pages, "Page", Some(index)) => Some(NamedPageKind::Visible { index }),
        (NameTree::Templates, "Template", None) => {
            // A null dictionary entry is equivalent to an absent one (§7.3.7).
            for key in ["Parent", "B"] {
                if let Some(value) = dict.get(key) {
                    if !matches!(src.resolve(value).await, Ok(Object::Null)) {
                        return None;
                    }
                }
            }
            Some(NamedPageKind::Template)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::Name;
    use crate::Document;
    use pdfboss_testkit::PdfBuilder;

    /// A one-page document whose catalog carries `catalog_extra`; `objects`
    /// supplies anything numbered 10 and up.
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
        Document::load(b.build(1)).expect("load")
    }

    fn keys(pairs: &[(Vec<u8>, Object)]) -> Vec<String> {
        pairs
            .iter()
            .map(|(k, _)| String::from_utf8(k.clone()).unwrap())
            .collect()
    }

    // Covers ISO 32000-1 §7.7.4.
    #[test]
    fn named_objects_come_from_the_catalog_name_dictionary() {
        // /Dests is an indirect two-level tree, /EmbeddedFiles a direct
        // single-leaf root inside the name dictionary itself.
        let doc = doc(
            "/Names 10 0 R",
            &[
                (
                    10,
                    "<< /Dests 11 0 R /EmbeddedFiles << /Names [(a.txt) 14 0 R] >> >>",
                ),
                (11, "<< /Kids [12 0 R 13 0 R] >>"),
                (
                    12,
                    "<< /Limits [(Chapter1) (Chapter2)] /Names [(Chapter1) [3 0 R /Fit] (Chapter2) 15 0 R] >>",
                ),
                (
                    13,
                    "<< /Limits [(Index) (Index)] /Names [(Index) [3 0 R /XYZ 0 0 null]] >>",
                ),
                (14, "<< /Type /Filespec /F (a.txt) >>"),
                (15, "[3 0 R /FitH 700]"),
            ],
        );
        let page = Object::Ref(ObjRef { num: 3, gen: 0 });
        assert_eq!(
            doc.named(NameTree::Dests, b"Chapter1"),
            Some(Object::Array(vec![
                page.clone(),
                Object::Name(Name("Fit".into()))
            ]))
        );
        // An indirect value comes back resolved.
        assert_eq!(
            doc.named(NameTree::Dests, b"Chapter2"),
            Some(Object::Array(vec![
                page,
                Object::Name(Name("FitH".into())),
                Object::Int(700)
            ]))
        );
        assert_eq!(doc.named(NameTree::Dests, b"Chapter3"), None);
        let spec = doc.named(NameTree::EmbeddedFiles, b"a.txt").unwrap();
        assert_eq!(
            spec.as_dict().unwrap().get("F"),
            Some(&Object::String(b"a.txt".to_vec()))
        );
        assert_eq!(
            keys(&doc.names(NameTree::Dests)),
            ["Chapter1", "Chapter2", "Index"]
        );
        assert_eq!(keys(&doc.names(NameTree::EmbeddedFiles)), ["a.txt"]);
        // A tree the dictionary does not carry.
        assert_eq!(doc.named(NameTree::JavaScript, b"init"), None);
        assert!(doc.names(NameTree::JavaScript).is_empty());
    }

    // Covers ISO 32000-1 §7.7.4.
    #[test]
    fn documents_without_a_name_dictionary_have_no_names() {
        let plain = doc("", &[]);
        assert_eq!(plain.named(NameTree::Dests, b"x"), None);
        assert!(plain.names(NameTree::Dests).is_empty());
        for tree in NameTree::ALL {
            assert!(plain.names(tree).is_empty(), "{tree:?}");
        }
        // A /Names entry that is not a dictionary, and a tree entry that
        // is not a dictionary, read as absent.
        let broken = doc("/Names 10 0 R", &[(10, "[1 2 3]")]);
        assert_eq!(broken.named(NameTree::Dests, b"x"), None);
        let broken = doc("/Names << /Dests (nope) >>", &[]);
        assert!(broken.names(NameTree::Dests).is_empty());
    }

    // Covers ISO 32000-1 §7.7.4.
    #[test]
    fn every_table_31_tree_has_its_dictionary_key() {
        let keys: Vec<&str> = NameTree::ALL.iter().map(|t| t.key()).collect();
        assert_eq!(
            keys,
            [
                "Dests",
                "AP",
                "JavaScript",
                "Pages",
                "Templates",
                "IDS",
                "URLS",
                "EmbeddedFiles",
                "AlternatePresentations",
                "Renditions"
            ]
        );
    }

    // Covers ISO 32000-1 §12.7.6.
    #[test]
    fn named_pages_keep_tree_order_keys_and_page_identity() {
        let mut b = PdfBuilder::new();
        b.object(1, "<< /Type /Catalog /Pages 2 0 R /Names 6 0 R >>");
        b.object(2, "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 100 100] /Resources <<>> >>");
        b.object(3, "<< /Type /Page /Parent 2 0 R >>");
        b.object(4, "<< /Type 5 0 R /Parent 2 0 R >>");
        b.object(5, "/Page");
        b.object(
            6,
            "<< /Pages 7 0 R /Templates << /Names [(insert) 10 0 R] >> >>",
        );
        b.object(7, "<< /Kids [8 0 R] >>");
        b.object(8, "<< /Limits [(back) <ff00>] /Names 9 0 R >>");
        b.object(9, "[(back) 4 0 R <ff00> 3 0 R]");
        b.object(
            10,
            "<< /Type 11 0 R /MediaBox [0 0 50 50] /Resources <<>> >>",
        );
        b.object(11, "/Template");
        let doc = Document::load(b.build(1)).unwrap();
        assert_eq!(
            doc.named_pages(),
            [
                NamedPage {
                    name: b"back".to_vec(),
                    page: doc.page(1).unwrap().object_ref().unwrap(),
                    kind: NamedPageKind::Visible { index: 1 },
                },
                NamedPage {
                    name: vec![0xff, 0],
                    page: doc.page(0).unwrap().object_ref().unwrap(),
                    kind: NamedPageKind::Visible { index: 0 },
                },
                NamedPage {
                    name: b"insert".to_vec(),
                    page: ObjRef { num: 10, gen: 0 },
                    kind: NamedPageKind::Template,
                },
            ]
        );
        assert_eq!(doc.page_count(), 2);
    }

    // Covers ISO 32000-1 §12.7.6.
    #[test]
    fn named_pages_require_matching_types_and_page_tree_membership() {
        let mut b = PdfBuilder::new();
        b.object(
            1,
            "<< /Type /Catalog /Pages 2 0 R /Names <<
            /Pages << /Names [(direct) << /Type /Page >> (hidden) 4 0 R (missing) 5 0 R
                              (orphan) 6 0 R (stale) 3 1 R (valid) 3 0 R] >>
            /Templates << /Names [(dangling) 99 0 R (in-tree) 4 0 R (page) 6 0 R
                                  (stream) 7 0 R (wrong) 8 0 R] >> >> >>",
        );
        b.object(2, "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>");
        b.object(3, "<< /Type /Page /Parent 2 0 R >>");
        b.object(4, "<< /Type /Template >>");
        b.object(5, "<< /Parent 2 0 R >>");
        b.object(6, "<< /Type /Page /Parent 2 0 R >>");
        b.stream(7, "/Type /Template", b"data");
        b.object(8, "<< /Type (Template) >>");
        let doc = Document::load(b.build(1)).unwrap();
        assert_eq!(
            doc.named_pages(),
            [NamedPage {
                name: b"valid".to_vec(),
                page: ObjRef { num: 3, gen: 0 },
                kind: NamedPageKind::Visible { index: 0 },
            }]
        );
    }

    // Covers ISO 32000-1 §12.7.6 and §7.3.7.
    #[test]
    fn invisible_templates_have_neither_parent_nor_beads() {
        assert!(doc("", &[]).named_pages().is_empty());
        let doc = doc(
            "/Names << /Templates << /Names [(beads) 10 0 R (parent) 11 0 R (valid) 12 0 R] >> >>",
            &[
                (10, "<< /Type /Template /B 13 0 R >>"),
                (11, "<< /Type /Template /Parent 2 0 R >>"),
                (12, "<< /Type /Template /Parent null /B 14 0 R >>"),
                (13, "[]"),
                (14, "null"),
            ],
        );
        assert_eq!(
            doc.named_pages(),
            [NamedPage {
                name: b"valid".to_vec(),
                page: ObjRef { num: 12, gen: 0 },
                kind: NamedPageKind::Template,
            }]
        );
    }
}
