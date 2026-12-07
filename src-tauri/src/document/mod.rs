use std::path::Path;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::filesystem::service::{FilesystemError, FilesystemService};
use crate::workspace::path_authority::WorkspaceResolver;

mod codec;
mod docx_edit;

use codec::{parse, parse_textual, render};
use docx_edit::edit_docx_package;
const MAX_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;
const MAX_INSPECT_BYTES: usize = 1024 * 1024;
const MAX_SEARCH_RESULTS: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentFormat {
    Text,
    Markdown,
    Docx,
    Pdf,
}

impl DocumentFormat {
    pub fn from_path(path: &str) -> Result<Self, DocumentError> {
        let extension = Path::new(path)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        if extension.eq_ignore_ascii_case("txt") {
            Ok(Self::Text)
        } else if extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
        {
            Ok(Self::Markdown)
        } else if extension.eq_ignore_ascii_case("docx") {
            Ok(Self::Docx)
        } else if extension.eq_ignore_ascii_case("pdf") {
            Ok(Self::Pdf)
        } else {
            Err(DocumentError::UnsupportedFormat)
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Markdown => "markdown",
            Self::Docx => "docx",
            Self::Pdf => "pdf",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentBlockKind {
    Paragraph,
    Heading,
    ListItem,
    Blank,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentBlock {
    pub id: String,
    pub kind: DocumentBlockKind,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentIr {
    pub format: DocumentFormat,
    pub blocks: Vec<DocumentBlock>,
    editable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentEditOperation {
    Replace { block_id: String, content: String },
    InsertBefore { block_id: String, content: String },
    InsertAfter { block_id: String, content: String },
    Delete { block_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentRequest {
    Inspect {
        path: String,
        start_block: usize,
        max_blocks: usize,
        max_bytes: usize,
    },
    Search {
        path: String,
        query: String,
        case_sensitive: bool,
        max_results: usize,
    },
    Create {
        path: String,
        content: String,
        source_format: DocumentFormat,
    },
    Edit {
        path: String,
        expected_sha256: String,
        edits: Vec<DocumentEditOperation>,
    },
    Convert {
        source: String,
        path: String,
    },
    Rebuild {
        path: String,
        content: String,
        source_format: DocumentFormat,
        expected_sha256: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentMatch {
    pub block_id: String,
    pub block_index: usize,
    pub excerpt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DocumentResult {
    Inspect {
        path: String,
        format: DocumentFormat,
        sha256: String,
        total_bytes: usize,
        start_block: usize,
        end_block: Option<usize>,
        total_blocks: usize,
        blocks: Vec<DocumentBlock>,
        text: String,
        truncated: bool,
    },
    Search {
        path: String,
        format: DocumentFormat,
        sha256: String,
        matches: Vec<DocumentMatch>,
        total_blocks: usize,
        truncated: bool,
    },
    Create {
        path: String,
        format: DocumentFormat,
        sha256: String,
        bytes: usize,
    },
    Edit {
        path: String,
        format: DocumentFormat,
        sha256: String,
        applied_edits: usize,
    },
    Convert {
        source: String,
        path: String,
        source_format: DocumentFormat,
        format: DocumentFormat,
        source_sha256: String,
        sha256: String,
        bytes: usize,
    },
    Rebuild {
        path: String,
        format: DocumentFormat,
        sha256: String,
        bytes: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentError {
    InvalidArgument,
    NotFound,
    OutsideAuthority,
    FileChanged,
    LimitExceeded,
    UnsupportedFormat,
    UnsupportedContent,
    CorruptDocument,
    Io,
}

#[derive(Debug, Clone)]
pub struct DocumentService {
    filesystem: FilesystemService,
}

impl DocumentService {
    pub fn with_authority(authority: WorkspaceResolver) -> Result<Self, DocumentError> {
        Ok(Self {
            filesystem: FilesystemService::from_authority(authority)
                .map_err(map_filesystem_error)?,
        })
    }

    pub fn execute(&self, request: DocumentRequest) -> Result<DocumentResult, DocumentError> {
        match request {
            DocumentRequest::Inspect {
                path,
                start_block,
                max_blocks,
                max_bytes,
            } => self.inspect(&path, start_block, max_blocks, max_bytes),
            DocumentRequest::Search {
                path,
                query,
                case_sensitive,
                max_results,
            } => self.search(&path, &query, case_sensitive, max_results),
            DocumentRequest::Create {
                path,
                content,
                source_format,
            } => self.create(&path, &content, source_format),
            DocumentRequest::Edit {
                path,
                expected_sha256,
                edits,
            } => self.edit(&path, &expected_sha256, edits),
            DocumentRequest::Convert { source, path } => self.convert(&source, &path),
            DocumentRequest::Rebuild {
                path,
                content,
                source_format,
                expected_sha256,
            } => self.rebuild(&path, &content, source_format, &expected_sha256),
        }
    }

    fn inspect(
        &self,
        path: &str,
        start_block: usize,
        max_blocks: usize,
        max_bytes: usize,
    ) -> Result<DocumentResult, DocumentError> {
        if start_block == 0
            || max_blocks == 0
            || max_blocks > 10_000
            || max_bytes == 0
            || max_bytes > MAX_INSPECT_BYTES
        {
            return Err(DocumentError::InvalidArgument);
        }
        let (bytes, sha256, ir) = self.load(path)?;
        let total_blocks = ir.blocks.len();
        if total_blocks > 0 && start_block > total_blocks {
            return Err(DocumentError::InvalidArgument);
        }
        let start_index = start_block.saturating_sub(1).min(total_blocks);
        let mut blocks = Vec::new();
        let mut returned_bytes = 0usize;
        let mut limit_hit = false;
        for block in ir.blocks.iter().skip(start_index).take(max_blocks) {
            let additional = block.text.len();
            if returned_bytes.saturating_add(additional) > max_bytes {
                limit_hit = true;
                break;
            }
            returned_bytes = returned_bytes.saturating_add(additional);
            blocks.push(block.clone());
        }
        let end_block = (!blocks.is_empty()).then_some(start_index + blocks.len());
        let more_by_count = start_index.saturating_add(blocks.len()) < total_blocks;
        let text = blocks
            .iter()
            .map(|block| block.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        Ok(DocumentResult::Inspect {
            path: self.display_path(path)?,
            format: ir.format,
            sha256,
            total_bytes: bytes.len(),
            start_block,
            end_block,
            total_blocks,
            blocks,
            text,
            truncated: limit_hit || more_by_count,
        })
    }

    fn search(
        &self,
        path: &str,
        query: &str,
        case_sensitive: bool,
        max_results: usize,
    ) -> Result<DocumentResult, DocumentError> {
        if query.is_empty() || max_results == 0 || max_results > MAX_SEARCH_RESULTS {
            return Err(DocumentError::InvalidArgument);
        }
        let (_, sha256, ir) = self.load(path)?;
        let needle = if case_sensitive {
            query.to_string()
        } else {
            query.to_lowercase()
        };
        let mut matches = Vec::new();
        let mut truncated = false;
        for (index, block) in ir.blocks.iter().enumerate() {
            let candidate = if case_sensitive {
                block.text.clone()
            } else {
                block.text.to_lowercase()
            };
            if candidate.contains(&needle) {
                if matches.len() == max_results {
                    truncated = true;
                    break;
                }
                matches.push(DocumentMatch {
                    block_id: block.id.clone(),
                    block_index: index + 1,
                    excerpt: block.text.clone(),
                });
            }
        }
        Ok(DocumentResult::Search {
            path: self.display_path(path)?,
            format: ir.format,
            sha256,
            matches,
            total_blocks: ir.blocks.len(),
            truncated,
        })
    }

    fn create(
        &self,
        path: &str,
        content: &str,
        source_format: DocumentFormat,
    ) -> Result<DocumentResult, DocumentError> {
        require_text_source(source_format)?;
        let format = DocumentFormat::from_path(path)?;
        if format == DocumentFormat::Pdf {
            return Err(DocumentError::UnsupportedFormat);
        }
        let ir = parse_textual(content, source_format);
        let bytes = render(&ir, format)?;
        self.filesystem
            .create_file_for_edit(path, &bytes)
            .map_err(map_filesystem_error)?;
        Ok(DocumentResult::Create {
            path: self.display_path(path)?,
            format,
            sha256: sha256_hex(&bytes),
            bytes: bytes.len(),
        })
    }

    fn edit(
        &self,
        path: &str,
        expected_sha256: &str,
        edits: Vec<DocumentEditOperation>,
    ) -> Result<DocumentResult, DocumentError> {
        if edits.is_empty() || !valid_sha256(expected_sha256) {
            return Err(DocumentError::InvalidArgument);
        }
        let (bytes, sha256, mut ir) = self.load(path)?;
        if !sha256.eq_ignore_ascii_case(expected_sha256) {
            return Err(DocumentError::FileChanged);
        }
        if ir.format == DocumentFormat::Docx {
            let edit_count = edits.len();
            let updated = edit_docx_package(&bytes, &ir, edits)?;
            self.filesystem
                .replace_file_if_sha256(path, expected_sha256, &updated)
                .map_err(map_filesystem_error)?;
            return Ok(DocumentResult::Edit {
                path: self.display_path(path)?,
                format: DocumentFormat::Docx,
                sha256: sha256_hex(&updated),
                applied_edits: edit_count,
            });
        }
        if !ir.editable {
            return Err(if ir.format == DocumentFormat::Pdf {
                DocumentError::UnsupportedFormat
            } else {
                DocumentError::UnsupportedContent
            });
        }
        let edit_count = edits.len();
        for edit in edits {
            apply_edit(&mut ir, edit)?;
        }
        renumber_blocks(&mut ir.blocks);
        let updated = render(&ir, ir.format)?;
        self.filesystem
            .replace_file_if_sha256(path, expected_sha256, &updated)
            .map_err(map_filesystem_error)?;
        Ok(DocumentResult::Edit {
            path: self.display_path(path)?,
            format: ir.format,
            sha256: sha256_hex(&updated),
            applied_edits: edit_count,
        })
    }

    fn convert(&self, source: &str, path: &str) -> Result<DocumentResult, DocumentError> {
        let (_, source_sha256, ir) = self.load(source)?;
        let format = DocumentFormat::from_path(path)?;
        if format == DocumentFormat::Pdf {
            return Err(DocumentError::UnsupportedFormat);
        }
        let bytes = render(&ir, format)?;
        self.filesystem
            .create_file_for_edit(path, &bytes)
            .map_err(map_filesystem_error)?;
        Ok(DocumentResult::Convert {
            source: self.display_path(source)?,
            path: self.display_path(path)?,
            source_format: ir.format,
            format,
            source_sha256,
            sha256: sha256_hex(&bytes),
            bytes: bytes.len(),
        })
    }

    fn rebuild(
        &self,
        path: &str,
        content: &str,
        source_format: DocumentFormat,
        expected_sha256: &str,
    ) -> Result<DocumentResult, DocumentError> {
        require_text_source(source_format)?;
        if !valid_sha256(expected_sha256) {
            return Err(DocumentError::InvalidArgument);
        }
        let format = DocumentFormat::from_path(path)?;
        if format == DocumentFormat::Pdf {
            return Err(DocumentError::UnsupportedFormat);
        }
        let ir = parse_textual(content, source_format);
        let bytes = render(&ir, format)?;
        self.filesystem
            .replace_file_if_sha256(path, expected_sha256, &bytes)
            .map_err(map_filesystem_error)?;
        Ok(DocumentResult::Rebuild {
            path: self.display_path(path)?,
            format,
            sha256: sha256_hex(&bytes),
            bytes: bytes.len(),
        })
    }

    fn load(&self, path: &str) -> Result<(Vec<u8>, String, DocumentIr), DocumentError> {
        let format = DocumentFormat::from_path(path)?;
        let bytes = self
            .filesystem
            .read_bytes_bounded(path, MAX_DOCUMENT_BYTES)
            .map_err(map_filesystem_error)?;
        let sha256 = sha256_hex(&bytes);
        let ir = parse(&bytes, format)?;
        Ok((bytes, sha256, ir))
    }

    fn display_path(&self, path: &str) -> Result<String, DocumentError> {
        self.filesystem
            .hash(path)
            .map(|value| value.path)
            .map_err(map_filesystem_error)
    }
}

fn require_text_source(format: DocumentFormat) -> Result<(), DocumentError> {
    if matches!(format, DocumentFormat::Text | DocumentFormat::Markdown) {
        Ok(())
    } else {
        Err(DocumentError::InvalidArgument)
    }
}

fn apply_edit(ir: &mut DocumentIr, edit: DocumentEditOperation) -> Result<(), DocumentError> {
    let (block_id, action) = match edit {
        DocumentEditOperation::Replace { block_id, content } => (block_id, (0u8, Some(content))),
        DocumentEditOperation::InsertBefore { block_id, content } => {
            (block_id, (1u8, Some(content)))
        }
        DocumentEditOperation::InsertAfter { block_id, content } => {
            (block_id, (2u8, Some(content)))
        }
        DocumentEditOperation::Delete { block_id } => (block_id, (3u8, None)),
    };
    if action
        .1
        .as_deref()
        .is_some_and(|value| value.contains(['\r', '\n']))
    {
        return Err(DocumentError::InvalidArgument);
    }
    let index = ir
        .blocks
        .iter()
        .position(|block| block.id == block_id)
        .ok_or(DocumentError::InvalidArgument)?;
    match action {
        (0, Some(content)) => ir.blocks[index].text = content,
        (1, Some(content)) => ir.blocks.insert(index, new_paragraph(content)),
        (2, Some(content)) => ir.blocks.insert(index + 1, new_paragraph(content)),
        (3, None) => {
            ir.blocks.remove(index);
        }
        _ => return Err(DocumentError::InvalidArgument),
    }
    Ok(())
}

fn new_paragraph(text: String) -> DocumentBlock {
    DocumentBlock {
        id: String::new(),
        kind: if text.is_empty() {
            DocumentBlockKind::Blank
        } else {
            DocumentBlockKind::Paragraph
        },
        text,
        level: None,
    }
}

fn renumber_blocks(blocks: &mut [DocumentBlock]) {
    for (index, block) in blocks.iter_mut().enumerate() {
        block.id = format!("block-{}", index + 1);
    }
}

fn normalize_newlines(value: &str) -> String {
    value.replace("\r\n", "\n").replace('\r', "\n")
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn map_filesystem_error(error: FilesystemError) -> DocumentError {
    match error {
        FilesystemError::InvalidArgument => DocumentError::InvalidArgument,
        FilesystemError::NotFound => DocumentError::NotFound,
        FilesystemError::OutsideAuthority => DocumentError::OutsideAuthority,
        FilesystemError::AlreadyExists => DocumentError::FileChanged,
        FilesystemError::FileChanged => DocumentError::FileChanged,
        FilesystemError::LimitExceeded => DocumentError::LimitExceeded,
        FilesystemError::Unsupported => DocumentError::UnsupportedContent,
        FilesystemError::Cancelled | FilesystemError::Io => DocumentError::Io,
    }
}

#[cfg(test)]
mod tests;
