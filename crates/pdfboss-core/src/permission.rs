//! Permission handlers and signature references (ISO 32000-1 §12.8.4 and
//! §12.8.2), read as data. No signature verification or permission checks.

use crate::form::{FieldType, FormField, Signature};
use crate::object::{decode_text_string, Dict, ObjRef, Object};
use crate::source::AsyncObjectSource;
use crate::tree::{resolved_dict, Entries};

/// The permission handlers the catalog's `/Perms` dictionary names (ISO
/// 32000-1 §12.8.4, Table 258), each a signature dictionary read as data.
/// Whether the signatures verify, and the permissions they carry in their
/// transform parameters, are not evaluated.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PermissionHandlers {
    /// `/DocMDP`: the certifying signature whose DocMDP transform parameters
    /// say what changes the document allows (§12.8.2.2).
    pub doc_mdp: Option<Signature>,
    /// `/UR3`: the usage rights signature that grants a conforming reader
    /// features it does not enable by default (§12.8.2.3).
    pub usage_rights: Option<Signature>,
}

/// The permission handlers of the catalog's `/Perms` dictionary: `None`
/// when the catalog has no `/Perms` dictionary; a handler entry that is no
/// dictionary reads as absent. The table asks for `/DocMDP` by reference;
/// a direct dictionary is accepted as well.
///
/// Covers ISO 32000-1 §12.8.4.
pub async fn permission_handlers_with<S: AsyncObjectSource>(
    src: &S,
    trailer: &Dict,
) -> Option<PermissionHandlers> {
    let (doc_mdp, usage_rights) = handler_dicts(src, trailer).await?;
    Some(PermissionHandlers {
        doc_mdp: doc_mdp.as_ref().map(Signature::from_dict),
        usage_rights: usage_rights.as_ref().map(Signature::from_dict),
    })
}

/// Resolve the same two signature dictionaries for both views of `/Perms`.
async fn handler_dicts<S: AsyncObjectSource>(
    src: &S,
    trailer: &Dict,
) -> Option<(Option<Dict>, Option<Dict>)> {
    let catalog = resolved_dict(src, trailer.get("Root")?).await?;
    let perms = resolved_dict(src, catalog.get("Perms")?).await?;
    let handler = async |key: &str| resolved_dict(src, perms.get(key)?).await;
    Some((handler("DocMDP").await, handler("UR3").await))
}

/// The two permission handlers' signature references. A missing handler or
/// a signature without a `/Reference` array contributes an empty list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PermissionReferences {
    /// The certifying signature's references, including any FieldMDP entries.
    pub doc_mdp: Vec<SignatureReference>,
    /// The `/UR3` signature's references.
    pub usage_rights: Vec<SignatureReference>,
}

/// The `/Reference` arrays of the catalog's permission handlers, or `None`
/// without a `/Perms` dictionary. This does not evaluate the signatures.
///
/// Covers ISO 32000-1 §12.8.4 and §12.8.2.
pub async fn permission_references_with<S: AsyncObjectSource>(
    src: &S,
    trailer: &Dict,
) -> Option<PermissionReferences> {
    let (doc_mdp, usage_rights) = handler_dicts(src, trailer).await?;
    let mut references = PermissionReferences::default();
    if let Some(dict) = doc_mdp {
        references.doc_mdp = signature_references_with(src, &dict).await;
    }
    if let Some(dict) = usage_rights {
        references.usage_rights = signature_references_with(src, &dict).await;
    }
    Some(references)
}

impl FormField {
    /// The references of this signature field's `/V` dictionary. Empty for
    /// unsigned fields and fields of any other type.
    ///
    /// Covers ISO 32000-1 §12.8.1 and §12.8.2.
    pub async fn signature_references_with<S: AsyncObjectSource>(
        &self,
        src: &S,
    ) -> Vec<SignatureReference> {
        match (
            self.field_type,
            self.value.as_ref().and_then(Object::as_dict),
        ) {
            (Some(FieldType::Signature), Some(dict)) => signature_references_with(src, dict).await,
            _ => Vec::new(),
        }
    }
}

