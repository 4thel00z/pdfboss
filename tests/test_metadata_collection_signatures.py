"""The metadata, collection, named page, XFA, signature reference, page
entry, annotation detail and structure attribute readers, sync and async.
The fixture is a PDF built inline."""

import asyncio

import pytest

from pdfboss import (
    AsyncDocument,
    Caret,
    Collection,
    CollectionField,
    DocMdpParams,
    Document,
    FieldMdpParams,
    FormField,
    FreeText,
    PdfError,
    Redaction,
    UsageRights,
)
from test_spans import build_pdf, stream

XMP = b"<x:xmpmeta xmlns:x='adobe:ns:meta/'/>"


@pytest.fixture
def readers_pdf() -> bytes:
    """One tagged page with a table, a printed check box and three detailed
    annotations, plus a hidden template page; the catalog carries XMP, a
    collection over two attachments, XFA packets and both permission
    handlers. The information dictionary is left out."""
    return build_pdf(
        {
            1: (
                b"<< /Type /Catalog /Version /2.0 /Pages 2 0 R /Metadata 4 0 R "
                b"/Names << /EmbeddedFiles << /Names [(a) 5 0 R (b) 6 0 R] >> "
                b"/Pages << /Names [(first) 3 0 R] >> "
                b"/Templates << /Names [(extra) 7 0 R] >> >> "
                b"/Collection << /View /T /D (b) /Sort << /S [/N /T] /A [false] >> "
                b"/Schema << /N << /Subtype /N /N (Number) /O 1 /E true >> "
                b"/T << /Subtype /S /N (Title) /V false >> >> >> "
                b"/AcroForm << /Fields [8 0 R 9 0 R] /XFA [(template) 10 0 R (datasets) 11 0 R] >> "
                b"/Perms << /DocMDP 12 0 R /UR3 13 0 R >> "
                b"/MarkInfo << /Marked true >> /StructTreeRoot 14 0 R >>"
            ),
            2: b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            3: (
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /UserUnit 2.5 /Tabs /S "
                b"/Metadata 4 0 R /StructParents 0 /Contents 18 0 R "
                b"/Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> "
                b"/Annots [ "
                b"<< /Type /Annot /Subtype /Caret /Rect [0 0 9 9] /RD [1 2 3 4] /Sy /P >> "
                b"<< /Type /Annot /Subtype /FreeText /Rect [0 0 9 9] /DA (/F1 9 Tf) /Q 1 "
                b"/CL [1 2 3 4 5 6] /LE /OpenArrow /BE << /S /C /I 2 >> /BS << /W 3 >> >> "
                b"<< /Type /Annot /Subtype /Redact /Rect [0 0 9 9] /QuadPoints [0 0 1 0 1 1 0 1] "
                b"/IC [1 0 0] /OverlayText (gone) /Repeat true /DA (/F1 9 Tf) /Q 2 >> "
                b"<< /Type /Annot /Subtype /Link /Rect [0 0 9 9] >> ] >>"
            ),
            4: stream(b"/Type /Metadata /Subtype /XML", XMP),
            5: b"<< /Type /Filespec /F (a.txt) /CI << /N 7 /T << /D (Report) /P (Re: ) >> >> >>",
            6: b"<< /Type /F /F (b.txt) /CI << /N 2.5 >> >>",
            7: b"<< /Type /Template /MediaBox [0 0 10 10] >>",
            8: (
                b"<< /FT /Sig /T (approval) /V << /Type /Sig /Filter /Adobe.PPKLite /Contents <00> "
                b"/ByteRange [0 0 0 0] /Reference [<< /Type /SigRef /TransformMethod /FieldMDP "
                b"/TransformParams << /Type /TransformParams /Action /Include /Fields [(total)] "
                b"/V /1.2 >> /Data 1 0 R >>] >> >>"
            ),
            9: b"<< /FT /Tx /T (total) /V (12) >>",
            10: stream(b"", b"<template/>"),
            11: stream(b"/Filter /FlateDecode", b"not deflate"),
            12: (
                b"<< /Type /Sig /Filter /Adobe.PPKLite /Contents <00> /ByteRange [0 0 0 0] "
                b"/Reference [<< /Type /SigRef /TransformMethod /DocMDP "
                b"/TransformParams << /Type /TransformParams /P 2 /V /1.2 >> >>] >>"
            ),
            13: (
                b"<< /Type /Sig /Filter /Adobe.PPKLite /Contents <00> /ByteRange [0 0 0 0] "
                b"/Reference [<< /Type /SigRef /TransformMethod /UR3 /TransformParams "
                b"<< /Type /TransformParams /V /2.2 /Document [/FullSave] /Msg (Rights) /P true >> >>] >>"
            ),
            14: b"<< /Type /StructTreeRoot /K [15 0 R 17 0 R] /ParentTree << /Nums [0 [16 0 R 17 0 R]] >> >>",
            15: (
                b"<< /Type /StructElem /S /Table /P 14 0 R /K [16 0 R] "
                b"/A [<< /O /Table /Summary (Totals) >> "
                b"<< /O /UserProperties /P [<< /N (Part) /V 42 /F (No. 42) /H true >>] >>] >>"
            ),
            16: (
                b"<< /Type /StructElem /S /TH /P 15 0 R /Pg 3 0 R /K 0 "
                b"/A << /O /Table /RowSpan 2 /ColSpan 3 /Scope /Column /Headers [(h1)] >> >>"
            ),
            17: (
                b"<< /Type /StructElem /S /Form /P 14 0 R /Pg 3 0 R /K 1 "
                b"/A << /O /PrintField /Role /cb /checked /on /Desc (Agree) >> >>"
            ),
            18: stream(
                b"",
                b"BT /F1 12 Tf 10 100 Td /TH << /MCID 0 >> BDC (Sum) Tj EMC "
                b"/Form << /MCID 1 >> BDC (x) Tj EMC ET",
            ),
        }
    )


