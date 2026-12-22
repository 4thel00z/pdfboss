# Reading forms, bookmarks and attachments

A PDF carries more than its pages: an interactive form with its field values, a bookmark tree, page labels such as `iv` or `A-3`, named destinations, embedded files and viewer preferences. pdfboss reads all of them from the catalog as plain data, from Python, Rust and the async surfaces. Nothing here writes: form fields are read, not filled, and signatures are read as dictionaries, not verified. The full class list is in the [Python reference](../reference/python.md#the-form-and-catalog-classes).

## Python

```python
import pdfboss

doc = pdfboss.Document("form.pdf")

for field in doc.form_fields():
    if field.field_type == "text":
        print(field.name, field.text)
    elif field.button_kind == "check-box":
        print(field.name, field.checked)
    elif field.field_type == "choice":
        print(field.name, field.selected)

for item in doc.outline():
    print(item.title, item.page, len(item.children))

labels = doc.page_labels()
print(doc.page_label(0))

for attachment in doc.embedded_files():
    with open(attachment.name, "wb") as out:
        out.write(doc.embedded_file_data(attachment))

prefs = doc.viewer_preferences()
if prefs:
    print(prefs.display_doc_title, prefs.direction)
```

`form_fields()` returns every terminal field with the entries it inherits from its parents filled in: `name` is the fully qualified name, `flags` a `FieldFlags` with one boolean per flag, `value` the field's value as plain Python data, and `widgets` the widget annotations that draw it. The typed readers `text`, `checked`, `selected`, `state` and `signature` return `None` when the field is of another type. `interactive_form()` returns the form dictionary itself (`need_appearances`, `signatures_exist`, `calculation_order`, `xfa`) or `None` when the document has no form.

`outline()` returns the bookmark tree, each item with its `title`, the 0-based `page` it points to when the destination resolves through the page tree, its `destination` (fit mode and coordinates), `open`, `color`, `bold` and `italic`, and nested `children`. `named_destinations()` maps each name to a `Destination`. `page_labels()` returns the numbering ranges, and `page_label(index)` formats one page's label. `embedded_files()` lists attachments with their names, MIME type, size and dates; `embedded_file_data(file)` decodes one. Every reader has an `AsyncDocument` coroutine of the same name.

Four more readers cover the catalog and page structures a viewer consults before showing anything. `requirements()` lists the features the document needs a reader to support, each with the handlers a reader that lacks the feature would run; pdfboss reports a JavaScript handler by name and never runs it. `legal_attestation()` returns the counts of content a certifying signature cannot vouch for, one integer attribute per count and `counts()` for the whole table, with the signer's `attestation`. On a page, `viewports()` returns the measurement viewports, each a `bbox` with a `measure` whose number-format chains (`distance`, `area`, `angle` and the rest) say how user-space lengths convert to real-world units, and `separation_info()` returns a pre-separated page's `device_colorant` with the `pages` of its separation set as 0-based indices. Both page readers have `AsyncPage` coroutine twins.

```python
for viewport in doc[0].viewports():
    if viewport.measure:
        print(viewport.name, viewport.measure.scale_ratio)

separation = doc[0].separation_info()
if separation:
    print(separation.device_colorant, separation.pages)

for requirement in doc.requirements():
    print(requirement.kind, [handler.kind for handler in requirement.handlers])

legal = doc.legal_attestation()
if legal:
    print(legal.counts()["non_embedded_fonts"], legal.attestation)
```

`optional_content_groups(event)` lists the document's optional content groups, the PDF layers, in the order the catalog declares them. Each has its `name`, its `intent` names, its `usage` dictionary (`view`, `print`, `export` states, `print_subtype`, `zoom_min`, `zoom_max`, `language`, `page_element`, `creator` and the `user` entries) and `visible`, the group's state under the event asked for. The default `"view"` is the state a viewer shows on screen and the one text extraction and rendering use: the default configuration's on and off lists, then the usage application dictionaries for the View event, while a group whose intent does not match the configuration's never hides content. `"print"` and `"export"` apply that event's dictionaries instead, and `None` applies none, which is the state the standard prescribes for printing and aggregating applications.

```python
for layer in doc.optional_content_groups():
    print(layer.name, layer.visible, layer.usage.print_subtype)

printed = {layer.name: layer.visible for layer in doc.optional_content_groups("print")}
```

`effective_version()` is the version the file declares: the header's, or a later one from the catalog. `xmp_metadata()` returns the XMP packet's bytes, on the document or on a page, and `trapped()` says whether the file has been trapped for printing. `collection()` describes a PDF portfolio: the `schema` of its columns, the `sort` order, the `initial_file` and the `items` each attachment carries, keyed like the attachments' name tree. `named_pages()` lists the pages and hidden templates a form can refer to by name. `xfa_packets()` lists the streams of an XFA form, which `xfa_packet_data(packet)` decodes; pdfboss does not interpret their XML. `permission_references()` and `signature_references(field)` return what a signature declares about the changes it allows. pdfboss neither verifies the signature nor enforces the declaration.

```python
portfolio = doc.collection()
if portfolio:
    for key, item in portfolio.items.items():
        print(key, {field: value.value for field, value in item.items()})

for packet in doc.xfa_packets():
    print(packet.name, len(doc.xfa_packet_data(packet)))

declared = doc.permission_references()
if declared:
    for reference in declared.doc_mdp:
        print(reference.transform_method, reference.transform_params)
```

On a tagged page, the attributes of a structure element are read from a content item and an element of its `path`: `table_cell()` gives a cell's spans, headers and scope, `table_summary()` a table's summary, `print_field()` the state of a form field printed as page content, and `user_properties()` a producer's own values.

```python
page = doc[0]
for item in page.content_items():
    for kind, element in item.path:
        cell = page.table_cell(item, element)
        if cell:
            print(kind, cell.row_span, cell.col_span, cell.scope)
```

## Annotations, links and actions

`annotations()` on a page returns its annotation dictionaries in `/Annots` order, each read as data: the common entries of every annotation (`subtype`, `rect`, `contents`, `name`, `modified`, `flags`, `border`, `color`, `struct_parent`, `optional_content`, whether an appearance stream is present), the markup entries in `markup` (`title`, `subject`, `opacity`, `in_reply_to`, `reply_type`, `intent`, `created`, `rich_contents`, `popup`), and the entries of the subtypes pdfboss reads further: a link's `destination` (explicit or looked up by name, the page resolved to a 0-based index), a text reply's `state` and `state_model`, a text or pop-up annotation's `open` and `icon`, a pop-up's `parent`, and a file attachment's `file`. `details` holds the entries only a caret, free text or redaction annotation has; a redaction is reported, and the content it marks stays in the extracted text and the render. `file_spec_data(spec)` on the document decodes the stream a `FileSpec` embeds; a specification whose file system is `URL` exposes the address as `url` instead.

Every action is read and none is executed. `action` holds an annotation's `/A` with its `/Next` chain in `next`; `additional_actions` on an annotation, a page and the document hold the `/AA` trigger events (`"cursor-enter"`, `"mouse-up"`, `"page-open"`, `"open"`, `"will-close"` and the rest of the standard's tables) with the action each fires. An `Action` names its `kind` as the `/S` entry is written: `GoTo` carries a `destination`, `GoToR` and `GoToE` a `file` and a page-numbered `destination` or a `named_destination` in the other document (an embedded go-to adds its `target` path), `Launch` a `file` and `windows` parameters, `URI` the `uri` and `is_map`, `Named` the viewer action's `name`, `JavaScript` the `script` text; any other kind, `SubmitForm` for instance, keeps its whole dictionary in `entries`.