/// A signature reference dictionary (ISO 32000-1 §12.8.1, Table 253).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureReference {
    /// `/TransformMethod`, including unrecognised names.
    pub transform_method: String,
    /// `/TransformParams`, absent for unknown methods or unreadable parameters.
    pub transform_params: Option<TransformParams>,
    /// `/Data` as an indirect reference, not followed.
    pub data: Option<ObjRef>,
    /// `/DigestMethod`, with Table 253's legacy default `MD5`. No digest is computed.
    pub digest_method: String,
}

/// The method-specific `/TransformParams` dictionary (ISO 32000-1 §12.8.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransformParams {
    /// DocMDP (Table 254).
    DocMdp {
        /// `/P`: 1, 2 (default) or 3.
        permission: u8,
        /// `/V`, a name, default `1.2`.
        version: String,
    },
    /// UR (Table 255).
    UsageRights(UsageRights),
    /// FieldMDP (Table 256).
    FieldMdp {
        /// `/Action` selects how `/Fields` names the covered fields.
        action: FieldMdpAction,
        /// Text strings in `/Fields`, empty when omitted for `All`.
        fields: Vec<String>,
        /// `/V`, a name, default `1.2`.
        version: String,
    },
}

/// A FieldMDP `/Action` name (ISO 32000-1 §12.8.2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldMdpAction {
    /// All fields.
    All,
    /// Only the listed fields.
    Include,
    /// All fields except those listed.
    Exclude,
}

/// The UR transform's explicit entries (ISO 32000-1 §12.8.2.3). Names are
/// kept in array order, including unknown names. No rights are inferred.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRights {
    /// `/V`, a name, default `2.2`.
    pub version: String,
    /// `/P`, the restriction flag, false by default.
    pub restrict_permissions: bool,
    /// `/Msg`, decoded as a text string.
    pub message: Option<String>,
    /// `/Document` rights.
    pub document: Vec<String>,
    /// `/Annots` rights.
    pub annotations: Vec<String>,
    /// `/Form` rights.
    pub form: Vec<String>,
    /// `/Signature` rights.
    pub signature: Vec<String>,
    /// `/EF` rights.
    pub embedded_files: Vec<String>,
}

const MAX_SIGNATURE_REFERENCES: usize = 256;
const MAX_TRANSFORM_ITEMS: usize = 65_536;

/// Read the signature's `/Reference` array in order, skipping entries without
/// a `/TransformMethod` name. Inspect at most 256 references and 65,536 field
/// and rights array elements in total, even when indirect arrays repeat.
///
/// Covers ISO 32000-1 §12.8.1 and §12.8.2.
pub async fn signature_references_with<S: AsyncObjectSource>(
    src: &S,
    signature: &Dict,
) -> Vec<SignatureReference> {
    let signature = Entries {
        src,
        dict: signature,
    };
    let Some(Object::Array(items)) = signature.value("Reference").await else {
        return Vec::new();
    };
    let mut references = Vec::new();
    let mut remaining = MAX_TRANSFORM_ITEMS;
    for item in items.iter().take(MAX_SIGNATURE_REFERENCES) {
        let Some(dict) = resolved_dict(src, item).await else {
            continue;
        };
        let entries = Entries { src, dict: &dict };
        let Some(Object::Name(method)) = entries.value("TransformMethod").await else {
            continue;
        };
        references.push(SignatureReference {
            transform_params: transform_params(&entries, &method.0, &mut remaining).await,
            transform_method: method.0,
            data: dict.get_ref("Data"),
            digest_method: entries
                .named("DigestMethod", |name| Some(name.to_owned()))
                .await
                .unwrap_or_else(|| "MD5".into()),
        });
    }
    references
}