def test_document_metadata_and_version(readers_pdf: bytes) -> None:
    doc = Document(data=readers_pdf)
    assert (doc.version, doc.effective_version()) == ("1.7", "2.0")
    assert doc.trapped() == "unknown"
    assert doc.xmp_metadata() == XMP
    page = doc[0]
    assert page.xmp_metadata() == XMP
    assert page.user_unit() == 2.5
    assert page.tab_order() == "structure"


def test_the_collection_covers_every_attachment(readers_pdf: bytes) -> None:
    """The second file specification has ``/Type /F``; it is an attachment
    like the first, so its item is listed too."""
    collection = Document(data=readers_pdf).collection()
    assert isinstance(collection, Collection)
    assert collection.view == "tiles"
    assert collection.initial_file == b"b"
    assert collection.sort == [("N", False), ("T", True)]
    number, title = collection.schema["N"], collection.schema["T"]
    assert isinstance(number, CollectionField)
    assert (number.subtype, number.name, number.order) == ("N", "Number", 1)
    assert (number.visible, number.editable) == (True, True)
    assert (title.subtype, title.visible, title.editable) == ("S", False, False)
    first, second = collection.items[b"a"], collection.items[b"b"]
    assert (first["N"].value, first["N"].prefix) == (7, None)
    assert (first["T"].value, first["T"].prefix) == ("Report", "Re: ")
    assert second["N"].value == 2.5


def test_named_pages_and_templates(readers_pdf: bytes) -> None:
    pages = Document(data=readers_pdf).named_pages()
    assert [(p.name, p.ref, p.kind, p.page) for p in pages] == [
        (b"first", (3, 0), "visible", 0),
        (b"extra", (7, 0), "template", None),
    ]


def test_xfa_packets_decode_one_at_a_time(readers_pdf: bytes) -> None:
    doc = Document(data=readers_pdf)
    template, datasets = doc.xfa_packets()
    assert (template.name, template.ref) == ("template", (10, 0))
    assert doc.xfa_packet_data(template) == b"<template/>"
    with pytest.raises(PdfError):
        doc.xfa_packet_data(datasets)


def test_signature_references(readers_pdf: bytes) -> None:
    doc = Document(data=readers_pdf)
    declared = doc.permission_references()
    assert declared
    certified = declared.doc_mdp[0].transform_params
    assert isinstance(certified, DocMdpParams)
    assert (certified.permission, certified.version) == (2, "1.2")
    rights = declared.usage_rights[0].transform_params
    assert isinstance(rights, UsageRights)
    assert (rights.document, rights.message) == (["FullSave"], "Rights")
    assert rights.restrict_permissions
    fields = {field.name: field for field in doc.form_fields()}
    (reference,) = doc.signature_references(fields["approval"])
    assert (reference.transform_method, reference.digest_method) == ("FieldMDP", "MD5")
    assert reference.data == (1, 0)
    covered = reference.transform_params
    assert isinstance(covered, FieldMdpParams)
    assert (covered.action, covered.fields) == ("include", ["total"])
    assert doc.signature_references(fields["total"]) == []


