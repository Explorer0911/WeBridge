use super::*;
use std::fs;
use std::io::Cursor;
use std::time::{SystemTime, UNIX_EPOCH};
use zip::ZipArchive;

fn fixture() -> (std::path::PathBuf, DocumentService) {
    let root = std::env::temp_dir().join(format!(
        "webridge-document-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    let authority = WorkspaceResolver::active_workspace(&root).unwrap();
    (root, DocumentService::with_authority(authority).unwrap())
}

fn simple_pdf(text: &str) -> Vec<u8> {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)");
    let stream = format!("BT /F1 12 Tf 72 720 Td ({escaped}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

mod document_fixtures {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/support/document_fixtures.rs"
    ));
}
use document_fixtures::{rich_docx, zip_entry};

#[test]
fn text_edit_is_hash_guarded_and_atomic() {
    let (root, service) = fixture();
    fs::write(root.join("note.md"), "# Title\nold\n").unwrap();
    let inspected = service
        .execute(DocumentRequest::Inspect {
            path: "note.md".into(),
            start_block: 1,
            max_blocks: 20,
            max_bytes: 1024,
        })
        .unwrap();
    let sha256 = match inspected {
        DocumentResult::Inspect { sha256, .. } => sha256,
        _ => unreachable!(),
    };
    let edited = service
        .execute(DocumentRequest::Edit {
            path: "note.md".into(),
            expected_sha256: sha256.clone(),
            edits: vec![DocumentEditOperation::Replace {
                block_id: "block-2".into(),
                content: "new".into(),
            }],
        })
        .unwrap();
    assert!(matches!(edited, DocumentResult::Edit { .. }));
    assert_eq!(
        fs::read_to_string(root.join("note.md")).unwrap(),
        "# Title\n\nnew"
    );
    assert_eq!(
        service
            .execute(DocumentRequest::Edit {
                path: "note.md".into(),
                expected_sha256: sha256.clone(),
                edits: vec![DocumentEditOperation::Delete {
                    block_id: "block-1".into(),
                }],
            })
            .unwrap_err(),
        DocumentError::FileChanged
    );
    assert_eq!(
        service
            .execute(DocumentRequest::Rebuild {
                path: "note.md".into(),
                content: "replacement".into(),
                source_format: DocumentFormat::Markdown,
                expected_sha256: sha256,
            })
            .unwrap_err(),
        DocumentError::FileChanged
    );
    assert_eq!(
        service
            .execute(DocumentRequest::Create {
                path: "note.md".into(),
                content: "replacement".into(),
                source_format: DocumentFormat::Markdown,
            })
            .unwrap_err(),
        DocumentError::FileChanged
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn docx_round_trip_and_search_use_document_ir() {
    let (root, service) = fixture();
    let created = service
        .execute(DocumentRequest::Create {
            path: "note.docx".into(),
            content: "# Title\nneedle\n".into(),
            source_format: DocumentFormat::Markdown,
        })
        .unwrap();
    let sha256 = match created {
        DocumentResult::Create { sha256, .. } => sha256,
        _ => unreachable!(),
    };
    let search = service
        .execute(DocumentRequest::Search {
            path: "note.docx".into(),
            query: "needle".into(),
            case_sensitive: true,
            max_results: 10,
        })
        .unwrap();
    assert!(matches!(
        search,
        DocumentResult::Search { matches, .. } if matches.len() == 1
    ));
    service
        .execute(DocumentRequest::Edit {
            path: "note.docx".into(),
            expected_sha256: sha256,
            edits: vec![DocumentEditOperation::Replace {
                block_id: "block-2".into(),
                content: "edited".into(),
            }],
        })
        .unwrap();
    service
        .execute(DocumentRequest::Convert {
            source: "note.docx".into(),
            path: "note.md".into(),
        })
        .unwrap();
    let markdown = fs::read_to_string(root.join("note.md")).unwrap();
    assert!(markdown.contains("# Title"));
    assert!(markdown.contains("edited"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn docx_edit_preserves_unmodified_ooxml_and_rejects_ambiguous_target() {
    let (root, service) = fixture();
    let original = rich_docx();
    fs::write(root.join("rich.docx"), &original).unwrap();
    let original_sha = sha256_hex(&original);
    service
        .execute(DocumentRequest::Edit {
            path: "rich.docx".into(),
            expected_sha256: original_sha,
            edits: vec![DocumentEditOperation::Replace {
                block_id: "block-1".into(),
                content: "new".into(),
            }],
        })
        .unwrap();
    let edited = fs::read(root.join("rich.docx")).unwrap();
    for part in [
        "[Content_Types].xml",
        "_rels/.rels",
        "word/_rels/document.xml.rels",
        "docProps/custom.xml",
    ] {
        assert_eq!(
            zip_entry(&edited, part),
            zip_entry(&original, part),
            "{part}"
        );
    }
    let document = String::from_utf8(zip_entry(&edited, "word/document.xml")).unwrap();
    assert!(document.contains("<w:t>new</w:t>"));
    assert!(document.contains("<w:rPr><w:b/></w:rPr>"));
    assert!(document.contains("<w:hyperlink r:id=\"rId7\">"));
    let archive = ZipArchive::new(Cursor::new(&edited)).unwrap();
    assert_eq!(archive.comment(), b"KEEP_ARCHIVE_COMMENT");

    let edited_sha = sha256_hex(&edited);
    assert_eq!(
        service
            .execute(DocumentRequest::Edit {
                path: "rich.docx".into(),
                expected_sha256: edited_sha,
                edits: vec![DocumentEditOperation::Replace {
                    block_id: "block-3".into(),
                    content: "ambiguous".into(),
                }],
            })
            .unwrap_err(),
        DocumentError::UnsupportedContent
    );
    assert_eq!(fs::read(root.join("rich.docx")).unwrap(), edited);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn pdf_is_read_only_searchable_and_convertible_to_text() {
    let (root, service) = fixture();
    fs::write(root.join("note.pdf"), simple_pdf("PDF_SEARCH_NEEDLE")).unwrap();
    let search = service
        .execute(DocumentRequest::Search {
            path: "note.pdf".into(),
            query: "PDF_SEARCH_NEEDLE".into(),
            case_sensitive: true,
            max_results: 10,
        })
        .unwrap();
    assert!(matches!(
        search,
        DocumentResult::Search { matches, .. } if matches.len() == 1
    ));
    service
        .execute(DocumentRequest::Convert {
            source: "note.pdf".into(),
            path: "note.txt".into(),
        })
        .unwrap();
    assert!(
        fs::read_to_string(root.join("note.txt"))
            .unwrap()
            .contains("PDF_SEARCH_NEEDLE")
    );
    let sha256 = service.filesystem.hash("note.pdf").unwrap().sha256;
    assert_eq!(
        service
            .execute(DocumentRequest::Edit {
                path: "note.pdf".into(),
                expected_sha256: sha256,
                edits: vec![DocumentEditOperation::Delete {
                    block_id: "block-1".into(),
                }],
            })
            .unwrap_err(),
        DocumentError::UnsupportedFormat
    );
    fs::remove_dir_all(root).unwrap();
}