/// Missing optional entries take their table defaults. An invalid DocMDP
/// level or missing required FieldMDP entry leaves only the reference.
/// `UR3` is read as `UR`: Table 253 names only the latter, but usage rights
/// signatures in the field carry the permission key's name.
///
/// Covers ISO 32000-1 §12.8.2.2, §12.8.2.3 and §12.8.2.4.
async fn transform_params<S: AsyncObjectSource>(
    reference: &Entries<'_, S>,
    method: &str,
    remaining: &mut usize,
) -> Option<TransformParams> {
    let default_version = match method {
        "DocMDP" | "FieldMDP" => "1.2",
        "UR" | "UR3" => "2.2",
        _ => return None,
    };
    let Object::Dict(dict) = reference.value("TransformParams").await? else {
        return None;
    };
    let entries = Entries {
        src: reference.src,
        dict: &dict,
    };
    let version = entries
        .named("V", |name| Some(name.to_owned()))
        .await
        .unwrap_or_else(|| default_version.to_owned());
    Some(match method {
        "DocMDP" => {
            let permission = match entries.value("P").await {
                None | Some(Object::Null) => 2,
                Some(value) => {
                    let number = value.as_f64()?;
                    (1..=3).find(|&level| f64::from(level) == number)?
                }
            };
            TransformParams::DocMdp {
                permission,
                version,
            }
        }
        "UR" | "UR3" => {
            let mut names = async |key: &str| {
                strings(&entries, key, remaining, |item| match item {
                    Object::Name(name) => Some(name.0),
                    _ => None,
                })
                .await
                .unwrap_or_default()
            };
            TransformParams::UsageRights(UsageRights {
                version,
                restrict_permissions: entries.flag("P").await.unwrap_or(false),
                message: entries.text("Msg").await,
                document: names("Document").await,
                annotations: names("Annots").await,
                form: names("Form").await,
                signature: names("Signature").await,
                embedded_files: names("EF").await,
            })
        }
        "FieldMDP" => {
            let action = entries
                .named("Action", |name| match name {
                    "All" => Some(FieldMdpAction::All),
                    "Include" => Some(FieldMdpAction::Include),
                    "Exclude" => Some(FieldMdpAction::Exclude),
                    _ => None,
                })
                .await?;
            let fields = strings(&entries, "Fields", remaining, |item| {
                Some(decode_text_string(item.as_str_bytes()?))
            })
            .await;
            let fields = match action {
                FieldMdpAction::All => fields.unwrap_or_default(),
                FieldMdpAction::Include | FieldMdpAction::Exclude => fields?,
            };
            TransformParams::FieldMdp {
                action,
                fields,
                version,
            }
        }
        _ => return None,
    })
}