def test_annotation_details(readers_pdf: bytes) -> None:
    caret, text, redaction, link = (
        annotation.details for annotation in Document(data=readers_pdf)[0].annotations()
    )
    assert isinstance(caret, Caret)
    assert (caret.rectangle_differences, caret.symbol) == ([1, 2, 3, 4], "paragraph")
    assert isinstance(text, FreeText)
    assert (text.default_appearance, text.quadding) == (b"/F1 9 Tf", "centered")
    assert text.callout == [(1, 2), (3, 4), (5, 6)]
    assert (text.cloud_intensity, text.line_ending) == (2, "OpenArrow")
    assert text.border_style == {"W": 3}
    assert isinstance(redaction, Redaction)
    assert redaction.quad_points == [[(0, 0), (1, 0), (1, 1), (0, 1)]]
    assert redaction.interior_color == [1, 0, 0]
    assert (redaction.overlay_text, redaction.repeat) == ("gone", True)
    assert (redaction.default_appearance, redaction.quadding) == (b"/F1 9 Tf", "right")
    assert link is None


def test_structure_attributes(readers_pdf: bytes) -> None:
    page = Document(data=readers_pdf)[0]
    header, box = page.content_items()
    (_, table), (_, cell) = header.path
    ((_, form),) = box.path
    (part,) = page.user_properties(header, table)
    assert (part.name, part.value) == ("Part", 42)
    assert (part.formatted, part.hidden) == ("No. 42", True)
    assert page.table_summary(header, table) == "Totals"
    assert page.table_cell(header, table) is None
    spans = page.table_cell(header, cell)
    assert spans
    assert (spans.row_span, spans.col_span) == (2, 3)
    assert (spans.headers, spans.scope) == ([b"h1"], "column")
    printed = page.print_field(box, form)
    assert printed
    assert (printed.role, printed.checked) == ("check-box", "on")
    assert printed.description == "Agree"
    assert page.print_field(header, cell) is None


def test_a_document_without_the_structures_reads_as_empty(hello_pdf: str) -> None:
    doc = Document(hello_pdf)
    assert doc.effective_version() == doc.version
    assert doc.xmp_metadata() is None
    assert doc.collection() is None
    assert doc.permission_references() is None
    assert (doc.named_pages(), doc.xfa_packets()) == ([], [])
    page = doc[0]
    assert (page.user_unit(), page.tab_order(), page.xmp_metadata()) == (1.0, None, None)


def test_async_twins_agree(readers_pdf: bytes) -> None:
    async def check() -> None:
        sync_doc = Document(data=readers_pdf)
        doc = await AsyncDocument.from_bytes(readers_pdf)
        for name in ("effective_version", "trapped", "xmp_metadata"):
            assert await getattr(doc, name)() == getattr(sync_doc, name)()
        for name in ("collection", "named_pages", "xfa_packets", "permission_references"):
            assert repr(await getattr(doc, name)()) == repr(getattr(sync_doc, name)())
        template, datasets = await doc.xfa_packets()
        assert await doc.xfa_packet_data(template) == b"<template/>"
        with pytest.raises(PdfError):
            await doc.xfa_packet_data(datasets)
        fields: dict[str, FormField] = {f.name: f for f in await doc.form_fields()}
        assert repr(await doc.signature_references(fields["approval"])) == repr(
            sync_doc.signature_references(fields["approval"])
        )
        page, sync_page = doc[0], sync_doc[0]
        for name in ("user_unit", "tab_order", "xmp_metadata"):
            assert await getattr(page, name)() == getattr(sync_page, name)()
        assert [repr(a.details) for a in await page.annotations()] == [
            repr(a.details) for a in sync_page.annotations()
        ]
        for item in await page.content_items():
            for _, element in item.path:
                for name in ("user_properties", "print_field", "table_cell", "table_summary"):
                    found = await getattr(page, name)(item, element)
                    assert repr(found) == repr(getattr(sync_page, name)(item, element))

    asyncio.run(check())
