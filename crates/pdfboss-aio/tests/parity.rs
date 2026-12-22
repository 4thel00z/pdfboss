//! Byte-identical parity between the async and sync documents: objects,
//! streams, metadata, version, page count, and the full element sequence.

use flate2::write::ZlibEncoder;
use flate2::Compression;
use futures_util::StreamExt;
use pdfboss_aio::AsyncDocument;
use pdfboss_core::elements::ElementOpts;
use pdfboss_core::{Document, NameTree, ObjRef, Quadding};
use pdfboss_output::ReadingOrder;
use pdfboss_testkit::{hybrid_doc, multi_page_doc, objstm_payload, simple_doc, PdfBuilder};
use std::io::Write;

fn fixtures() -> Vec<(&'static str, Vec<u8>)> {
    let mut fixtures = vec![
        ("simple", simple_doc("parity")),
        ("multi_page", multi_page_doc(&["alpha", "beta", "gamma"])),
        ("hybrid", hybrid_doc()),
    ];
    let (dict, payload) = objstm_payload(&[
        (1, "<< /Type /Catalog /Pages 2 0 R >>"),
        (5, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"),
    ]);
    let mut b = PdfBuilder::new();
    b.stream(6, &dict, &payload);
    b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.object(
        3,
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
         /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
    );
    b.stream(4, "", b"BT /F1 12 Tf 72 720 Td (compressed) Tj ET");
    fixtures.push(("objstm", b.build_xref_stream(1)));
    fixtures.push(("circular_font_ref", circular_font_ref_doc()));
    fixtures.push(("names", names_doc()));
    fixtures.push(("outline", outline_doc()));
    fixtures
}

/// A page with a two-level outline: an open chapter with one child that
/// jumps through a `/GoTo` action, and a closed, bold, coloured chapter.
fn outline_doc() -> Vec<u8> {
    let mut b = PdfBuilder::new();
    b.object(
        1,
        "<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R /Lang (en-US) /Version /2.0 \
         /Extensions << /ADBE << /BaseVersion /1.7 /ExtensionLevel 3 >> >> \
         /ViewerPreferences << /Direction /R2L /HideToolbar true /PrintPageRange [1 1] >> \
         /AcroForm << /Fields [9 0 R] /NeedAppearances true /SigFlags 1 /DA (/Helv 0 Tf 0 g) /Q 2 >> \
         /OutputIntents [ << /Type /OutputIntent /S /GTS_PDFA1 \
         /OutputConditionIdentifier (sRGB IEC61966-2.1) /Info (sRGB) >> ] \
         /PieceInfo << /Illustrator << /LastModified (D:20240102030405Z) /Private << /Version 28 >> >> >> \
         /Threads [13 0 R] /Perms << /DocMDP 15 0 R >> \
         /Requirements [ << /Type /Requirement /S /EnableJavaScripts \
         /RH << /Type /ReqHandler /S /NoOp >> >> ] \
         /Legal << /URIActions 1 /Attestation (Checked) >> \
         /AA << /WC << /S /JavaScript /JS (bye) >> >> \
         /PageLabels << /Nums [0 << /S /R /P (p-) /St 3 >>] >> >>",
    );
    b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.object(
        3,
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
         /PieceInfo << /Scanner << /LastModified (D:20230601120000Z) >> >> /Thumb 12 0 R /UserUnit 2.5 /Tabs /R \
         /B [14 0 R] /Dur 5 /Trans << /S /Split /Dm /V /M /O /D 3.5 >> \
         /VP [ << /Type /Viewport /BBox [0 0 612 792] /Name (Map) \
         /Measure << /Subtype /RL /R (1in = 1ft) /X [ << /U (ft) /C 0.0139 >> ] \
         /D [ << /U (ft) /C 1 >> ] /A [ << /U (sq ft) /C 1 >> ] >> >> ] \
         /SeparationInfo << /Pages [3 0 R] /DeviceColorant /Cyan >> \
         /Annots [16 0 R 17 0 R 18 0 R 21 0 R] /AA << /O << /S /Named /N /NextPage >> >> >>",
    );
    b.object(
        16,
        "<< /Type /Annot /Subtype /Link /Rect [10 10 100 30] /Border [0 0 1] \
         /A << /S /GoTo /D [3 0 R /FitH 700] /Next << /S /URI /URI (http://x.example) >> >> >>",
    );
    b.object(
        17,
        "<< /Type /Annot /Subtype /Text /Rect [0 0 20 20] /IRT 21 0 R /T (Bob) \
         /StateModel (Review) /State (Accepted) >>",
    );
    b.object(
        18,
        "<< /Type /Annot /Subtype /FileAttachment /Rect [0 0 10 10] /FS 19 0 R /Name /Paperclip >>",
    );
    b.object(
        19,
        "<< /Type /Filespec /F (data.csv) /EF << /F 20 0 R >> >>",
    );
    b.stream(20, "/Type /EmbeddedFile", b"a,b\n");
    b.object(
        21,
        "<< /Type /Annot /Subtype /Square /Rect [0 0 50 50] /T (Ada) /Contents (Check this) \
         /C [1 0 0] /CA 0.5 /M (D:20240102030405Z) /NM (sq1) >>",
    );
    b.object(13, "<< /F 14 0 R /I << /Title (Story) >> >>");
    b.object(
        15,
        "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached \
         /ByteRange [0 10 20 30] /Contents <0102> /Name (Certifier) >>",
    );
    b.object(
        14,
        "<< /T 13 0 R /N 14 0 R /V 14 0 R /P 3 0 R /R [0 0 10 10] >>",
    );
    b.stream(
        12,
        "/Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8",
        &[255, 0, 0, 0, 0, 255],
    );
    b.object(5, "<< /Type /Outlines /First 6 0 R /Last 8 0 R /Count 2 >>");
    b.object(
        6,
        "<< /Title (One) /Parent 5 0 R /Next 8 0 R /First 7 0 R /Last 7 0 R /Count 1 \\
         /Dest [3 0 R /Fit] >>",
    );
    b.object(
        7,
        "<< /Title (One point one) /Parent 6 0 R /A << /S /GoTo /D [3 0 R /FitH 700] >> >>",
    );
    b.object(
        8,
        "<< /Title (Two) /Parent 5 0 R /Prev 6 0 R /Count -1 /C [0 0 1] /F 2 /Dest [3 0 R /FitB] >>",
    );
    b.object(
        9,
        "<< /FT /Tx /T (name) /Ff 2 /V (Ada) /Kids [10 0 R] \
         /DA (/TiRo 12 Tf 0 0 1 rg) /Q 1 /DS (font: Times) /RV (<p>Ada</p>) >>",
    );
    b.object(10, "<< /Subtype /Widget /Parent 9 0 R /Rect [0 0 10 10] >>");
    b.build(1)
}

/// A page with a catalog `/Names` dictionary (a two-leaf `/Dests` tree and
/// a direct `/EmbeddedFiles` root) and a PDF 1.1 `/Dests` dictionary, so
/// the name and destination accessors have something to agree on.
fn names_doc() -> Vec<u8> {
    let mut b = PdfBuilder::new();
    b.object(
        1,
        "<< /Type /Catalog /Pages 2 0 R /Names 5 0 R /Dests << /Old [3 0 R /FitB] >> \
         /Collection << /Schema << /Title << /Subtype /S /N (Label) >> >> /D (a.txt) >> >>",
    );
    b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.object(
        3,
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
         /Annots [<< /Subtype /Caret /Rect [0 0 16 16] /Sy /P >>] >>",
    );
    b.object(
        5,
        "<< /Dests 6 0 R /Pages << /Names [(front) 3 0 R] >> /EmbeddedFiles << /Names [(a.txt) 9 0 R] >> >>",
    );
    b.object(6, "<< /Kids [7 0 R 8 0 R] >>");
    b.object(
        7,
        "<< /Limits [(A) (B)] /Names [(A) [3 0 R /Fit] (B) 10 0 R] >>",
    );
    b.object(
        8,
        "<< /Limits [(C) (C)] /Names [(C) [3 0 R /XYZ 0 0 null]] >>",
    );
    b.object(
        9,
        "<< /Type /Filespec /F (a.txt) /EF << /F 11 0 R >> /CI << /Title (Article) >> >>",
    );
    b.stream(
        11,
        "/Type /EmbeddedFile /Subtype /text#2Fplain /Params << /Size 5 >>",
        b"hello",
    );
    b.object(10, "[3 0 R /FitH 700]");
    b.build(1)
}

/// A page whose `/Resources /Font /F1` entry is a self-referencing
/// object (`6 0 R`'s own content is literally `6 0 R`): resolving it loops
/// until the resolve-depth guard trips, yielding `Error::CircularReference`
/// — the one way `AsyncDocument::resolve`/`Document::resolve` can ever fail
/// on a resource-category entry (a missing or unreadable target instead
/// resolves leniently to `Null`). Core's `referenced_dict_entries` silently
/// skips such an entry (`let Ok(target) = ... else { continue }`); the
/// async logical layer must match exactly rather than surfacing a salvage
/// `Err`.
fn circular_font_ref_doc() -> Vec<u8> {
    let mut b = PdfBuilder::new();
    b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
    b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.object(
        3,
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
         /Resources << /Font << /F1 6 0 R >> >> /Contents 4 0 R >>",
    );
    b.stream(4, "", b"BT ET");
    b.object(6, "6 0 R"); // self-reference: resolving /F1 hits CircularReference
    b.build(1)
}

/// Debug digest of one side's element sequence. `Err` items collapse to
/// "ERR": the two sides use different error types, and parity is about
/// what streams, not message text.
fn digest_sync(doc: &Document, opts: ElementOpts) -> Vec<String> {
    doc.elements(opts)
        .map(|item| match item {
            Ok(element) => format!("{element:?}"),
            Err(_) => "ERR".to_string(),
        })
        .collect()
}

async fn digest_async(doc: &AsyncDocument, opts: ElementOpts) -> Vec<String> {
    let mut stream = doc.elements(opts);
    let mut digest = Vec::new();
    while let Some(item) = stream.next().await {
        digest.push(match item {
            Ok(element) => format!("{element:?}"),
            Err(_) => "ERR".to_string(),
        });
    }
    digest
}

// Covers ISO 32000-1 §12.7.8, §12.8.2.2, §14.3.2, §14.3.3 and §14.9.2.4.
#[tokio::test]
async fn form_packets_permissions_and_metadata_agree() {
    let mut b = PdfBuilder::new().trailer_extra("/Info 4 0 R");
    b.object(
        1,
        "<< /Type /Catalog /Pages 2 0 R /Metadata 5 0 R \
         /AcroForm << /Fields [] /XFA [(template) 6 0 R] >> \
         /Perms << /DocMDP 7 0 R >> >>",
    );
    b.object(2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
    b.object(
        3,
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Metadata 8 0 R >>",
    );
    b.object(4, "<< /Trapped 9 0 R >>");
    b.stream(5, "/Type /Metadata /Subtype /XML", b"<catalog/>");
    b.stream(6, "/Filter /ASCIIHexDecode", b"3c782f3e>");
    b.object(
        7,
        "<< /Type /Sig /Reference [<< /Type /SigRef /TransformMethod /DocMDP \
         /TransformParams << /Type /TransformParams /P 1 /V /1.2 >> >>] >>",
    );
    b.stream(8, "/Type /Metadata /Subtype /XML", b"<page/>");
    b.object(9, "/True");
    b.object(10, "[(en) (Hello) (de) (Hallo) () (Default)]");
    let bytes = b.build(1);
    let sync = Document::load(bytes.clone()).unwrap();
    let doc = AsyncDocument::from_bytes(bytes).await.unwrap();
    assert_eq!(doc.trapped().await, pdfboss_core::Trapped::True);
    assert_eq!(doc.trapped().await, sync.trapped());
    assert_eq!(
        doc.xmp_metadata().await.unwrap(),
        sync.xmp_metadata().unwrap()
    );
    let page = doc.page(0).unwrap();
    let packet = doc.metadata_stream(page.dict()).await.unwrap().unwrap();
    assert_eq!(packet, b"<page/>");
    assert_eq!(
        packet,
        sync.metadata_stream(sync.page(0).unwrap().dict())
            .unwrap()
            .unwrap()
    );
    let packets = doc.xfa_packets().await;
    assert_eq!(packets, sync.xfa_packets());
    assert_eq!(packets.len(), 1);
    let data = doc.xfa_packet_data(&packets[0]).await.unwrap();
    assert_eq!(data, b"<x/>");
    assert_eq!(data, sync.xfa_packet_data(&packets[0]).unwrap());
    let references = doc.permission_references().await.unwrap();
    assert_eq!(references, sync.permission_references().unwrap());
    assert_eq!(references.doc_mdp.len(), 1);
    assert!(matches!(
        references.doc_mdp[0].transform_params,
        Some(pdfboss_core::TransformParams::DocMdp { permission: 1, .. })
    ));
    let alternatives = pdfboss_core::Object::Ref(ObjRef { num: 10, gen: 0 });
    let texts = doc.multi_language_text(&alternatives).await.unwrap();
    assert_eq!(texts, sync.multi_language_text(&alternatives).unwrap());
    assert_eq!(texts.select("DE"), Some("Hallo"));
}

#[tokio::test]
async fn documents_agree_on_objects_streams_metadata_and_pages() {
    for (name, data) in fixtures() {
        let sync_doc = Document::load(data.clone()).unwrap();
        let doc = AsyncDocument::from_bytes(data).await.unwrap();
        assert_eq!(doc.version(), sync_doc.version(), "{name}: version");
        let effective = doc.effective_version().await;
        assert_eq!(
            effective,
            sync_doc.effective_version(),
            "{name}: catalog version"
        );
        if name == "outline" {
            assert_eq!(effective, (2, 0));
        }
        assert_eq!(doc.page_count(), sync_doc.page_count(), "{name}: pages");
        assert_eq!(
            doc.metadata().await.unwrap(),
            sync_doc.metadata(),
            "{name}: metadata"
        );
        let named_pages = doc.named_pages().await;
        assert_eq!(named_pages, sync_doc.named_pages(), "{name}: named pages");
        assert_eq!(named_pages.len(), usize::from(name == "names"));

        for tree in NameTree::ALL {
            assert_eq!(
                doc.names(tree).await,
                sync_doc.names(tree),
                "{name}: names {tree:?}"
            );
            for key in [b"A".as_slice(), b"B", b"C", b"a.txt", b"missing"] {
                assert_eq!(
                    doc.named(tree, key).await,
                    sync_doc.named(tree, key),
                    "{name}: named {tree:?} {key:?}"
                );
            }
        }
        assert_eq!(
            doc.named_destinations().await,
            sync_doc.named_destinations(),
            "{name}: named destinations"
        );
        assert_eq!(doc.outline().await, sync_doc.outline(), "{name}: outline");
        // Covers ISO 32000-1 §12.3.5 and §7.11.6.
        let collection = doc.collection().await;
        assert_eq!(collection.is_some(), name == "names");
        assert_eq!(collection, sync_doc.collection(), "{name}: collection");
        let files = doc.embedded_files().await;
        assert_eq!(files, sync_doc.embedded_files(), "{name}: embedded files");
        for file in &files {
            assert_eq!(
                doc.embedded_file_data(file).await.ok(),
                sync_doc.embedded_file_data(file).ok(),
                "{name}: embedded file {}",
                file.name
            );
        }
        assert_eq!(
            doc.page_labels().await,
            sync_doc.page_labels(),
            "{name}: page labels"
        );
        assert_eq!(
            doc.language().await,
            sync_doc.language(),
            "{name}: language"
        );
        assert_eq!(
            doc.extensions().await,
            sync_doc.extensions(),
            "{name}: extensions"
        );
        assert_eq!(
            doc.viewer_preferences().await,
            sync_doc.viewer_preferences(),
            "{name}: viewer preferences"
        );
        assert_eq!(
            doc.interactive_form().await,
            sync_doc.interactive_form(),
            "{name}: interactive form"
        );
        assert_eq!(
            doc.form_fields().await,
            sync_doc.form_fields(),
            "{name}: form fields"
        );
        // Covers ISO 32000-1 §12.7.3.3.
        if name == "outline" {
            let fields = sync_doc.form_fields();
            assert_eq!(
                fields[0].default_appearance.as_deref(),
                Some("/TiRo 12 Tf 0 0 1 rg")
            );
            assert_eq!(fields[0].quadding, Quadding::Centered);
            assert_eq!(fields[0].default_style.as_deref(), Some("font: Times"));
            assert_eq!(fields[0].rich_text.as_deref(), Some("<p>Ada</p>"));
        }
        // Covers ISO 32000-1 §14.11.5.
        assert_eq!(
            doc.output_intents().await,
            sync_doc.output_intents(),
            "{name}: output intents"
        );
        if name == "outline" {
            let intents = sync_doc.output_intents();
            assert_eq!(intents.len(), 1, "{name}: output intents");
            assert_eq!(intents[0].subtype, "GTS_PDFA1");
            assert_eq!(intents[0].info.as_deref(), Some("sRGB"));
        }
        // Covers ISO 32000-1 §14.5.
        assert_eq!(
            doc.piece_info().await,
            sync_doc.piece_info(),
            "{name}: piece info"
        );
        for index in 0..doc.page_count() {
            let page = doc.page(index).unwrap();
            let sync_page = sync_doc.page(index).unwrap();
            assert_eq!(
                doc.page_piece_info(&page).await,
                sync_doc.page_piece_info(&sync_page),
                "{name}: page {index} piece info"
            );
        }
        if name == "outline" {
            let pieces = sync_doc.piece_info();
            assert_eq!(pieces.len(), 1, "{name}: piece info");
            assert_eq!(pieces[0].product, "Illustrator");
            let page_pieces = sync_doc.page_piece_info(&sync_doc.page(0).unwrap());
            assert_eq!(page_pieces.len(), 1, "{name}: page piece info");
            assert_eq!(page_pieces[0].product, "Scanner");
        }
        // Covers ISO 32000-1 §12.3.4.
        for index in 0..doc.page_count() {
            let page = doc.page(index).unwrap();
            let sync_page = sync_doc.page(index).unwrap();
            assert_eq!(
                doc.thumbnail(&page).await,
                sync_doc.thumbnail(&sync_page),
                "{name}: page {index} thumbnail"
            );
        }
        if name == "outline" {
            let thumbnail = sync_doc.thumbnail(&sync_doc.page(0).unwrap()).unwrap();
            assert_eq!((thumbnail.width, thumbnail.height), (2, 1));
        }
        // Covers ISO 32000-1 §12.4.3.
        assert_eq!(
            doc.articles().await,
            sync_doc.articles(),
            "{name}: articles"
        );
        for index in 0..doc.page_count() {
            let page = doc.page(index).unwrap();
            let sync_page = sync_doc.page(index).unwrap();
            assert_eq!(
                doc.page_beads(&page).await,
                sync_doc.page_beads(&sync_page),
                "{name}: page {index} beads"
            );
        }
        if name == "outline" {
            let threads = sync_doc.articles();
            assert_eq!(threads.len(), 1, "{name}: articles");
            assert_eq!(threads[0].info.title.as_deref(), Some("Story"));
            assert_eq!(threads[0].beads.len(), 1);
            assert_eq!(sync_doc.page_beads(&sync_doc.page(0).unwrap()).len(), 1);
        }
        // Covers ISO 32000-1 §12.4.4.
        for index in 0..doc.page_count() {
            let page = doc.page(index).unwrap();
            let sync_page = sync_doc.page(index).unwrap();
            assert_eq!(doc.user_unit(&page).await, sync_doc.user_unit(&sync_page));
            assert_eq!(doc.tab_order(&page).await, sync_doc.tab_order(&sync_page));

            assert_eq!(
                doc.presentation(&page).await,
                sync_doc.presentation(&sync_page),
                "{name}: page {index} presentation"
            );
        }
        if name == "outline" {
            let shown = sync_doc.presentation(&sync_doc.page(0).unwrap()).unwrap();
            assert_eq!(shown.duration, Some(5.0));
            assert_eq!(
                shown.transition.map(|t| t.style),
                Some(pdfboss_core::TransitionStyle::Split)
            );
        }
        // Covers ISO 32000-1 §12.8.4.
        assert_eq!(
            doc.permission_handlers().await,
            sync_doc.permission_handlers(),
            "{name}: permission handlers"
        );
        if name == "outline" {
            let handlers = sync_doc.permission_handlers().unwrap();
            assert_eq!(
                handlers.doc_mdp.as_ref().and_then(|s| s.name.as_deref()),
                Some("Certifier")
            );
            assert_eq!(handlers.usage_rights, None);
        }
        // Covers ISO 32000-1 §12.10.1.
        assert_eq!(
            doc.requirements().await,
            sync_doc.requirements(),
            "{name}: requirements"
        );
        if name == "outline" {
            let requirements = sync_doc.requirements();
            assert_eq!(requirements.len(), 1, "{name}: requirements");
            assert_eq!(requirements[0].kind, "EnableJavaScripts");
            // Covers ISO 32000-1 §12.10.2.
            assert_eq!(requirements[0].handlers.len(), 1, "{name}: handlers");
            assert_eq!(requirements[0].handlers[0].kind, "NoOp");
            assert_eq!(requirements[0].handlers[0].script, None);
        }
        // Covers ISO 32000-1 §12.9.
        for index in 0..doc.page_count() {
            let page = doc.page(index).unwrap();
            let sync_page = sync_doc.page(index).unwrap();
            assert_eq!(
                doc.viewports(&page).await,
                sync_doc.viewports(&sync_page),
                "{name}: page {index} viewports"
            );
        }
        if name == "outline" {
            let viewports = sync_doc.viewports(&sync_doc.page(0).unwrap());
            assert_eq!(viewports.len(), 1, "{name}: viewports");
            assert_eq!(viewports[0].name.as_deref(), Some("Map"));
            let measure = viewports[0].measure.as_ref().unwrap();
            assert_eq!(measure.scale_ratio.as_deref(), Some("1in = 1ft"));
            assert_eq!(measure.x[0].conversion, 0.0139);
        }
        // Covers ISO 32000-1 §14.11.4.
        for index in 0..doc.page_count() {
            let page = doc.page(index).unwrap();
            let sync_page = sync_doc.page(index).unwrap();
            assert_eq!(
                doc.separation_info(&page).await,
                sync_doc.separation_info(&sync_page),
                "{name}: page {index} separation info"
            );
        }
        if name == "outline" {
            let separation = sync_doc
                .separation_info(&sync_doc.page(0).unwrap())
                .unwrap();
            assert_eq!(separation.device_colorant, "Cyan");
            assert_eq!(separation.pages, [pdfboss_core::ObjRef { num: 3, gen: 0 }]);
        }
        // Covers ISO 32000-1 §12.5.2 and §12.6.3.
        for index in 0..doc.page_count() {
            let page = doc.page(index).unwrap();
            let sync_page = sync_doc.page(index).unwrap();
            assert_eq!(
                doc.annotations(&page).await,
                sync_doc.annotations(&sync_page),
                "{name}: page {index} annotations"
            );
            assert_eq!(
                doc.detailed_annotations(&page).await,
                sync_doc.detailed_annotations(&sync_page),
                "{name}: page {index} annotation details"
            );
            assert_eq!(
                doc.page_additional_actions(&page).await,
                sync_doc.page_additional_actions(&sync_page),
                "{name}: page {index} additional actions"
            );
        }
        assert_eq!(
            doc.additional_actions().await,
            sync_doc.additional_actions(),
            "{name}: document additional actions"
        );
        if name == "outline" {
            let page = sync_doc.page(0).unwrap();
            let annotations = sync_doc.annotations(&page);
            assert_eq!(annotations.len(), 4, "{name}: annotations");
            assert_eq!(annotations[0].subtype, "Link");
            let action = annotations[0].action.as_ref().unwrap();
            assert!(
                matches!(
                    action.kind,
                    pdfboss_core::ActionKind::GoTo {
                        destination: Some(_),
                        ..
                    }
                ),
                "{:?}",
                action.kind
            );
            assert_eq!(action.next.len(), 1);
            let reply = &annotations[1];
            assert_eq!(
                reply.state.as_ref().map(|s| s.state.as_str()),
                Some("Accepted")
            );
            assert_eq!(
                reply.markup.as_ref().unwrap().in_reply_to,
                Some(ObjRef { num: 21, gen: 0 })
            );
            let file = annotations[2].file.as_ref().unwrap();
            assert_eq!(
                doc.file_spec_data(file).await.unwrap(),
                sync_doc.file_spec_data(file).unwrap()
            );
            assert_eq!(sync_doc.file_spec_data(file).unwrap(), b"a,b\n");
            assert_eq!(annotations[3].markup.as_ref().unwrap().opacity, 0.5);
            assert_eq!(sync_doc.page_additional_actions(&page).len(), 1);
            assert_eq!(sync_doc.additional_actions().len(), 1);
        }
        // Covers ISO 32000-1 §12.8.5.
        assert_eq!(
            doc.legal_attestation().await,
            sync_doc.legal_attestation(),
            "{name}: legal attestation"
        );
        if name == "outline" {
            let legal = sync_doc.legal_attestation().unwrap();
            assert_eq!(legal.uri_actions, 1);
            assert_eq!(legal.attestation.as_deref(), Some("Checked"));
        }
        for index in 0..=doc.page_count() {
            assert_eq!(
                doc.page_label(index).await,
                sync_doc.page_label(index),
                "{name}: page label {index}"
            );
        }
        for key in [b"A".as_slice(), b"B", b"C", b"Old", b"missing"] {
            assert_eq!(
                doc.named_destination(key).await,
                sync_doc.named_destination(key),
                "{name}: named destination {key:?}"
            );
            let value = pdfboss_core::Object::String(key.to_vec());
            assert_eq!(
                doc.destination(&value).await,
                sync_doc.destination(&value),
                "{name}: destination {key:?}"
            );
        }
        for num in 1..=10u32 {
            let r = ObjRef { num, gen: 0 };
            match sync_doc.get(r) {
                Ok(expected) => {
                    let object = doc.get_object(r).await.unwrap();
                    assert_eq!(object, expected, "{name}: object {num}");
                    if let Some(stream) = object.as_stream() {
                        assert_eq!(
                            doc.decode_stream(stream).await.unwrap(),
                            sync_doc.stream_data(stream).unwrap(),
                            "{name}: stream {num}"
                        );
                    }
                }
                Err(_) => assert!(
                    doc.get_object(r).await.is_err(),
                    "{name}: object {num} must fail on both sides"
                ),
            }
        }
    }
}

/// The linearization parameter dictionary reads the same on both sides,
/// and both apply Table F.1's rule that `/L` must name the actual length.
// Covers ISO 32000-1 Annex F.3.
#[tokio::test]
async fn linearization_dictionaries_agree() {
    let mut b = PdfBuilder::new();
    b.object(
        43,
        "<< /Linearized 1 /L 0000000000 /H [ 0 0 ] /O 46 /E 0 /N 1 /T 0 >>",
    );
    b.object(44, "<< /Type /Catalog /Pages 45 0 R >>");
    b.object(45, "<< /Type /Pages /Kids [46 0 R] /Count 1 >>");
    b.object(46, "<< /Type /Page /Parent 45 0 R /MediaBox [0 0 10 10] >>");
    let mut current = b.build(44);
    let length = format!("{:010}", current.len());
    let at = current
        .windows(10)
        .position(|w| w == b"0000000000")
        .unwrap();
    current[at..at + 10].copy_from_slice(length.as_bytes());
    let mut updated = current.clone();
    updated.extend_from_slice(b"%appended update\n");
    for (data, linearized) in [(current, true), (updated, false)] {
        let sync_doc = Document::load(data.clone()).unwrap();
        let doc = AsyncDocument::from_bytes(data).await.unwrap();
        assert_eq!(doc.linearization(), sync_doc.linearization());
        assert_eq!(doc.linearization().unwrap().first_page_object, 46);
        assert_eq!(doc.is_linearized(), linearized);
        assert_eq!(sync_doc.is_linearized(), linearized);
    }
}

#[tokio::test]
async fn full_element_sequences_are_identical() {
    let all = ElementOpts {
        physical: true,
        logical: true,
        pages: None,
        content_ops: true,
    };
    for (name, data) in fixtures() {
        let sync_doc = Document::load(data.clone()).unwrap();
        let doc = AsyncDocument::from_bytes(data).await.unwrap();
        for opts in [ElementOpts::default(), all.clone()] {
            let expected = digest_sync(&sync_doc, opts.clone());
            let streamed = digest_async(&doc, opts.clone()).await;
            assert_eq!(streamed, expected, "{name}: element sequence ({opts:?})");
        }
    }
}

#[tokio::test]
async fn circular_font_ref_is_skipped_not_erred_on_both_sides() {
    let data = circular_font_ref_doc();
    let sync_doc = Document::load(data.clone()).unwrap();
    let doc = AsyncDocument::from_bytes(data).await.unwrap();
    let opts = ElementOpts {
        physical: false,
        logical: true,
        pages: None,
        content_ops: false,
    };
    let sync_digest = digest_sync(&sync_doc, opts.clone());
    let async_digest = digest_async(&doc, opts).await;
    assert_eq!(
        async_digest, sync_digest,
        "circular font ref: full element-sequence parity"
    );
    assert!(
        !sync_digest.iter().any(|e| e == "ERR"),
        "core silently skips the circular ref (no Err element): {sync_digest:?}"
    );
    assert!(
        !async_digest.iter().any(|e| e == "ERR"),
        "async must also silently skip (no salvage Err element): {async_digest:?}"
    );
    // Only the Page element remains: the circular font entry contributes
    // nothing on either side.
    assert_eq!(sync_digest.len(), 1, "digest: {sync_digest:?}");
}

// --- Controller-required extra: indirect /DecodeParms bridging ---
//
// The filter pipeline resolves `/DecodeParms` synchronously (it takes a
// `&dyn Resolve`), so an *indirect* `/DecodeParms` reference exercises the
// async side's `prefetch_filter_refs`/`MapResolve` bridge: the document must
// fetch the referenced dict up front so `decode_stream` can hand the sync
// filter pipeline a resolver that already knows the answer. A trivial
// (parameterless) `/DecodeParms` dict wouldn't catch a broken bridge — an
// unresolved reference and a resolved-but-empty dict behave identically — so
// this fixture uses TIFF-predictor (`/Predictor 2`) parameters, whose actual
// numeric value changes the decoded bytes.

/// Forward TIFF-predictor (horizontal differencing, 8-bit, single row
/// spanning the whole payload): the inverse of what
/// `pdfboss_core::filters::predictor::apply` undoes.
fn tiff_predict(raw: &[u8]) -> Vec<u8> {
    let mut out = raw.to_vec();
    for i in (1..out.len()).rev() {
        out[i] = out[i].wrapping_sub(out[i - 1]);
    }
    out
}

/// Zlib-compresses `data`, mirroring the mechanism pdfboss-core's own
/// `filters::flate` tests use to build FlateDecode fixtures (that helper is
/// private to `pdfboss-core`, so this is a same-mechanism reimplementation
/// via the workspace's existing `flate2` dependency, not shared code).
fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

#[tokio::test]
async fn indirect_decode_parms_reference_decodes_identically() {
    let content: &[u8] = b"BT /F1 12 Tf 72 720 Td (indirect parms bridge) Tj ET";
    let predicted = tiff_predict(content);
    let compressed = zlib_compress(&predicted);

    let mut b = PdfBuilder::new();
    b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
    b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.object(
        3,
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
         /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
    );
    b.object(5, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    // The DecodeParms dict lives in its own indirect object (6), so the
    // stream's /DecodeParms entry below is a reference, not an inline dict.
    b.object(6, &format!("<< /Predictor 2 /Columns {} >>", content.len()));
    b.stream(4, "/Filter /FlateDecode /DecodeParms 6 0 R", &compressed);
    let data = b.build(1);

    let sync_doc = Document::load(data.clone()).unwrap();
    let doc = AsyncDocument::from_bytes(data).await.unwrap();

    let r = ObjRef { num: 4, gen: 0 };
    let sync_object = sync_doc.get(r).unwrap();
    let sync_stream = sync_object.as_stream().unwrap();
    let sync_out = sync_doc.stream_data(sync_stream).unwrap();

    let async_object = doc.get_object(r).await.unwrap();
    let async_stream = async_object.as_stream().unwrap();
    let async_out = doc.decode_stream(async_stream).await.unwrap();

    assert_eq!(
        sync_out, content,
        "sync side must reconstruct the source text"
    );
    assert_eq!(
        async_out, sync_out,
        "indirect /DecodeParms must decode identically on both sides"
    );
}

/// A three-level tree whose `/MediaBox` (A4), `/Rotate` and `/CropBox` are
/// declared on `/Pages` nodes, never on the leaf: the attributes only reach
/// the page by inheritance (ISO 32000-1 7.7.3.4).
fn inherited_attrs_doc() -> Vec<u8> {
    let mut b = PdfBuilder::new();
    b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
    b.object(
        2,
        "<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 \
         /MediaBox [0 0 595 842] /Rotate 90 >>",
    );
    // An intermediate node overrides /Rotate and adds a /CropBox.
    b.object(
        3,
        "<< /Type /Pages /Parent 2 0 R /Kids [4 0 R] /Count 1 \
         /Rotate 180 /CropBox [10 10 300 400] >>",
    );
    b.object(4, "<< /Type /Page /Parent 3 0 R /Contents 5 0 R >>");
    b.stream(5, "", b"BT ET");
    b.object(6, "<< /Type /Page /Parent 2 0 R /Contents 7 0 R >>");
    b.stream(7, "", b"BT ET");
    b.build(1)
}

/// One page declaring `/BleedBox`, `/TrimBox` and `/ArtBox` on the leaf
/// (with an indirect coordinate), one declaring none, and a `/TrimBox` on
/// the `/Pages` node that must NOT leak down: the boxes are not in ISO
/// 32000-1 Table 30's inheritable set, so both walks must read them from
/// the leaf dictionary only.
fn page_boxes_doc() -> Vec<u8> {
    let mut b = PdfBuilder::new();
    b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
    b.object(
        2,
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 \
         /MediaBox [0 0 600 800] /TrimBox [1 1 2 2] >>",
    );
    b.object(
        3,
        "<< /Type /Page /Parent 2 0 R /CropBox [50 50 550 750] \
         /BleedBox [40 40 560 760] /TrimBox [60 70 540 5 0 R] \
         /ArtBox [100 100 700 700] >>",
    );
    b.object(4, "<< /Type /Page /Parent 2 0 R >>");
    b.object(5, "730");
    b.build(1)
}

/// Every page attribute the two APIs hand out must be identical: media box,
/// crop box, bleed/trim/art boxes, rotation, size, object reference and
/// dictionary. The fixture declares everything on `/Pages` nodes, so a
/// traversal that fails to inherit reports US Letter for an A4 page —
/// silently, which is why this compares every field rather than probing one.
// Covers ISO 32000-1 §7.7.3.4.
#[tokio::test]
async fn pages_agree_with_the_sync_document() {
    let mut cases = fixtures();
    cases.push(("inherited_attrs", inherited_attrs_doc()));
    cases.push(("page_boxes", page_boxes_doc()));
    for (name, bytes) in cases {
        let sync_doc = Document::load(bytes.clone()).expect("sync load");
        let async_doc = AsyncDocument::from_bytes(bytes).await.expect("async open");
        assert_eq!(
            sync_doc.page_count(),
            async_doc.page_count(),
            "{name}: page counts"
        );
        for i in 0..sync_doc.page_count() {
            let s = sync_doc.page(i).expect("sync page");
            let a = async_doc.page(i).expect("async page");
            assert_eq!(s.media_box, a.media_box, "{name} page {i}: media box");
            assert_eq!(s.crop_box, a.crop_box, "{name} page {i}: crop box");
            assert_eq!(s.bleed_box, a.bleed_box, "{name} page {i}: bleed box");
            assert_eq!(s.trim_box, a.trim_box, "{name} page {i}: trim box");
            assert_eq!(s.art_box, a.art_box, "{name} page {i}: art box");
            assert_eq!(s.rotate, a.rotate, "{name} page {i}: rotation");
            assert_eq!(s.size(), a.size(), "{name} page {i}: size");
            assert_eq!(
                s.object_ref(),
                a.object_ref(),
                "{name} page {i}: object ref"
            );
            assert_eq!(s.dict(), a.dict(), "{name} page {i}: dict");
            assert_eq!(s.resources, a.resources, "{name} page {i}: resources");
        }
        let oob = async_doc.page(sync_doc.page_count());
        assert!(oob.is_err(), "{name}: out-of-bounds page errs");
    }
}

/// The whole point of the parity workstream, exercised end to end: the SAME
/// text-extraction and rendering implementations run over an
/// `AsyncDocument`, produce byte-identical output to the synchronous API,
/// and do so from inside `tokio::spawn` — which is the `Send + 'static`
/// gate enforced by a real runtime rather than a type assertion.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_algorithms_run_over_the_async_document() {
    let bytes = multi_page_doc(&["alpha", "beta", "gamma"]);
    let sync_doc = Document::load(bytes.clone()).expect("sync load");
    let async_doc = AsyncDocument::from_bytes(bytes).await.expect("async open");

    for i in 0..sync_doc.page_count() {
        let sync_page = sync_doc.page(i).expect("sync page");
        let expected_text =
            pdfboss_output::extract_text(&sync_doc, &sync_page, ReadingOrder::Content)
                .expect("sync text");
        let (expected_pix, _) = pdfboss_render::render_page_reporting(
            &sync_doc,
            &sync_page,
            1.0,
            &pdfboss_render::RenderOptions::default(),
        )
        .expect("sync render");

        let doc = async_doc.clone();
        let handle = tokio::spawn(async move {
            let page = doc.page(i).expect("async page");
            let oc = doc.oc_state().await;
            let text = pdfboss_output::extract_text_with(
                doc.clone(),
                &page,
                oc.as_ref(),
                None,
                ReadingOrder::Content,
            )
            .await
            .expect("async text");
            let opts = pdfboss_render::RenderOptions {
                oc: doc.oc_state().await.map(std::sync::Arc::new),
                ..Default::default()
            };
            let (pix, _) = pdfboss_render::render_page_reporting_with(doc, &page, 1.0, &opts)
                .await
                .expect("async render");
            (text, pix)
        });
        let (text, pix) = handle.await.expect("spawned task");
        assert_eq!(text, expected_text, "page {i}: extracted text");
        assert_eq!(
            pix.data, expected_pix.data,
            "page {i}: rendered pixels must be byte-identical"
        );
    }
}

/// A document with optional content renders identically over both
/// documents once the async caller passes `AsyncDocument::oc_state` through
/// the render options — the synchronous entry reads the same configuration
/// itself. Leaving the options bare paints the hidden layer, so the
/// comparison genuinely exercises the gate.
#[tokio::test]
async fn optional_content_renders_identically() {
    let mut b = PdfBuilder::new();
    b.object(
        1,
        "<< /Type /Catalog /Pages 2 0 R /OCProperties \
         << /OCGs [8 0 R] /D << /OFF [8 0 R] >> >> >>",
    );
    b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.object(
        3,
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] \
         /Resources << /Properties << /H 8 0 R >> >> /Contents 4 0 R >>",
    );
    b.stream(4, "", b"1 0 0 rg /OC /H BDC 10 10 80 80 re f EMC");
    b.object(8, "<< /Type /OCG /Name (layer) >>");
    let bytes = b.build(1);

    let sync_doc = Document::load(bytes.clone()).expect("sync load");
    let sync_page = sync_doc.page(0).expect("sync page");
    let (expected, report) = pdfboss_render::render_page_reporting(
        &sync_doc,
        &sync_page,
        1.0,
        &pdfboss_render::RenderOptions::default(),
    )
    .expect("sync render");
    assert_eq!(report.hidden, 1, "the sync entry reads the configuration");

    let async_doc = AsyncDocument::from_bytes(bytes).await.expect("async open");
    let page = async_doc.page(0).expect("async page");
    let opts = pdfboss_render::RenderOptions {
        oc: async_doc.oc_state().await.map(std::sync::Arc::new),
        ..Default::default()
    };
    let (pix, report) =
        pdfboss_render::render_page_reporting_with(async_doc.clone(), &page, 1.0, &opts)
            .await
            .expect("async render");
    assert_eq!(report.hidden, 1);
    assert_eq!(pix.data, expected.data, "pixels must be byte-identical");

    let (bare, _) = pdfboss_render::render_page_reporting_with(
        async_doc,
        &page,
        1.0,
        &pdfboss_render::RenderOptions::default(),
    )
    .await
    .expect("bare async render");
    assert_ne!(
        bare.data, expected.data,
        "without the state the hidden layer paints, so the parity above is real"
    );
}

/// Both documents build the same state for every usage application event
/// and read the same groups: a print-only layer is off under View, on
/// under Print, and untouched by the default configuration alone.
// Covers ISO 32000-1 §8.11.4.4 and §8.11.4.5.
#[tokio::test]
async fn optional_content_states_and_groups_agree() {
    use pdfboss_core::OcEvent;
    let mut b = PdfBuilder::new();
    b.object(
        1,
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [8 0 R 9 0 R] \
         /D << /OFF [9 0 R] /AS [ << /Event /View /OCGs [8 0 R] /Category [/View] >> \
         << /Event /Print /OCGs [8 0 R] /Category [/Print] >> ] >> >> >>",
    );
    b.object(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    b.object(3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>");
    b.object(
        8,
        "<< /Type /OCG /Name (print only) /Usage << /View << /ViewState /OFF >> \
         /Print << /PrintState /ON /Subtype /Watermark >> >> >>",
    );
    b.object(9, "<< /Type /OCG /Name (guides) /Intent /Design >>");
    let bytes = b.build(1);
    let sync_doc = Document::load(bytes.clone()).expect("sync load");
    let async_doc = AsyncDocument::from_bytes(bytes).await.expect("async open");
    let print_only = pdfboss_core::ObjRef { num: 8, gen: 0 };
    for event in [
        Some(OcEvent::View),
        Some(OcEvent::Print),
        Some(OcEvent::Export),
        None,
    ] {
        let sync_state = sync_doc.oc_state_for(event).expect("sync state");
        let async_state = async_doc.oc_state_for(event).await.expect("async state");
        assert_eq!(sync_state, async_state, "{event:?}: state");
        assert_eq!(
            sync_state.hidden(print_only),
            event == Some(OcEvent::View),
            "{event:?}: the print-only layer is off on screen only"
        );
        let sync_groups = sync_doc.optional_content_groups(event);
        assert_eq!(
            sync_groups,
            async_doc.optional_content_groups(event).await,
            "{event:?}: groups"
        );
        assert_eq!(sync_groups.len(), 2);
        assert_eq!(
            sync_groups[0].usage.print_subtype.as_deref(),
            Some("Watermark")
        );
        assert!(
            sync_groups[1].visible,
            "a Design group under a View configuration"
        );
    }
    assert_eq!(
        async_doc.oc_state().await,
        async_doc.oc_state_for(Some(OcEvent::View)).await,
        "the default state is the View event's"
    );
}

/// An encryption dictionary whose `/CF` is an indirect object is followed by
/// both readers, so the file opens and decrypts the same way on each side.
// Covers ISO 32000-1 §7.6.3.2 and §7.6.5.
#[tokio::test]
async fn indirect_crypt_filter_dictionaries_decrypt_identically() {
    let bytes = pdfboss_testkit::encrypted_rc4_doc_with_indirect_cf("Behind a reference");
    let sync_doc = Document::load(bytes.clone()).expect("sync follows the /CF reference");
    let async_doc = AsyncDocument::from_bytes(bytes)
        .await
        .expect("async follows the /CF reference");

    let msg_ref = ObjRef { num: 6, gen: 0 };
    let sync_msg = sync_doc.get(msg_ref).expect("sync object");
    let async_msg = async_doc.get_object(msg_ref).await.expect("async object");
    assert_eq!(sync_msg, async_msg, "decrypted dictionaries agree");
    assert_eq!(
        async_msg
            .as_dict()
            .unwrap()
            .get("Msg")
            .unwrap()
            .as_str_bytes(),
        Some(b"Behind a reference".as_slice()),
    );
}

/// An RC4-encrypted document (Standard handler, empty user password) opens
/// asynchronously and decrypts identically to the synchronous document:
/// strings, stream data, and extracted text.
// Covers ISO 32000-1 §7.6.2.
#[tokio::test]
async fn encrypted_documents_decrypt_identically() {
    let bytes = pdfboss_testkit::encrypted_rc4_doc("Top secret message");
    let sync_doc = Document::load(bytes.clone()).expect("sync opens the file");
    let async_doc = AsyncDocument::from_bytes(bytes)
        .await
        .expect("async opens the file");

    // The encrypted /Msg string decrypts to the plaintext on both sides.
    let msg_ref = ObjRef { num: 6, gen: 0 };
    let sync_msg = sync_doc.get(msg_ref).expect("sync object");
    let async_msg = async_doc.get_object(msg_ref).await.expect("async object");
    assert_eq!(sync_msg, async_msg, "decrypted dictionaries agree");
    assert_eq!(
        async_msg
            .as_dict()
            .unwrap()
            .get("Msg")
            .unwrap()
            .as_str_bytes(),
        Some(b"Top secret message".as_slice()),
        "the string decrypts to its plaintext"
    );

    // The encrypted content stream decrypts, so text extraction agrees.
    let sync_page = sync_doc.page(0).expect("sync page");
    let async_page = async_doc.page(0).expect("async page");
    let sync_text = pdfboss_output::extract_text(&sync_doc, &sync_page, ReadingOrder::Content)
        .expect("sync text");
    let oc = async_doc.oc_state().await;
    let async_text = pdfboss_output::extract_text_with(
        async_doc.clone(),
        &async_page,
        oc.as_ref(),
        None,
        ReadingOrder::Content,
    )
    .await
    .expect("async text");
    assert_eq!(sync_text, "Top secret message");
    assert_eq!(
        sync_text, async_text,
        "extraction agrees on encrypted files"
    );

    // Markdown extraction over the same encrypted content agrees too.
    let sync_md =
        pdfboss_output::extract_page_markdown(&sync_doc, &sync_page, ReadingOrder::Content)
            .expect("sync md");
    let async_md = pdfboss_output::extract_page_markdown_with(
        async_doc.clone(),
        &async_page,
        oc.as_ref(),
        None,
        ReadingOrder::Content,
    )
    .await
    .expect("async md");
    assert_eq!(sync_md, async_md, "markdown agrees on encrypted files");
}

/// A stream whose `/Filter` is an indirect `/Crypt` naming Identity is left
/// as stored by both readers.
// Covers ISO 32000-1 §7.4.10.
#[tokio::test]
async fn indirect_crypt_filter_reference_decrypts_identically() {
    let bytes = pdfboss_testkit::encrypted_rc4_doc_with_indirect_identity_filter("Stored plain");
    let sync_doc = Document::load(bytes.clone()).expect("sync opens");
    let async_doc = AsyncDocument::from_bytes(bytes).await.expect("async opens");

    let content_ref = ObjRef { num: 5, gen: 0 };
    let sync_content = sync_doc.get(content_ref).expect("sync object");
    let async_content = async_doc
        .get_object(content_ref)
        .await
        .expect("async object");
    assert_eq!(sync_content, async_content, "decrypted streams agree");
    assert!(
        async_content
            .as_stream()
            .is_some_and(|s| s.data.starts_with(b"BT")),
        "the stream data stays in the clear"
    );
}