/// Charge each array slot before resolving it, even if it has the wrong type.
async fn strings<S: AsyncObjectSource>(
    entries: &Entries<'_, S>,
    key: &str,
    remaining: &mut usize,
    read: fn(Object) -> Option<String>,
) -> Option<Vec<String>> {
    if *remaining == 0 {
        return None;
    }
    let Object::Array(items) = entries.value(key).await? else {
        return None;
    };
    let count = items.len().min(*remaining);
    *remaining -= count;
    let mut values = Vec::new();
    for item in items.iter().take(count) {
        if let Ok(value) = entries.src.resolve(item).await {
            values.extend(read(value));
        }
    }
    Some(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{block_on, Immediate};

    use crate::document::Document;
    use pdfboss_testkit::PdfBuilder;

    /// A document whose catalog carries `catalog_extra`; object 15 is a
    /// DocMDP signature dictionary reachable by reference.
    fn doc_with(catalog_extra: &str) -> Document {
        doc_with_objects(catalog_extra, &[])
    }

    fn doc_with_objects(catalog_extra: &str, objects: &[(u32, &str)]) -> Document {
        let mut b = PdfBuilder::new();
        b.object(
            1,
            &format!("<< /Type /Catalog /Pages 2 0 R {catalog_extra} >>"),
        );
        b.object(2, "<< /Type /Pages /Kids [] /Count 0 >>");
        b.object(
            15,
            "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached \
             /ByteRange [0 10 20 30] /Contents <0102> /Name (Certifier) \
             /Reference [ << /TransformMethod /DocMDP /TransformParams << /P 1 >> >> ] >>",
        );
        for &(num, body) in objects {
            b.object(num, body);
        }
        Document::load(b.build(1)).unwrap()
    }

    fn references(doc: &Document) -> Option<PermissionReferences> {
        block_on(permission_references_with(
            &Immediate(doc),
            &doc.xref().trailer,
        ))
    }

    /// `/DocMDP` by reference and `/UR3` written directly both read as
    /// Table 252 signature dictionaries.
    // Covers ISO 32000-1 §12.8.4.
    #[test]
    fn reads_the_doc_mdp_and_usage_rights_handlers() {
        let doc = doc_with(
            "/Perms << /DocMDP 15 0 R /UR3 << /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.sha1 \
             /ByteRange [0 1 2 3] /Contents <ff> /Reason (Usage rights) >> >>",
        );
        let handlers = doc.permission_handlers().unwrap();
        let doc_mdp = handlers.doc_mdp.unwrap();
        assert_eq!(doc_mdp.filter.as_deref(), Some("Adobe.PPKLite"));
        assert_eq!(doc_mdp.sub_filter.as_deref(), Some("adbe.pkcs7.detached"));
        assert_eq!(doc_mdp.byte_range, vec![(0, 10), (20, 30)]);
        assert_eq!(doc_mdp.contents, vec![1, 2]);
        assert_eq!(doc_mdp.name.as_deref(), Some("Certifier"));
        let usage_rights = handlers.usage_rights.unwrap();
        assert_eq!(usage_rights.sub_filter.as_deref(), Some("adbe.pkcs7.sha1"));
        assert_eq!(usage_rights.reason.as_deref(), Some("Usage rights"));
        assert_eq!(usage_rights.name, None);
    }

    /// A catalog without `/Perms`, or whose `/Perms` is no dictionary, has
    /// no handlers; an empty dictionary has the record with neither handler;
    /// a handler entry that is no dictionary reads as absent.
    // Covers ISO 32000-1 §12.8.4.
    #[test]
    fn missing_or_malformed_permissions_read_as_absent() {
        assert_eq!(doc_with("").permission_handlers(), None);
        assert_eq!(doc_with("/Perms 7").permission_handlers(), None);
        let empty = doc_with("/Perms << >>").permission_handlers().unwrap();
        assert_eq!(empty.doc_mdp, None);
        assert_eq!(empty.usage_rights, None);
        let odd = doc_with("/Perms << /DocMDP 42 /UR3 [1 2] >>")
            .permission_handlers()
            .unwrap();
        assert_eq!(odd.doc_mdp, None);
        assert_eq!(odd.usage_rights, None);
    }

    // Covers ISO 32000-1 §12.8.1, §12.8.2, §12.8.2.2 and §12.8.4.
    #[test]
    fn reads_doc_mdp_levels_and_signature_reference_defaults() {
        let doc = doc_with_objects("/Perms 3 0 R", &[
            (3, "<< /DocMDP 4 0 R >>"),
            (4, "<< /Type /Sig /Reference 5 0 R >>"),
            (5, "[6 0 R << /TransformMethod /DocMDP /TransformParams << >> >>]"),
            (6, "<< /Type /SigRef /TransformMethod 7 0 R /TransformParams 8 0 R /DigestMethod 9 0 R >>"),
            (7, "/DocMDP"),
            (8, "<< /Type /TransformParams /P 10 0 R /V 11 0 R >>"),
            (9, "/SHA1"),
            (10, "3.0"),
            (11, "/1.2"),
        ]);
        let refs = references(&doc).unwrap();
        assert!(refs.usage_rights.is_empty());
        assert_eq!(refs.doc_mdp.len(), 2);
        for (reference, permission, digest) in
            [(&refs.doc_mdp[0], 3, "SHA1"), (&refs.doc_mdp[1], 2, "MD5")]
        {
            assert_eq!(reference.transform_method, "DocMDP");
            assert_eq!(reference.digest_method, digest);
            assert_eq!(reference.data, None);
            assert_eq!(
                reference.transform_params,
                Some(TransformParams::DocMdp {
                    permission,
                    version: "1.2".into(),
                })
            );
        }
    }

    // Covers ISO 32000-1 §12.8.2.3 and §12.8.4.
    #[test]
    fn reads_explicit_usage_rights_without_inferring_grants() {
        let doc = doc_with_objects(
            "/Perms << /DocMDP 15 0 R /UR3 << /Reference [ \
             << /TransformMethod /UR /TransformParams 3 0 R >> \
             << /TransformMethod /UR3 /TransformParams << /Annots [/Modify] >> >> ] >> >>",
            &[
                (
                    3,
                    "<< /V 4 0 R /P 5 0 R /Msg 6 0 R /Document [/FullSave] /Annots 7 0 R \
                  /Form [/FillIn /Export] /Signature [/Modify] /EF [/Import] >>",
                ),
                (4, "/Future"),
                (5, "true"),
                (6, "<FEFF004F004B>"),
                (7, "[/Create 8 0 R 1 (Copy) /Custom]"),
                (8, "/Online"),
            ],
        );
        let refs = references(&doc).unwrap();
        assert_eq!(
            refs.doc_mdp[0].transform_params,
            Some(TransformParams::DocMdp {
                permission: 1,
                version: "1.2".into(),
            })
        );
        assert_eq!(refs.usage_rights.len(), 2);
        assert_eq!(
            refs.usage_rights[0].transform_params,
            Some(TransformParams::UsageRights(UsageRights {
                version: "Future".into(),
                restrict_permissions: true,
                message: Some("OK".into()),
                document: vec!["FullSave".into()],
                annotations: vec!["Create".into(), "Online".into(), "Custom".into()],
                form: vec!["FillIn".into(), "Export".into()],
                signature: vec!["Modify".into()],
                embedded_files: vec!["Import".into()],
            }))
        );
        let Some(TransformParams::UsageRights(rights)) = &refs.usage_rights[1].transform_params
        else {
            panic!("missing UR parameters");
        };
        assert_eq!(rights.version, "2.2");
        assert!(!rights.restrict_permissions);
        assert_eq!(rights.message, None);
        assert_eq!(rights.annotations, ["Modify"]);
        assert!(rights.document.is_empty());
    }

    // Covers ISO 32000-1 §12.8.1, §12.8.2 and §12.8.2.4.
    #[test]
    fn signature_fields_read_field_mdp_actions_and_text_strings() {
        let doc = doc_with_objects(
            "/AcroForm << /Fields [3 0 R 4 0 R 5 0 R] >>",
            &[
                (3, "<< /FT /Sig /T (signed) /V 6 0 R >>"),
                (4, "<< /FT /Tx /T (text) /V 6 0 R >>"),
                (5, "<< /FT /Sig /T (unsigned) >>"),
                (
                    6,
                    "<< /Type /Sig /Reference [ \
               << /TransformMethod /FieldMDP /Data 1 0 R /TransformParams 7 0 R >> \
               << /TransformMethod /FieldMDP /Data 1 0 R /TransformParams << /Action /All >> >> \
               << /TransformMethod /FieldMDP /Data 1 0 R /TransformParams \
                  << /Action /Exclude /Fields [(Total)] >> >> ] >>",
                ),
                (7, "<< /Action 8 0 R /Fields 9 0 R >>"),
                (8, "/Include"),
                (9, "[(Buyer.Name) /NotText 10 0 R 99 0 R]"),
                (10, "<FEFF00490044>"),
            ],
        );
        let fields = doc.form_fields();
        let src = Immediate(&doc);
        let refs = block_on(fields[0].signature_references_with(&src));
        assert_eq!(refs.len(), 3);
        for (reference, (action, fields)) in refs.iter().zip([
            (
                FieldMdpAction::Include,
                vec!["Buyer.Name".into(), "ID".into()],
            ),
            (FieldMdpAction::All, vec![]),
            (FieldMdpAction::Exclude, vec!["Total".into()]),
        ]) {
            assert_eq!(reference.data, Some(ObjRef { num: 1, gen: 0 }));
            assert_eq!(
                reference.transform_params,
                Some(TransformParams::FieldMdp {
                    action,
                    fields,
                    version: "1.2".into(),
                })
            );
        }
        assert!(block_on(fields[1].signature_references_with(&src)).is_empty());
        assert!(block_on(fields[2].signature_references_with(&src)).is_empty());
    }

    // Covers ISO 32000-1 §12.8.2, §12.8.2.2, §12.8.2.3 and §12.8.2.4.
    #[test]
    fn skips_unreadable_references_and_keeps_methods_without_parameters() {
        assert_eq!(references(&doc_with("")), None);
        assert_eq!(
            references(&doc_with(
                "/Perms << /DocMDP 4 /UR3 << /Reference /Bad >> >>"
            )),
            Some(PermissionReferences::default())
        );
        let doc = doc_with(
            "/Perms << /DocMDP << /Reference [ \
             5 99 0 R << >> << /TransformMethod (DocMDP) >> \
             << /TransformMethod /Custom /TransformParams << /P 2 >> >> \
             << /TransformMethod /DocMDP /TransformParams << /P 4 >> >> \
             << /TransformMethod /DocMDP /TransformParams << /P 1.5 >> >> \
             << /TransformMethod /UR /TransformParams 0 >> \
             << /TransformMethod /FieldMDP /TransformParams << /Action /Other >> >> \
             << /TransformMethod /FieldMDP /TransformParams << /Action /Include >> >> \
             << /TransformMethod /FieldMDP /TransformParams << /Action /Exclude /Fields 7 >> >> \
             << /TransformMethod /DocMDP >> ] >> >>",
        );
        let refs = references(&doc).unwrap().doc_mdp;
        assert_eq!(
            refs.iter()
                .map(|r| r.transform_method.as_str())
                .collect::<Vec<_>>(),
            ["Custom", "DocMDP", "DocMDP", "UR", "FieldMDP", "FieldMDP", "FieldMDP", "DocMDP"]
        );
        assert!(refs.iter().all(|r| r.transform_params.is_none()));
    }

    // Covers ISO 32000-1 §12.8.2 and §12.8.2.3.
    #[test]
    fn repeated_references_share_one_array_limit() {
        let entries = "3 0 R ".repeat(MAX_SIGNATURE_REFERENCES + 1);
        let names = " /Create".repeat(300);
        let doc = doc_with_objects(
            &format!("/Perms << /UR3 << /Reference [{entries}] >> >>"),
            &[
                (
                    3,
                    "<< /TransformMethod /UR /TransformParams << /Annots 4 0 R >> >>",
                ),
                (4, &format!("[{names}]")),
            ],
        );
        let refs = references(&doc).unwrap().usage_rights;
        assert_eq!(refs.len(), MAX_SIGNATURE_REFERENCES);
        let count: usize = refs
            .iter()
            .map(|reference| {
                let Some(TransformParams::UsageRights(rights)) = &reference.transform_params else {
                    panic!("missing UR parameters");
                };
                rights.annotations.len()
            })
            .sum();
        assert_eq!(count, MAX_TRANSFORM_ITEMS);
    }
}