```python
for annotation in doc[0].annotations():
    action = annotation.action
    if action and action.kind == "URI":
        print("link to", action.uri, "at", annotation.rect)
    elif annotation.destination:
        print("link to page", annotation.destination.page)
    if annotation.markup and annotation.markup.in_reply_to is None:
        print(annotation.markup.title, "wrote:", annotation.contents)
    if annotation.file and annotation.file.ref:
        with open(annotation.file.name, "wb") as out:
            out.write(doc.file_spec_data(annotation.file))

for triggered in doc.additional_actions():
    print("document", triggered.trigger, triggered.action.kind)
```

## Rust

```rust,no_run
use pdfboss_core::Document;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let doc = Document::open("form.pdf")?;
    for field in doc.form_fields() {
        println!("{} = {:?}", field.name, field.value);
    }
    for item in doc.outline() {
        println!("{} ({} children)", item.title, item.children.len());
    }
    if let Some(labels) = doc.page_labels() {
        println!("{} label ranges", labels.len());
    }
    for file in doc.embedded_files() {
        std::fs::write(&file.name, doc.embedded_file_data(&file)?)?;
    }
    Ok(())
}
```

The same readers exist as free functions over any async object source, named with a `_with` suffix and taking the source and the trailer dictionary: `pdfboss_core::{form_fields_with, interactive_form_with, outline_with, named_destinations_with, page_labels_with, embedded_files_with, embedded_file_data_with, file_spec_data_with, viewer_preferences_with, requirements_with, legal_attestation_with, viewports_with, separation_info_with, annotations_with, action_with, page_additional_actions_with, document_additional_actions_with, optional_content_groups_with}`. `pdfboss_aio::AsyncDocument` exposes them as methods, and `Document::{requirements, legal_attestation, viewports, separation_info, annotations, action, page_additional_actions, additional_actions, file_spec_data, optional_content_groups}` are the sync forms of the last ten. The groups reader takes an `Option<OcEvent>`, the same value `Document::oc_state_for` builds a visibility state from.

## CLI

The command line has no dedicated command for these structures, but `pdfboss q` reaches the raw catalog dictionary through the object tree: the trailer's `Root` is a reference, objects are keyed by number, and a reference prints as `{"_r": [number, generation]}`.

```bash
pdfboss q form.pdf '.trailer.value.Root'              # {"_r": [131, 0]}
pdfboss q form.pdf '.objects["131"].value | keys'     # ["AcroForm", "Names", "Pages", ...]
pdfboss q form.pdf '.objects["131"].value.AcroForm'   # {"_r": [132, 0]}
```

See [Exploring PDF internals](./explorer.md) for the tree and the query language.
