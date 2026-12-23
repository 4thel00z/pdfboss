//! `copy_pages_with` over an `AsyncDocument` emits the same parts the
//! synchronous `split_document` emits for the same file, and runs as a
//! spawned tokio task, so its future is `Send + 'static`.
#![cfg(feature = "write")]

use pdfboss_aio::AsyncDocument;
use pdfboss_core::{Document, Page};
use pdfboss_testkit::{multi_page_doc, PdfBuilder};
use pdfboss_write::{copy_pages_with, split_document, WriteOptions};

#[tokio::test]
async fn async_parts_match_sync_split() {
    assert_async_parts_match(multi_page_doc(&["one", "two", "three", "four", "five"])).await;
}

#[tokio::test]
async fn async_parts_match_sync_split_when_a_link_target_is_missing() {
    let mut b = PdfBuilder::new();
    b.object(1, "<< /Type /Catalog /Pages 2 0 R >>");
    b.object(
        2,
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>",
    );
    b.object(3, "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>");
    b.object(
        4,
        "<< /Type /Annot /Subtype /Link /Rect [0 0 100 20] /Dest [78 0 R /Fit] >>",
    );
    assert_async_parts_match(b.build(1)).await;
}

async fn assert_async_parts_match(bytes: Vec<u8>) {
    let sync_parts = split_document(
        &Document::load(bytes.clone()).expect("sync doc loads"),
        2,
        WriteOptions::default(),
    )
    .expect("sync split succeeds");

    let doc = AsyncDocument::from_bytes(bytes)
        .await
        .expect("async doc opens");
    let pages: Vec<Page> = (0..doc.page_count())
        .map(|index| doc.page(index).expect("page exists"))
        .collect();
    let mut async_parts = Vec::new();
    for part in pages.chunks(2) {
        let future = copy_pages_with(
            doc.clone(),
            part.to_vec(),
            WriteOptions::default(),
            Vec::new(),
        );
        async_parts.push(
            tokio::spawn(future)
                .await
                .expect("the task completes")
                .expect("async copy succeeds"),
        );
    }

    assert_eq!(async_parts, sync_parts);
}
