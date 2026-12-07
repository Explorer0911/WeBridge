use std::io::{Cursor, Read, Write};

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use quick_xml::Reader;
use quick_xml::events::Event as XmlEvent;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::{
    DocumentBlock, DocumentBlockKind, DocumentError, DocumentFormat, DocumentIr,
    MAX_DOCUMENT_BYTES, new_paragraph, normalize_newlines, renumber_blocks, xml_escape,
};
pub(super) fn parse(bytes: &[u8], format: DocumentFormat) -> Result<DocumentIr, DocumentError> {
    match format {
        DocumentFormat::Text | DocumentFormat::Markdown => {
            let text = std::str::from_utf8(bytes).map_err(|_| DocumentError::UnsupportedContent)?;
            Ok(parse_textual(text, format))
        }
        DocumentFormat::Docx => parse_docx(bytes),
        DocumentFormat::Pdf => parse_pdf(bytes),
    }
}

pub(super) fn parse_textual(content: &str, format: DocumentFormat) -> DocumentIr {
    let normalized = normalize_newlines(content);
    let mut blocks = if format == DocumentFormat::Markdown {
        markdown_blocks(&normalized)
    } else {
        text_line_blocks(&normalized)
    };
    renumber_blocks(&mut blocks);
    DocumentIr {
        format,
        blocks,
        editable: true,
    }
}

fn text_line_blocks(content: &str) -> Vec<DocumentBlock> {
    if content.is_empty() {
        return Vec::new();
    }
    content
        .split('\n')
        .map(|line| {
            let kind = if line.is_empty() {
                DocumentBlockKind::Blank
            } else {
                DocumentBlockKind::Paragraph
            };
            DocumentBlock {
                id: String::new(),
                kind,
                text: line.to_string(),
                level: None,
            }
        })
        .collect()
}

