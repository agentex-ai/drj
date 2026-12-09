use crate::{content, net, slice};
use anyhow::{Result, ensure};
use lopdf::{Document, Error, LoadOptions};
use serde::{Deserialize, Serialize};
use std::io::Read;

const MAX_PAGES: usize = 128;
const MAX_TEXT: usize = 512 * 1024;
const MAX_DECOMPRESSED: usize = 2 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
pub(crate) struct PageSpan {
    page: u32,
    start_offset: usize,
    end_offset: usize,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Text {
    pub title: String,
    pub body: String,
    pub page_count: usize,
    pub pages: Vec<PageSpan>,
    pub missing_pages: Vec<u32>,
    pub truncated: bool,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) enum Failure {
    Invalid,
    Encrypted,
    NoText,
    Unavailable,
}

#[allow(clippy::items_after_test_module)]
#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{
        Object, Stream,
        content::{Content, Operation},
        dictionary,
    };
    use serde_json::json;

    #[test]
    fn extracts_pdf_pages_with_verifiable_offsets() -> Result<()> {
        let mut doc = Document::with_version("1.5");
        let tree = doc.new_object_id();
        let font = doc.add_object(
            dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" },
        );
        let resources = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => font } });
        let mut pages = Vec::new();
        let quote = "The second page contains this exact quote.";
        for text in ["The first page introduces the document.", quote, ""] {
            let operations = vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec![Object::Name(b"F1".into()), 12.into()]),
                Operation::new("Td", vec![40.into(), 300.into()]),
                Operation::new("Tj", vec![Object::string_literal(text)]),
                Operation::new("ET", vec![]),
            ];
            let stream = doc.add_object(Stream::new(
                dictionary! {},
                Content { operations }.encode()?,
            ));
            pages.push(Object::Reference(doc.add_object(dictionary! { "Type" => "Page", "Parent" => tree,
                "Contents" => stream, "Resources" => resources, "MediaBox" => vec![0.into(),0.into(),400.into(),400.into()] })));
        }
        doc.objects.insert(
            tree,
            dictionary! { "Type" => "Pages", "Count" => pages.len() as u32, "Kids" => pages }
                .into(),
        );
        let root = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
        doc.trailer.set("Root", root);
        doc.compress();
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes)?;
        let parsed = extract(&bytes).unwrap();
        assert_eq!(parsed.page_count, 3);
        assert_eq!(parsed.missing_pages, [3]);
        assert!(parsed.truncated);
        let start = parsed.body.find(quote).unwrap();
        let metadata =
            json!({"citation_url":"https://example.org/guide.pdf","pdf":{"pages":parsed.pages}});
        let location = crate::store::pdf_location(&metadata, start..start + quote.len()).unwrap();
        assert_eq!(
            location,
            json!({"page":2,"end_page":2,"url":"https://example.org/guide.pdf#page=2"})
        );
        assert!(matches!(
            extract(b"%PDF-1.5\npartial"),
            Err(Failure::Invalid)
        ));
        Ok(())
    }
}

impl Failure {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Invalid => "invalid_pdf",
            Self::Encrypted => "pdf_encrypted",
            Self::NoText => "pdf_no_text",
            Self::Unavailable => "pdf_extractor_unavailable",
        }
    }
}

pub(crate) async fn read(input: &[u8]) -> std::result::Result<Text, Failure> {
    let output = content::run_worker("--pdf-worker", input, 2 * 1024 * 1024)
        .await
        .map_err(|_| Failure::Unavailable)?;
    serde_json::from_slice(&output).map_err(|_| Failure::Unavailable)?
}

pub fn worker() -> Result<()> {
    let mut input = Vec::new();
    std::io::stdin()
        .take(net::MAX_DOWNLOAD as u64 + 1)
        .read_to_end(&mut input)?;
    ensure!(input.len() <= net::MAX_DOWNLOAD, "pdf_too_large");
    Ok(serde_json::to_writer(
        std::io::stdout().lock(),
        &extract(&input),
    )?)
}

fn extract(input: &[u8]) -> std::result::Result<Text, Failure> {
    if !input[..input.len().min(1024)]
        .windows(5)
        .any(|part| part == b"%PDF-")
    {
        return Err(Failure::Invalid);
    }
    let doc = Document::load_mem_with_options(
        input,
        LoadOptions::with_max_decompressed_size(MAX_DECOMPRESSED),
    )
    .map_err(|error| match error {
        Error::InvalidPassword | Error::Decryption(_) => Failure::Encrypted,
        _ => Failure::Invalid,
    })?;
    if doc.was_encrypted() || doc.trailer.has(b"Encrypt") {
        return Err(Failure::Encrypted);
    }
    let title = doc
        .get_dict_in_dict(&doc.trailer, b"Info")
        .and_then(|info| info.get(b"Title"))
        .and_then(lopdf::decode_text_string)
        .map_or_else(
            |_| String::new(),
            |title| slice(title.trim(), 0, 360).to_owned(),
        );
    let pages = doc.get_pages();
    let mut result = Text {
        title,
        body: String::new(),
        page_count: pages.len(),
        pages: Vec::new(),
        missing_pages: Vec::new(),
        truncated: pages.len() > MAX_PAGES,
    };
    for &page in pages.keys().take(MAX_PAGES) {
        let Ok(mut text) = doc.extract_text_with_limit(&[page], MAX_DECOMPRESSED) else {
            result.missing_pages.push(page);
            continue;
        };
        text.retain(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'));
        let text = text.trim();
        if text.is_empty() {
            result.missing_pages.push(page);
            continue;
        }
        // ponytail: bound extraction by page count and snapshot size. Page-by-page
        // reads can extend this for larger documents without enlarging evidence records.
        let separator = if result.body.is_empty() { "" } else { "\n\n" };
        let remaining = MAX_TEXT.saturating_sub(result.body.len() + separator.len());
        let chunk = slice(text, 0, remaining);
        if !chunk.is_empty() {
            result.body.push_str(separator);
            let start_offset = result.body.len();
            result.body.push_str(chunk);
            result.pages.push(PageSpan {
                page,
                start_offset,
                end_offset: result.body.len(),
            });
        }
        if chunk.len() < text.len() {
            result.truncated = true;
            break;
        }
    }
    if result.body.is_empty() {
        return Err(Failure::NoText);
    }
    result.truncated |= !result.missing_pages.is_empty();
    Ok(result)
}