fn markdown_blocks(content: &str) -> Vec<DocumentBlock> {
    let mut blocks = Vec::new();
    let mut active = None::<DocumentBlock>;
    for event in Parser::new_ext(content, Options::all()) {
        match event {
            Event::Start(Tag::Heading { level, .. }) if active.is_none() => {
                active = Some(DocumentBlock {
                    id: String::new(),
                    kind: DocumentBlockKind::Heading,
                    text: String::new(),
                    level: Some(heading_level(level)),
                });
            }
            Event::Start(Tag::Item) if active.is_none() => {
                active = Some(DocumentBlock {
                    id: String::new(),
                    kind: DocumentBlockKind::ListItem,
                    text: String::new(),
                    level: None,
                });
            }
            Event::Start(Tag::Paragraph) if active.is_none() => {
                active = Some(new_paragraph(String::new()));
            }
            Event::Text(text) | Event::Code(text) => {
                if let Some(block) = active.as_mut() {
                    block.text.push_str(&text);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some(block) = active.as_mut() {
                    block.text.push('\n');
                }
            }
            Event::End(TagEnd::Heading(_)) => finish_markdown_block(&mut active, &mut blocks),
            Event::End(TagEnd::Paragraph)
                if active
                    .as_ref()
                    .is_some_and(|block| block.kind == DocumentBlockKind::Paragraph) =>
            {
                finish_markdown_block(&mut active, &mut blocks);
            }
            Event::End(TagEnd::Item)
                if active
                    .as_ref()
                    .is_some_and(|block| block.kind == DocumentBlockKind::ListItem) =>
            {
                finish_markdown_block(&mut active, &mut blocks);
            }
            _ => {}
        }
    }
    finish_markdown_block(&mut active, &mut blocks);
    blocks
}

fn finish_markdown_block(active: &mut Option<DocumentBlock>, blocks: &mut Vec<DocumentBlock>) {
    if let Some(block) = active.take() {
        blocks.push(block);
    }
}

const fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn parse_pdf(bytes: &[u8]) -> Result<DocumentIr, DocumentError> {
    let text =
        pdf_extract::extract_text_from_mem(bytes).map_err(|_| DocumentError::CorruptDocument)?;
    if text.len() > MAX_DOCUMENT_BYTES {
        return Err(DocumentError::LimitExceeded);
    }
    let mut ir = parse_textual(&text, DocumentFormat::Text);
    ir.format = DocumentFormat::Pdf;
    ir.editable = false;
    Ok(ir)
}

fn parse_docx(bytes: &[u8]) -> Result<DocumentIr, DocumentError> {
    let cursor = Cursor::new(bytes);
    let mut archive = ZipArchive::new(cursor).map_err(|_| DocumentError::CorruptDocument)?;
    if archive.len() > 10_000 {
        return Err(DocumentError::LimitExceeded);
    }
    let mut editable = true;
    for index in 0..archive.len() {
        let name = archive
            .by_index(index)
            .map_err(|_| DocumentError::CorruptDocument)?
            .name()
            .to_ascii_lowercase();
        if name.starts_with("word/media/")
            || name.starts_with("word/header")
            || name.starts_with("word/footer")
            || name == "word/footnotes.xml"
            || name == "word/endnotes.xml"
            || name == "word/comments.xml"
        {
            editable = false;
        }
    }
    let mut xml = String::new();
    let mut document_xml = archive
        .by_name("word/document.xml")
        .map_err(|_| DocumentError::CorruptDocument)?;
    if document_xml.size() > MAX_DOCUMENT_BYTES as u64 {
        return Err(DocumentError::LimitExceeded);
    }
    document_xml
        .read_to_string(&mut xml)
        .map_err(|_| DocumentError::CorruptDocument)?;
    if xml.contains("<w:tbl") || xml.contains("<w:drawing") || xml.contains("<w:object") {
        editable = false;
    }

    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(false);
    let mut blocks = Vec::new();
    let mut paragraph = None::<String>;
    let mut kind = DocumentBlockKind::Paragraph;
    let mut level = None;
    let mut in_text = false;
    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(event)) => match event.local_name().as_ref() {
                b"p" => {
                    paragraph = Some(String::new());
                    kind = DocumentBlockKind::Paragraph;
                    level = None;
                }
                b"t" => in_text = true,
                b"pStyle" => {
                    for attribute in event.attributes().flatten() {
                        if attribute.key.local_name().as_ref() == b"val" {
                            let value = String::from_utf8_lossy(attribute.value.as_ref());
                            if let Some(number) = value.strip_prefix("Heading") {
                                kind = DocumentBlockKind::Heading;
                                level = number
                                    .parse::<u8>()
                                    .ok()
                                    .filter(|value| (1..=6).contains(value));
                            } else if value == "ListParagraph" {
                                kind = DocumentBlockKind::ListItem;
                            }
                        }
                    }
                }
                b"tab" => {
                    if let Some(value) = paragraph.as_mut() {
                        value.push('\t');
                    }
                }
                b"br" => {
                    if let Some(value) = paragraph.as_mut() {
                        value.push('\n');
                    }
                }
                _ => {}
            },
            Ok(XmlEvent::Empty(event)) => match event.local_name().as_ref() {
                b"pStyle" => {
                    for attribute in event.attributes().flatten() {
                        if attribute.key.local_name().as_ref() == b"val" {
                            let value = String::from_utf8_lossy(attribute.value.as_ref());
                            if let Some(number) = value.strip_prefix("Heading") {
                                kind = DocumentBlockKind::Heading;
                                level = number
                                    .parse::<u8>()
                                    .ok()
                                    .filter(|value| (1..=6).contains(value));
                            } else if value == "ListParagraph" {
                                kind = DocumentBlockKind::ListItem;
                            }
                        }
                    }
                }
                b"tab" => {
                    if let Some(value) = paragraph.as_mut() {
                        value.push('\t');
                    }
                }
                b"br" => {
                    if let Some(value) = paragraph.as_mut() {
                        value.push('\n');
                    }
                }
                _ => {}
            },
            Ok(XmlEvent::Text(event)) if in_text => {
                let value = event.decode().map_err(|_| DocumentError::CorruptDocument)?;
                if let Some(paragraph) = paragraph.as_mut() {
                    paragraph.push_str(&value);
                }
            }
            Ok(XmlEvent::End(event)) => match event.local_name().as_ref() {
                b"t" => in_text = false,
                b"p" => {
                    let text = paragraph.take().unwrap_or_default();
                    blocks.push(DocumentBlock {
                        id: String::new(),
                        kind: if text.is_empty() {
                            DocumentBlockKind::Blank
                        } else {
                            kind
                        },
                        text,
                        level,
                    });
                }
                _ => {}
            },
            Ok(XmlEvent::Eof) => break,
            Err(_) => return Err(DocumentError::CorruptDocument),
            _ => {}
        }
    }
    renumber_blocks(&mut blocks);
    Ok(DocumentIr {
        format: DocumentFormat::Docx,
        blocks,
        editable,
    })
}

pub(super) fn render(ir: &DocumentIr, target: DocumentFormat) -> Result<Vec<u8>, DocumentError> {
    match target {
        DocumentFormat::Text => Ok(render_text(ir).into_bytes()),
        DocumentFormat::Markdown => Ok(render_markdown(ir).into_bytes()),
        DocumentFormat::Docx => render_docx(ir),
        DocumentFormat::Pdf => Err(DocumentError::UnsupportedFormat),
    }
}

fn render_text(ir: &DocumentIr) -> String {
    ir.blocks
        .iter()
        .map(|block| block.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_markdown(ir: &DocumentIr) -> String {
    ir.blocks
        .iter()
        .map(|block| match block.kind {
            DocumentBlockKind::Heading => {
                format!(
                    "{} {}",
                    "#".repeat(block.level.unwrap_or(1) as usize),
                    block.text
                )
            }
            DocumentBlockKind::ListItem => format!("- {}", block.text),
            DocumentBlockKind::Paragraph | DocumentBlockKind::Blank => block.text.clone(),
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(super) fn render_docx(ir: &DocumentIr) -> Result<Vec<u8>, DocumentError> {
    let mut document = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#,
    );
    for block in &ir.blocks {
        document.push_str("<w:p>");
        match block.kind {
            DocumentBlockKind::Heading => document.push_str(&format!(
                "<w:pPr><w:pStyle w:val=\"Heading{}\"/></w:pPr>",
                block.level.unwrap_or(1)
            )),
            DocumentBlockKind::ListItem => {
                document.push_str("<w:pPr><w:pStyle w:val=\"ListParagraph\"/><w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"1\"/></w:numPr></w:pPr>")
            }
            DocumentBlockKind::Paragraph | DocumentBlockKind::Blank => {}
        }
        document.push_str("<w:r><w:t xml:space=\"preserve\">");
        document.push_str(&xml_escape(&block.text));
        document.push_str("</w:t></w:r></w:p>");
    }
    document.push_str("<w:sectPr/></w:body></w:document>");

    let cursor = Cursor::new(Vec::new());
    let mut writer = ZipWriter::new(cursor);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, content) in [
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        ),
        (
            "word/_rels/document.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/></Relationships>"#,
        ),
        (
            "word/styles.xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:pPr><w:outlineLvl w:val="0"/></w:pPr></w:style><w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/><w:pPr><w:outlineLvl w:val="1"/></w:pPr></w:style><w:style w:type="paragraph" w:styleId="Heading3"><w:name w:val="heading 3"/><w:pPr><w:outlineLvl w:val="2"/></w:pPr></w:style><w:style w:type="paragraph" w:styleId="Heading4"><w:name w:val="heading 4"/><w:pPr><w:outlineLvl w:val="3"/></w:pPr></w:style><w:style w:type="paragraph" w:styleId="Heading5"><w:name w:val="heading 5"/><w:pPr><w:outlineLvl w:val="4"/></w:pPr></w:style><w:style w:type="paragraph" w:styleId="Heading6"><w:name w:val="heading 6"/><w:pPr><w:outlineLvl w:val="5"/></w:pPr></w:style><w:style w:type="paragraph" w:styleId="ListParagraph"><w:name w:val="List Paragraph"/></w:style></w:styles>"#,
        ),
        (
            "word/numbering.xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#,
        ),
        ("word/document.xml", document.as_str()),
    ] {
        writer
            .start_file(name, options)
            .map_err(|_| DocumentError::Io)?;
        writer
            .write_all(content.as_bytes())
            .map_err(|_| DocumentError::Io)?;
    }
    writer
        .finish()
        .map(|cursor| cursor.into_inner())
        .map_err(|_| DocumentError::Io)
}
