//! Jupyter notebooks (`.ipynb`) read by cells and edited without rewriting the
//! JSON around the change.
//!
//! A notebook is JSON: the code of each cell is a list of quoted lines and the
//! outputs — images in base64 included — travel inside. Reading one whole puts
//! every output in the context, and editing one with `edit_file` breaks the
//! JSON as soon as a quote or a line break is off. So a `.ipynb` is read cell by
//! cell, with its outputs, and it is edited by [`notebook_edit`], which splices
//! the bytes it has to and leaves every other byte where it was: git shows the
//! cell that changed, not the whole file.
//!
//! The identifier a cell answers to is the `id` of nbformat 4.5 when the
//! notebook has one, and its position (`cell-3`) when it does not (4.4 and
//! older).

use anyhow::Context;
use base64::Engine as _;
use serde_json::Value;
use std::path::Path;

/// Most characters one output may carry into a reading. An output is a screen
/// of text (a print loop, a traceback, a dataframe), and a notebook that
/// trained a model carries thousands of lines of it: the first screen is what
/// tells the model what happened.
const MAX_OUTPUT_CHARS: usize = 2_000;

/// Most images attached from one reading. The request itself caps the images it
/// carries; past that the model gets the size and the note, and asks for the
/// cell again if it needs to look.
const MAX_ATTACHED_IMAGES: usize = 8;

/// The notebooks this build reads and edits: nbformat 4, any minor. Older
/// formats (3 and below) keep worksheets, not a `cells` array.
const SUPPORTED_MAJOR: u64 = 4;

/// Whether this path is a Jupyter notebook, which `read_file` reads by cells
/// and `edit_file` refuses.
pub fn is_notebook_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("ipynb"))
}

// ============================================================================
// The JSON, with the byte span of every part of it
// ============================================================================

/// A byte range of the notebook's text.
///
/// Everything this module writes is a splice at one of these, so the bytes
/// outside the spans — the other cells, their outputs, the metadata, the
/// indentation, the order of the keys — are the same bytes afterwards and git
/// shows the cell that changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    start: usize,
    end: usize,
}

impl Span {
    fn text<'a>(&self, text: &'a str) -> &'a str {
        &text[self.start..self.end]
    }

    /// An insertion point: a span with no width.
    fn at(offset: usize) -> Self {
        Self {
            start: offset,
            end: offset,
        }
    }
}

/// One member of a JSON object, in the order the file has it.
struct Member {
    key: String,
    value: Span,
}

/// A scanner over valid JSON that records where each value is.
///
/// `serde_json` answers what the document means; this answers where it is. The
/// document is parsed with `serde_json` first, so a scan runs only over text
/// that is already known to be valid JSON, and every error here is a bug.
struct Scanner<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn at(text: &'a str, pos: usize) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            pos,
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.bytes.get(self.pos), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn expects(&mut self, byte: u8) -> Result<(), String> {
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!(
                "expected `{}` at byte {} of the notebook",
                byte as char, self.pos
            ))
        }
    }

    /// The span of the next value, whatever it is.
    fn value(&mut self) -> Result<Span, String> {
        self.skip_ws();
        let start = self.pos;
        match self.bytes.get(self.pos).copied() {
            Some(b'{') => {
                self.object()?;
            }
            Some(b'[') => {
                self.array()?;
            }
            Some(b'"') => {
                self.string()?;
            }
            Some(b't') => self.literal("true")?,
            Some(b'f') => self.literal("false")?,
            Some(b'n') => self.literal("null")?,
            Some(b'-' | b'0'..=b'9') => self.number()?,
            other => {
                return Err(format!(
                    "unexpected {} at byte {start} of the notebook",
                    other.map_or_else(|| "end of file".to_string(), |b| format!("`{}`", b as char))
                ))
            }
        }
        Ok(Span {
            start,
            end: self.pos,
        })
    }

    fn object(&mut self) -> Result<(), String> {
        self.expects(b'{')?;
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(());
        }
        loop {
            self.skip_ws();
            self.string()?;
            self.expects(b':')?;
            self.value()?;
            self.skip_ws();
            match self.bytes.get(self.pos).copied() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(());
                }
                other => {
                    return Err(format!(
                        "expected `,` or `}}` at byte {} of the notebook, found {:?}",
                        self.pos, other
                    ))
                }
            }
        }
    }

    fn array(&mut self) -> Result<(), String> {
        self.expects(b'[')?;
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(());
        }
        loop {
            self.value()?;
            self.skip_ws();
            match self.bytes.get(self.pos).copied() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(());
                }
                other => {
                    return Err(format!(
                        "expected `,` or `]` at byte {} of the notebook, found {:?}",
                        self.pos, other
                    ))
                }
            }
        }
    }

    fn string(&mut self) -> Result<(), String> {
        self.expects(b'"')?;
        while let Some(byte) = self.bytes.get(self.pos).copied() {
            match byte {
                b'"' => {
                    self.pos += 1;
                    return Ok(());
                }
                b'\\' => {
                    self.pos += 2;
                }
                _ => self.pos += 1,
            }
        }
        Err("a string in the notebook has no closing quote".to_string())
    }

    fn literal(&mut self, word: &str) -> Result<(), String> {
        if self.text[self.pos..].starts_with(word) {
            self.pos += word.len();
            Ok(())
        } else {
            Err(format!("`{word}` expected at byte {} of the notebook", self.pos))
        }
    }

    fn number(&mut self) -> Result<(), String> {
        while matches!(
            self.bytes.get(self.pos),
            Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
        ) {
            self.pos += 1;
        }
        Ok(())
    }
}

/// The members of the object that starts at `span.start`, in document order.
fn object_members(text: &str, span: Span) -> Result<Vec<Member>, String> {
    let mut scanner = Scanner::at(text, span.start);
    scanner.expects(b'{')?;
    let mut members = Vec::new();
    scanner.skip_ws();
    if text.as_bytes().get(scanner.pos) == Some(&b'}') {
        return Ok(members);
    }
    loop {
        scanner.skip_ws();
        let key_start = scanner.pos;
        scanner.string()?;
        let key_text = &text[key_start..scanner.pos];
        let key: String = serde_json::from_str(key_text)
            .map_err(|error| format!("a key of the notebook does not decode: {error}"))?;
        scanner.expects(b':')?;
        let value = scanner.value()?;
        members.push(Member { key, value });
        scanner.skip_ws();
        match text.as_bytes().get(scanner.pos).copied() {
            Some(b',') => scanner.pos += 1,
            Some(b'}') => return Ok(members),
            _ => return Err("a member of the notebook ends in the wrong byte".to_string()),
        }
    }
}

/// The elements of the array that starts at `span.start`, in document order.
fn array_elements(text: &str, span: Span) -> Result<Vec<Span>, String> {
    let mut scanner = Scanner::at(text, span.start);
    scanner.expects(b'[')?;
    let mut elements = Vec::new();
    scanner.skip_ws();
    if text.as_bytes().get(scanner.pos) == Some(&b']') {
        return Ok(elements);
    }
    loop {
        elements.push(scanner.value()?);
        scanner.skip_ws();
        match text.as_bytes().get(scanner.pos).copied() {
            Some(b',') => scanner.pos += 1,
            Some(b']') => return Ok(elements),
            _ => return Err("an element of the notebook ends in the wrong byte".to_string()),
        }
    }
}

/// The whitespace that opens the line `offset` stands on.
fn line_indent<'a>(text: &'a str, offset: usize) -> &'a str {
    let start = text[..offset.min(text.len())]
        .rfind('\n')
        .map_or(0, |index| index + 1);
    let line = &text[start..];
    let end = line
        .find(|c: char| c != ' ' && c != '\t')
        .unwrap_or(line.len());
    &line[..end]
}

// ============================================================================
// The notebook
// ============================================================================

/// One `.ipynb` as the person's disk has it: the text, what it means, and where
/// every cell is in it.
struct Notebook {
    text: String,
    value: Value,
    /// The byte span of every cell object, in order.
    cells: Vec<Span>,
    /// The byte span of the `cells` array.
    cells_span: Span,
    /// One level of indentation, as the file spells it.
    indent: String,
    newline: String,
    major: u64,
    minor: u64,
}

impl Notebook {
    /// Parse a notebook. Every reason a file is not one of these is a sentence
    /// the model (or the person) can act on.
    fn parse(text: String) -> Result<Self, String> {
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| format!("it is not valid JSON ({error})"))?;
        if !value.is_object() {
            return Err("its top level is not a JSON object".to_string());
        }
        let major = value
            .get("nbformat")
            .and_then(Value::as_u64)
            .ok_or_else(|| "it has no `nbformat` field".to_string())?;
        let minor = value
            .get("nbformat_minor")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cells = value
            .get("cells")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                format!("it has no `cells` array (nbformat {major}; this build reads nbformat {SUPPORTED_MAJOR})")
            })?
            .clone();
        if cells.iter().any(|cell| !cell.is_object()) {
            return Err("one of its cells is not a JSON object".to_string());
        }

        let root = Scanner::at(&text, 0).value()?;
        let members = object_members(&text, root)?;
        let cells_span = members
            .iter()
            .find(|member| member.key == "cells")
            .map(|member| member.value)
            .ok_or_else(|| "it has no `cells` array".to_string())?;
        let cell_spans = array_elements(&text, cells_span)?;
        if cell_spans.len() != cells.len() {
            return Err("its `cells` array could not be followed".to_string());
        }

        // A notebook written on one line (a generator, a hand-made sample) is
        // written back on one line: the edit does not reformat the file it was
        // asked to change.
        let compact = !text.contains('\n');
        let indent = if compact {
            String::new()
        } else {
            members
                .first()
                .map(|member| line_indent(&text, member.value.start))
                .filter(|indent| (1..=8).contains(&indent.len()))
                .map(str::to_string)
                .unwrap_or_else(|| " ".to_string())
        };
        let newline = if compact {
            String::new()
        } else if text.contains("\r\n") {
            "\r\n".to_string()
        } else {
            "\n".to_string()
        };

        Ok(Self {
            text,
            value,
            cells: cell_spans,
            cells_span,
            indent,
            newline,
            major,
            minor,
        })
    }

    fn cell_values(&self) -> &Vec<Value> {
        // Checked by `parse`: `cells` is an array.
        self.value["cells"].as_array().expect("cells is an array")
    }

    /// The name a cell answers to: the notebook's own `id` when it has one
    /// (nbformat 4.5), and its position otherwise.
    fn cell_id(&self, index: usize) -> String {
        self.cell_values()[index]
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("cell-{}", index + 1))
    }

    fn has_ids(&self) -> bool {
        self.major == SUPPORTED_MAJOR && self.minor >= 5
    }

    /// Whether the reading can show the notebook's own ids for every cell. A
    /// 4.5 notebook written by a tool can have cells without one, and then the
    /// reading says so instead of promising names that are positions.
    fn every_cell_has_an_id(&self) -> bool {
        let cells = self.cell_values();
        !cells.is_empty()
            && cells.iter().all(|cell| {
                cell.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.trim().is_empty())
            })
    }
}

/// The source of a cell as one string: `source` is a list of lines in what
/// Jupyter writes and one string in what some tools write.
fn source_text(cell: &Value) -> String {
    match cell.get("source") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(lines)) => lines
            .iter()
            .filter_map(Value::as_str)
            .collect::<String>(),
        _ => String::new(),
    }
}

/// The text of a notebook string that may be one string or a list of lines
/// (streams and `text/plain` are lists of lines).
fn text_lines(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(lines) => lines
            .iter()
            .filter_map(Value::as_str)
            .collect::<String>(),
        _ => String::new(),
    }
}

/// Cut one block of output, saying how long it really is.
fn cut_output(text: &str) -> String {
    let total = text.chars().count();
    if total <= MAX_OUTPUT_CHARS {
        return text.to_string();
    }
    let head: String = text.chars().take(MAX_OUTPUT_CHARS).collect();
    format!("{head}…[{total} characters; only the first {MAX_OUTPUT_CHARS} are shown]")
}

/// Add one block of output text under its `[out …]` line.
fn push_output_text(block: &mut String, text: &str) {
    let text = text.trim_end_matches('\n');
    if text.is_empty() {
        return;
    }
    block.push('\n');
    block.push_str(&cut_output(text));
}

/// The mime types of a bundle in the order a person reads them: the picture
/// first (the model may see it), then the values, then the markup.
fn mime_order(data: &serde_json::Map<String, Value>) -> Vec<String> {
    const FIRST: [&str; 4] = ["image/png", "image/jpeg", "text/plain", "text/html"];
    let mut ordered: Vec<String> = FIRST
        .iter()
        .filter(|mime| data.contains_key(**mime))
        .map(|mime| (*mime).to_string())
        .collect();
    ordered.extend(data.keys().filter(|mime| !FIRST.contains(&mime.as_str())).cloned());
    ordered
}

/// Write a base64 image of an output to the scratch folder, so the same `path:`
/// line `read_file` uses for a screenshot attaches it when the model can see.
async fn attach_image(bytes: &[u8], name: &str) -> Option<std::path::PathBuf> {
    let path = crate::tools::bash::blazer_tmp_dir().join(name);
    tokio::fs::create_dir_all(crate::tools::bash::blazer_tmp_dir())
        .await
        .ok()?;
    tokio::fs::write(&path, bytes).await.ok()?;
    Some(path)
}

/// A name a cell can give a file: its id as it is, minus anything a filesystem
/// would refuse.
fn safe_name(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

impl Notebook {
    /// The reading `read_file` gives for a notebook: one block per cell.
    async fn render(
        &self,
        path: &str,
        offset: usize,
        limit: usize,
    ) -> anyhow::Result<String> {
        let total = self.cells.len();
        let start = offset.saturating_sub(1).min(total);
        if total > 0 && start >= total {
            return Ok(format!(
                "[End of notebook: '{path}' has {total} cells; offset {offset} is past the last cell. There is nothing more to read.]"
            ));
        }
        let end = (start + limit.max(1)).min(total);
        let window = if start == 0 && end == total {
            String::new()
        } else {
            format!(" — cells {}-{end} of {total}; offset/limit count cells", start + 1)
        };

        let mut blocks = vec![format!(
            "[Notebook: {path} — {total} cells, nbformat {}.{}{window}]",
            self.major, self.minor
        )];
        if total > 0 {
            blocks.push(if self.every_cell_has_an_id() {
                "[Cell ids are the notebook's own: pass one to notebook_edit as cell_id.]"
                    .to_string()
            } else {
                format!(
                    "[No cell ids (nbformat before 4.5): a cell is addressed by its position, cell-1 to cell-{total}.]"
                )
            });
        }

        let mut attached = 0usize;
        for index in start..end {
            let cell = &self.cell_values()[index];
            let mut block = String::new();
            let kind = cell
                .get("cell_type")
                .and_then(Value::as_str)
                .unwrap_or("code");
            block.push_str(&format!("[cell {} · {kind}", self.cell_id(index)));
            if let Some(count) = cell.get("execution_count").and_then(Value::as_u64) {
                block.push_str(&format!(" · exec {count}"));
            }
            block.push(']');

            let source = source_text(cell);
            let code = source.trim_end_matches('\n');
            if !code.is_empty() {
                for line in code.split('\n') {
                    block.push('\n');
                    block.push_str(&crate::tools::file::cut_line(line));
                }
            }

            if let Some(outputs) = cell.get("outputs").and_then(Value::as_array) {
                for (index, output) in outputs.iter().enumerate() {
                    self.render_output(&mut block, output, index, &mut attached, path)
                        .await?;
                }
            }
            blocks.push(block);
        }

        Ok(blocks.join("\n"))
    }

    async fn render_output(
        &self,
        block: &mut String,
        output: &Value,
        index: usize,
        attached: &mut usize,
        path: &str,
    ) -> anyhow::Result<()> {
        match output.get("output_type").and_then(Value::as_str).unwrap_or("") {
            "stream" => {
                let name = output.get("name").and_then(Value::as_str).unwrap_or("stdout");
                block.push_str(&format!("\n[out {name}]"));
                push_output_text(block, &text_lines(&output["text"]));
            }
            "error" => {
                let name = output.get("ename").and_then(Value::as_str).unwrap_or("Error");
                let value = output.get("evalue").and_then(Value::as_str).unwrap_or("");
                block.push_str(&format!("\n[out error {name}: {value}]"));
                let traceback = output
                    .get("traceback")
                    .and_then(Value::as_array)
                    .map(|lines| {
                        lines
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                push_output_text(block, &crate::tools::supershell::strip_ansi(&traceback));
            }
            "execute_result" | "display_data" | "update_display_data" => {
                let Some(data) = output.get("data").and_then(Value::as_object) else {
                    return Ok(());
                };
                for mime in mime_order(data) {
                    let Some(field) = data.get(&mime) else {
                        continue;
                    };
                    if mime.starts_with("image/") {
                        self.render_image(block, &mime, field, index, attached, path)
                            .await;
                        continue;
                    }
                    block.push_str(&format!("\n[out {mime}]"));
                    match field {
                        Value::String(text) => push_output_text(block, text),
                        Value::Array(_) => push_output_text(block, &text_lines(field)),
                        other => push_output_text(block, &other.to_string()),
                    }
                }
            }
            other => {
                block.push_str(&format!("\n[out {other}]"));
                push_output_text(block, &text_lines(&output["text"]));
            }
        }
        Ok(())
    }

    async fn render_image(
        &self,
        block: &mut String,
        mime: &str,
        field: &Value,
        index: usize,
        attached: &mut usize,
        path: &str,
    ) {
        let extension = match mime {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => "bin",
        };
        let encoded = text_lines(field);
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded.trim()) else {
            block.push_str(&format!("\n[out {mime}, not attached: it does not decode]"));
            return;
        };
        if *attached >= MAX_ATTACHED_IMAGES {
            block.push_str(&format!(
                "\n[out {mime}, {} KB — not attached: this reading already carries {MAX_ATTACHED_IMAGES} images]",
                bytes.len().div_ceil(1024)
            ));
            return;
        }
        let stem = Path::new(path)
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_else(|| "notebook".to_string());
        // One name per read: a second reading of the same notebook must not
        // overwrite the picture an earlier message still points at.
        let name = format!(
            "notebook-{}-{index}-{}.{extension}",
            safe_name(&stem),
            uuid::Uuid::new_v4().simple()
        );
        match attach_image(&bytes, &name).await {
            Some(path) => {
                *attached += 1;
                let size = blazer_common::image_limits::image_dimensions(&path);
                let described = match size {
                    Some((width, height)) => format!("{width}×{height}"),
                    None => format!("{} KB", bytes.len().div_ceil(1024)),
                };
                block.push_str(&format!("\n[out {mime} {described} — attached below]"));
                block.push_str(&format!("\npath: {}", path.display()));
            }
            None => block.push_str(&format!(
                "\n[out {mime}, {} KB — not attached: the scratch folder could not be written]",
                bytes.len().div_ceil(1024)
            )),
        }
    }
}

/// Read a notebook cell by cell: each cell with its identifier, its type, its
/// execution count and its source, and under it its outputs (text cut to
/// [`MAX_OUTPUT_CHARS`] with a note, images named by their size and attached
/// through the same `path:` line `read_file` uses for a screenshot).
///
/// `offset` and `limit` count CELLS, not lines: a notebook is read in cells.
pub async fn read_notebook(path: &str, offset: usize, limit: usize) -> anyhow::Result<String> {
    let text = tokio::fs::read_to_string(path)
        .await
        .with_context(|| format!("'{path}' could not be read"))?;
    let notebook = Notebook::parse(text)
        .map_err(|reason| anyhow::anyhow!("'{path}' is not a notebook: {reason}."))?;
    if notebook.major != SUPPORTED_MAJOR {
        anyhow::bail!(
            "'{path}' is nbformat {} and this build reads nbformat {SUPPORTED_MAJOR} (Jupyter's own since 2017). Nothing was changed.",
            notebook.major
        );
    }
    notebook.render(path, offset, limit).await
}

/// `read_file`'s door: the cell reading for a notebook, and `None` when the
/// file only looks like one (not JSON, or a format this build does not know),
/// so it is read as the text it is.
pub async fn render_if_notebook(
    path: &str,
    offset: usize,
    limit: usize,
) -> anyhow::Result<Option<String>> {
    let Ok(text) = tokio::fs::read_to_string(path).await else {
        return Ok(None);
    };
    let Ok(notebook) = Notebook::parse(text) else {
        return Ok(None);
    };
    if notebook.major != SUPPORTED_MAJOR {
        return Ok(None);
    }
    notebook.render(path, offset, limit).await.map(Some)
}

/// The change a `notebook_edit` would make, for the approval card: the
/// notebook, the cell and the cell's source as a diff.
///
/// `None` when the call cannot describe a change (no path, a notebook that does
/// not parse, nothing to change): the card then shows the call's arguments, and
/// the tool itself answers with the reason it refused.
pub(crate) async fn change_preview(
    args: &Value,
) -> Option<blazer_common::config_change::Preview> {
    use blazer_common::config_change::{diff_lines, Preview};
    let path = args.get("path").and_then(Value::as_str)?.trim();
    if path.is_empty() || !is_notebook_path(path) {
        return None;
    }
    let mode = args
        .get("edit_mode")
        .and_then(Value::as_str)
        .map(|mode| mode.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "replace".to_string());
    let cell_id = args
        .get("cell_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let text = tokio::fs::read_to_string(path).await.ok()?;
    let notebook = Notebook::parse(text).ok()?;
    if notebook.major != SUPPORTED_MAJOR {
        return None;
    }

    let lines: Vec<String> = match mode.as_str() {
        "insert" => {
            let source = args.get("new_source").and_then(Value::as_str)?;
            if let Some(id) = cell_id {
                find_cell(&notebook, id, path).ok()?;
            }
            source
                .lines()
                .map(|line| format!("+{line}"))
                .collect::<Vec<_>>()
        }
        "delete" => {
            let index = find_cell(&notebook, cell_id?, path).ok()?;
            source_text(&notebook.cell_values()[index])
                .lines()
                .map(|line| format!("-{line}"))
                .collect::<Vec<_>>()
        }
        _ => {
            let index = find_cell(&notebook, cell_id?, path).ok()?;
            let before = source_text(&notebook.cell_values()[index]);
            let after = args.get("new_source").and_then(Value::as_str)?;
            diff_lines(&before, after)
        }
    };
    if lines.is_empty() {
        return None;
    }
    // Without a `cell_id`, an insert lands at the beginning: the cell that
    // takes the first place is the one the card names.
    let cell = cell_id.unwrap_or("cell-1").to_string();
    Some(Preview {
        file: format!("{path} · cell {cell}"),
        lines,
    })
}

// ============================================================================
// Editing
// ============================================================================

/// The source of a cell as the list of lines nbformat writes: every line keeps
/// its own `\n`, the last one only if the source ends with one.
fn source_lines(source: &str) -> Vec<String> {
    if source.is_empty() {
        return Vec::new();
    }
    source.split_inclusive('\n').map(str::to_string).collect()
}

/// The JSON text of a `source` value: a list of lines, indented like the file
/// around it.
fn source_block(lines: &[String], key_indent: &str, unit: &str, newline: &str) -> String {
    if lines.is_empty() {
        return "[]".to_string();
    }
    let item_indent = format!("{key_indent}{unit}");
    let mut out = String::from("[");
    for (index, line) in lines.iter().enumerate() {
        out.push_str(newline);
        out.push_str(&item_indent);
        out.push_str(&serde_json::to_string(line).unwrap_or_else(|_| "\"\"".to_string()));
        if index + 1 < lines.len() {
            out.push(',');
        }
    }
    out.push_str(newline);
    out.push_str(key_indent);
    out.push(']');
    out
}

/// Apply the splices, from the last byte to the first, so an earlier offset
/// never moves under a later one.
fn splice(text: &str, mut edits: Vec<(Span, String)>) -> String {
    edits.sort_by_key(|(span, _)| (span.start, span.end));
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (span, replacement) in edits {
        out.push_str(&text[last..span.start]);
        out.push_str(&replacement);
        last = span.end;
    }
    out.push_str(&text[last..]);
    out
}

/// The cell a name points at: the notebook's own id, or the position
/// (`cell-3`) whether or not the notebook has ids.
fn find_cell(notebook: &Notebook, cell_id: &str, path: &str) -> anyhow::Result<usize> {
    let ids: Vec<String> = (0..notebook.cells.len())
        .map(|index| notebook.cell_id(index))
        .collect();
    if let Some(index) = ids.iter().position(|id| id == cell_id) {
        return Ok(index);
    }
    if let Some(number) = cell_id.strip_prefix("cell-") {
        if let Ok(number) = number.parse::<usize>() {
            if (1..=ids.len()).contains(&number) {
                return Ok(number - 1);
            }
        }
    }
    anyhow::bail!(
        "'{cell_id}' is not a cell of '{path}'. The cells are: {}. Nothing was written.",
        ids.join(", ")
    )
}

/// The value of a cell as the edit expects it: the file is compared against
/// this after the splice, so a byte-level mistake can never reach the disk.
fn expected_cell(cell: &Value, lines: &[String], is_code: bool) -> Value {
    let mut cell = cell.clone();
    cell["source"] = Value::Array(lines.iter().cloned().map(Value::String).collect());
    if is_code {
        cell["outputs"] = Value::Array(Vec::new());
        cell["execution_count"] = Value::Null;
    }
    cell
}

/// One new cell, in nbformat's own key order, indented like the file.
fn new_cell_text(
    lines: &[String],
    cell_type: &str,
    id: Option<&str>,
    open_indent: &str,
    unit: &str,
    newline: &str,
) -> String {
    let member_indent = format!("{open_indent}{unit}");
    let mut members: Vec<(String, String)> = Vec::new();
    members.push((
        "cell_type".to_string(),
        serde_json::to_string(cell_type).unwrap_or_else(|_| "\"code\"".to_string()),
    ));
    if cell_type == "code" {
        members.push(("execution_count".to_string(), "null".to_string()));
    }
    if let Some(id) = id {
        members.push((
            "id".to_string(),
            serde_json::to_string(id).unwrap_or_else(|_| "\"cell\"".to_string()),
        ));
    }
    members.push(("metadata".to_string(), "{}".to_string()));
    if cell_type == "code" {
        members.push(("outputs".to_string(), "[]".to_string()));
    }
    members.push((
        "source".to_string(),
        source_block(lines, &member_indent, unit, newline),
    ));

    let mut out = String::from("{");
    for (index, (key, value)) in members.iter().enumerate() {
        out.push_str(newline);
        out.push_str(&member_indent);
        out.push_str(&format!(
            "{}: {value}",
            serde_json::to_string(key).unwrap_or_default()
        ));
        if index + 1 < members.len() {
            out.push(',');
        }
    }
    out.push_str(newline);
    out.push_str(open_indent);
    out.push('}');
    out
}

/// A short id of nbformat's shape: eight lowercase characters.
fn short_cell_id(taken: &[String]) -> String {
    loop {
        let candidate = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
}

/// `notebook_edit`: replace, insert or delete one cell of a `.ipynb`.
///
/// The change is a splice: the bytes outside the cell that changed stay where
/// they were, so the diff of the file is the change.
pub async fn notebook_edit(args: &Value) -> anyhow::Result<String> {
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Missing 'path' argument. Usage: notebook_edit(path, cell_id, new_source, [cell_type], [edit_mode])"
            )
        })?;
    let mode = args
        .get("edit_mode")
        .and_then(Value::as_str)
        .map(|mode| mode.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "replace".to_string());
    if !matches!(mode.as_str(), "replace" | "insert" | "delete") {
        anyhow::bail!(
            "edit_mode '{mode}' is not one of replace, insert or delete. Nothing was written."
        );
    }
    let new_source = args.get("new_source").and_then(Value::as_str);
    let cell_type = args
        .get("cell_type")
        .and_then(Value::as_str)
        .map(|kind| kind.trim().to_ascii_lowercase());
    let cell_id = args
        .get("cell_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty());

    // The same lock as `edit_file`: two calls on one notebook wait for each
    // other instead of computing their change against a stale copy.
    let _lock = crate::tools::file::acquire_path_lock(path).await;
    let text = tokio::fs::read_to_string(path)
        .await
        .with_context(|| format!("'{path}' could not be read"))?;
    let notebook = Notebook::parse(text.clone()).map_err(|reason| {
        anyhow::anyhow!("'{path}' is not a Jupyter notebook: {reason}. Nothing was written.")
    })?;
    if notebook.major != SUPPORTED_MAJOR {
        anyhow::bail!(
            "'{path}' is nbformat {} and this build edits nbformat {SUPPORTED_MAJOR} notebooks. Nothing was written.",
            notebook.major
        );
    }
    let unit = notebook.indent.clone();
    let newline = notebook.newline.clone();

    let (updated, expected, message) = match mode.as_str() {
        "insert" => {
            let cell_type = cell_type.as_deref().ok_or_else(|| {
                anyhow::anyhow!(
                    "cell_type is required to insert a cell: 'code' or 'markdown'. Nothing was written."
                )
            })?;
            if !matches!(cell_type, "code" | "markdown") {
                anyhow::bail!(
                    "cell_type '{cell_type}' is not one of code or markdown. Nothing was written."
                );
            }
            let source = new_source.ok_or_else(|| {
                anyhow::anyhow!("new_source is required to insert a cell. Nothing was written.")
            })?;
            let lines = source_lines(source);
            let after = cell_id
                .map(|id| find_cell(&notebook, id, path))
                .transpose()?;
            let ids: Vec<String> = (0..notebook.cells.len())
                .map(|index| notebook.cell_id(index))
                .collect();
            let id = notebook.has_ids().then(|| short_cell_id(&ids));

            let item_indent = notebook
                .cells
                .first()
                .map(|span| line_indent(&text, span.start).to_string())
                .unwrap_or_else(|| format!("{}{unit}", line_indent(&text, notebook.cells_span.start)));
            let cell_text = new_cell_text(
                &lines,
                cell_type,
                id.as_deref(),
                &item_indent,
                &unit,
                &newline,
            );

            let mut cell = serde_json::Map::new();
            cell.insert("cell_type".into(), Value::String(cell_type.to_string()));
            if cell_type == "code" {
                cell.insert("execution_count".into(), Value::Null);
            }
            if let Some(id) = &id {
                cell.insert("id".into(), Value::String(id.clone()));
            }
            cell.insert("metadata".into(), Value::Object(serde_json::Map::new()));
            if cell_type == "code" {
                cell.insert("outputs".into(), Value::Array(Vec::new()));
            }
            cell.insert(
                "source".into(),
                Value::Array(lines.iter().cloned().map(Value::String).collect()),
            );
            let mut expected = notebook.value.clone();
            let position = after.map_or(0, |index| index + 1);
            expected["cells"]
                .as_array_mut()
                .expect("cells is an array")
                .insert(position, Value::Object(cell));

            let edits = if notebook.cells.is_empty() {
                let array_indent = line_indent(&text, notebook.cells_span.start);
                vec![(
                    notebook.cells_span,
                    format!("[{newline}{cell_text}{newline}{array_indent}]"),
                )]
            } else {
                match after {
                    Some(index) => vec![(
                        Span::at(notebook.cells[index].end),
                        format!(",{newline}{item_indent}{cell_text}"),
                    )],
                    None => vec![(
                        Span::at(notebook.cells[0].start),
                        format!("{cell_text},{newline}{item_indent}"),
                    )],
                }
            };
            let described = id.clone().unwrap_or_else(|| format!("cell-{position}"));
            (
                splice(&text, edits),
                expected,
                format!("Inserted cell {described} ({cell_type}) in {path}"),
            )
        }
        "delete" => {
            let cell_id = cell_id.ok_or_else(|| {
                anyhow::anyhow!("cell_id is required to delete a cell. Nothing was written.")
            })?;
            let index = find_cell(&notebook, &cell_id, path)?;
            let kind = notebook.cell_values()[index]
                .get("cell_type")
                .and_then(Value::as_str)
                .unwrap_or("code")
                .to_string();
            let mut expected = notebook.value.clone();
            expected["cells"]
                .as_array_mut()
                .expect("cells is an array")
                .remove(index);
            let edits = if notebook.cells.len() == 1 {
                vec![(notebook.cells_span, "[]".to_string())]
            } else if index + 1 < notebook.cells.len() {
                vec![(
                    Span {
                        start: notebook.cells[index].start,
                        end: notebook.cells[index + 1].start,
                    },
                    String::new(),
                )]
            } else {
                vec![(
                    Span {
                        start: notebook.cells[index - 1].end,
                        end: notebook.cells[index].end,
                    },
                    String::new(),
                )]
            };
            (
                splice(&text, edits),
                expected,
                format!("Deleted cell {cell_id} ({kind}) from {path}"),
            )
        }
        _ => {
            let cell_id = cell_id.ok_or_else(|| {
                anyhow::anyhow!(
                    "cell_id is required to replace a cell's source (or use edit_mode insert). Nothing was written."
                )
            })?;
            let source = new_source.ok_or_else(|| {
                anyhow::anyhow!("new_source is required to replace a cell's source. Nothing was written.")
            })?;
            let index = find_cell(&notebook, &cell_id, path)?;
            let cell = &notebook.cell_values()[index];
            let kind = cell
                .get("cell_type")
                .and_then(Value::as_str)
                .unwrap_or("code")
                .to_string();
            if let Some(given) = &cell_type {
                if given != &kind {
                    anyhow::bail!(
                        "cell '{cell_id}' is {kind} and cell_type '{given}' would change what it is: delete the cell and insert one of the other type instead. Nothing was written."
                    );
                }
            }
            let lines = source_lines(source);
            let is_code = kind == "code";
            let members = object_members(&text, notebook.cells[index]).map_err(|reason| {
                anyhow::anyhow!("'{path}' could not be followed around cell {cell_id}: {reason}. Nothing was written.")
            })?;
            let mut edits = Vec::new();
            match members.iter().find(|member| member.key == "source") {
                Some(member) => {
                    let key_indent = line_indent(&text, member.value.start);
                    edits.push((
                        member.value,
                        source_block(&lines, key_indent, &unit, &newline),
                    ));
                }
                None => {
                    // A cell without `source` gets one at the end of its object,
                    // indented like its neighbours.
                    let close = Span::at(notebook.cells[index].end - 1);
                    let member_indent = members
                        .first()
                        .map(|member| line_indent(&text, member.value.start).to_string())
                        .unwrap_or_else(|| {
                            format!("{}{unit}", line_indent(&text, notebook.cells[index].start))
                        });
                    let opening = if members.is_empty() { "" } else { "," };
                    edits.push((
                        close,
                        format!(
                            "{opening}{newline}{member_indent}\"source\": {}{newline}{}",
                            source_block(&lines, &member_indent, &unit, &newline),
                            line_indent(&text, notebook.cells[index].start)
                        ),
                    ));
                }
            }
            if is_code {
                for (key, replacement) in [("outputs", "[]"), ("execution_count", "null")] {
                    let Some(member) = members.iter().find(|member| member.key == key) else {
                        continue;
                    };
                    let already = member.value.text(&text).trim();
                    if already != replacement {
                        edits.push((member.value, replacement.to_string()));
                    }
                }
            }
            let cell_value = expected_cell(cell, &lines, is_code);
            let mut expected = notebook.value.clone();
            expected["cells"]
                .as_array_mut()
                .expect("cells is an array")[index] = cell_value;

            // The diff the model (and the card) reads: the cell's source before
            // and after, not the JSON around it.
            let before = source_text(cell);
            let after = source;
            let diff = crate::diff::compute_diff(&before, after);
            let stats = crate::diff::diff_stats(&diff);
            let unified = crate::diff::format_unified_diff(
                &diff,
                &format!("{path} · {cell_id} (before)"),
                &format!("{path} · {cell_id}"),
            );
            let message = format!(
                "Edited {path} · cell {cell_id} ({kind}): source replaced (+{} -{})\n{unified}",
                stats.insertions, stats.deletions
            );
            (splice(&text, edits), expected, message)
        }
    };

    // The splice is checked against the meaning before it is written: if the
    // bytes and the value disagree, nothing is written and the model is told.
    let parsed: Value = serde_json::from_str(&updated).map_err(|error| {
        anyhow::anyhow!("the edit would have broken the notebook's JSON ({error}). Nothing was written.")
    })?;
    if parsed != expected {
        anyhow::bail!(
            "the edit and the notebook disagree (a byte the edit did not intend to touch would change). Nothing was written."
        );
    }

    crate::tools::file::write_atomic(path, &updated).await?;
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/notebooks")
            .join(name)
    }

    /// One copy of a fixture in a temporary folder, so an edit test writes
    /// there and the fixture stays as the sample it is.
    fn copy_of(name: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::copy(fixture(name), &path).unwrap();
        (dir, path)
    }

    fn json_of(path: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn only_a_dot_ipynb_is_a_notebook() {
        assert!(is_notebook_path("ensayo.ipynb"));
        assert!(is_notebook_path("/tmp/x/ENSAYO.IPYNB"));
        assert!(!is_notebook_path("ensayo.py"));
        assert!(!is_notebook_path("cuaderno.ipynb.txt"));
        assert!(!is_notebook_path("ipynb"));
    }

    /// A 4.5 notebook is read by cells, under the ids it carries: those are the
    /// names the model has to hand back to `notebook_edit`.
    #[tokio::test]
    async fn a_notebook_is_read_cell_by_cell_with_its_own_ids() {
        let path = fixture("nb45_ids.ipynb");
        let out = read_notebook(path.to_str().unwrap(), 1, 250)
            .await
            .unwrap();

        let name = path.to_str().unwrap();
        assert!(
            out.starts_with(&format!("[Notebook: {name} — 4 cells, nbformat 4.5]")),
            "the header names the notebook, its cells and its format: {out}"
        );
        assert!(
            out.contains("[Cell ids are the notebook's own: pass one to notebook_edit as cell_id.]"),
            "it says where the ids come from: {out}"
        );
        // The markdown cell: its type, no execution count.
        assert!(
            out.contains("[cell intro · markdown]\n# Ensayo de LoRA\n\nLanza el entrenamiento desde Colab."),
            "a markdown cell is its source, nothing else: {out}"
        );
        // A code cell with an execution count and one stdout output.
        assert!(
            out.contains("[cell carga-datos · code · exec 3]\nimport json\n"),
            "a code cell says how many times it ran: {out}"
        );
        assert!(
            out.contains("\n[out stdout]\ncargando 512 ejemplos"),
            "its output sits under it, named: {out}"
        );
        // A cell that never ran.
        assert!(
            out.contains("[cell entrena · code]\ntrain(modelo, datos, epochs=3)"),
            "an unexecuted code cell carries no exec: {out}"
        );
        // And a raw cell.
        assert!(
            out.contains("[cell nota-cruda · raw]\nEsto es una nota en raw."),
            "raw is a type of its own: {out}"
        );
        // The JSON is gone: no braces, no quoted escapes, no base64.
        assert!(
            !out.contains("\"cell_type\""),
            "the JSON must not reach the model: {out}"
        );
    }

    /// A notebook from before 4.5 has no ids. Its cells are named by position,
    /// and the reading says so, so the model spells the same name back.
    #[tokio::test]
    async fn a_notebook_without_ids_is_addressed_by_position() {
        let path = fixture("nb44_no_ids.ipynb");
        let out = read_notebook(path.to_str().unwrap(), 1, 250)
            .await
            .unwrap();

        assert!(
            out.contains("3 cells, nbformat 4.4"),
            "the format is named: {out}"
        );
        assert!(
            out.contains("[No cell ids (nbformat before 4.5): a cell is addressed by its position, cell-1 to cell-3.]"),
            "the way to name a cell is spelled out: {out}"
        );
        assert!(out.contains("[cell cell-1 · markdown]"), "{out}");
        assert!(
            out.contains("[cell cell-2 · code · exec 7]\n6 * 7"),
            "{out}"
        );
        assert!(
            out.contains("[cell cell-3 · code]\nprint(\"hola\")"),
            "{out}"
        );
    }

    /// A 4.5 notebook written by a tool can carry a cell without an `id`. The
    /// reading then promises positions, which is what the cell answers to.
    #[tokio::test]
    async fn a_4_5_cell_without_an_id_is_named_by_its_position() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixto.ipynb");
        std::fs::write(
            &path,
            "{\n \"cells\": [\n  {\n   \"cell_type\": \"markdown\",\n   \"id\": \"con-id\",\n   \"metadata\": {},\n   \"source\": [\n    \"uno\"\n   ]\n  },\n  {\n   \"cell_type\": \"code\",\n   \"execution_count\": null,\n   \"metadata\": {},\n   \"outputs\": [],\n   \"source\": [\n    \"dos\"\n   ]\n  }\n ],\n \"metadata\": {},\n \"nbformat\": 4,\n \"nbformat_minor\": 5\n}",
        )
        .unwrap();

        let out = read_notebook(path.to_str().unwrap(), 1, 250).await.unwrap();
        assert!(out.contains("[cell con-id · markdown]"), "{out}");
        assert!(
            out.contains("[cell cell-2 · code]"),
            "a cell with no id of its own answers to its position: {out}"
        );
        assert!(
            out.contains("a cell is addressed by its position, cell-1 to cell-2"),
            "{out}"
        );
    }

    /// `source` may be a list of lines (what Jupyter writes) or one string (what
    /// some tools write). It reads the same either way.
    #[tokio::test]
    async fn a_source_that_is_one_string_reads_like_lines() {
        let path = fixture("nb_outputs.ipynb");
        let out = read_notebook(path.to_str().unwrap(), 1, 250)
            .await
            .unwrap();
        assert!(
            out.contains("[cell error · code · exec 2]\n1/0"),
            "a one-string source is one line of code: {out}"
        );
    }

    /// Every kind of output the design names: stdout, `text/plain`, an error
    /// with its traceback, an image, and HTML. A long text is cut with a note
    /// that says how long it really is.
    #[tokio::test]
    async fn outputs_come_under_their_cell_cut_and_named_by_kind() {
        let path = fixture("nb_outputs.ipynb");
        let dir = std::env::temp_dir();
        let out = read_notebook(path.to_str().unwrap(), 1, 250)
            .await
            .unwrap();
        let value = json_of(&path);

        // stdout, cut with the note and its real length.
        let stdout = value["cells"][2]["outputs"][0]["text"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line.as_str().unwrap())
            .collect::<String>();
        // The reading trims the trailing newline of a block before it cuts it.
        let stdout = stdout.trim_end_matches('\n');
        assert!(stdout.chars().count() > MAX_OUTPUT_CHARS);
        assert!(out.contains("[out stdout]\nlinea 001"), "{out}");
        assert!(
            out.contains(&format!(
                "…[{} characters; only the first {MAX_OUTPUT_CHARS} are shown",
                stdout.chars().count()
            )),
            "a long output says how long it is: {out}"
        );
        assert!(
            !out.contains("linea 040"),
            "and the tail of it never reaches the model: {out}"
        );

        // The error: its name, its message and the traceback without escapes.
        assert!(
            out.contains("[out error ZeroDivisionError: division by zero]"),
            "{out}"
        );
        assert!(
            out.contains("ZeroDivisionError: division by zero"),
            "{out}"
        );
        assert!(
            !out.contains('\u{1b}'),
            "the ANSI escapes of a traceback are noise: {out}"
        );

        // text/plain and text/html, each named.
        assert!(
            out.contains("[out text/html]\n<table border=\"1\">"),
            "{out}"
        );

        // And the image, by mime and size, attached the way a screenshot is.
        assert!(
            out.contains("[out image/png 1×1 — attached below]"),
            "an image is a size, not a base64 blob: {out}"
        );
        assert!(!out.contains("iVBORw0KGgo"), "no base64 in the reading: {out}");
        let attached = out
            .lines()
            .filter_map(|line| line.strip_prefix("path: "))
            .map(str::to_string)
            .collect::<Vec<_>>();
        assert_eq!(attached.len(), 1, "one image, one attachment: {out}");
        let image = Path::new(&attached[0]);
        assert!(image.starts_with(dir), "in the scratch folder: {image:?}");
        assert_eq!(
            blazer_common::image_limits::image_dimensions(image),
            Some((1, 1)),
            "the file is the image itself"
        );
    }

    /// `offset` and `limit` count cells, and a window says where it sits.
    #[tokio::test]
    async fn offset_and_limit_count_cells_not_lines() {
        let path = fixture("nb45_ids.ipynb");
        let out = read_notebook(path.to_str().unwrap(), 2, 1)
            .await
            .unwrap();

        assert!(
            out.contains("— cells 2-2 of 4; offset/limit count cells"),
            "the window is named: {out}"
        );
        assert!(
            out.contains("[cell carga-datos · code · exec 3]"),
            "{out}"
        );
        assert!(!out.contains("[cell intro"), "nothing before it: {out}");
        assert!(!out.contains("[cell entrena"), "nothing after it: {out}");

        let past = read_notebook(path.to_str().unwrap(), 9, 1)
            .await
            .unwrap();
        assert!(
            past.starts_with("[End of notebook:"),
            "an offset past the last cell says so: {past}"
        );
    }

    /// The point of `notebook_edit`: the change is the cell that changed and
    /// every other byte of the file stays where it was, so git shows one cell.
    #[tokio::test]
    async fn replacing_a_cells_source_keeps_every_other_byte() {
        let (_dir, path) = copy_of("nb45_ids.ipynb");
        let original = std::fs::read_to_string(&path).unwrap();

        let result = notebook_edit(&json!({
            "path": path.to_str().unwrap(),
            "cell_id": "entrena",
            "new_source": "train(modelo, datos, epochs=5)\nprint(\"listo\")",
        }))
        .await
        .unwrap();

        assert!(
            result.contains("Edited") && result.contains("entrena") && result.contains("+2"),
            "the answer names the notebook, the cell and the change: {result}"
        );
        let got = std::fs::read_to_string(&path).unwrap();
        let expected = original.replace(
            "\"source\": [\n    \"train(modelo, datos, epochs=3)\"\n   ]",
            "\"source\": [\n    \"train(modelo, datos, epochs=5)\\n\",\n    \"print(\\\"listo\\\")\"\n   ]",
        );
        assert_ne!(expected, original, "the sample was replaced");
        assert_eq!(got, expected, "only the source of that cell changed");
        // And the JSON still parses, with the cell where it was.
        let value: Value = serde_json::from_str(&got).unwrap();
        assert_eq!(value["cells"][2]["id"], "entrena");
        assert_eq!(
            value["cells"][2]["source"],
            json!(["train(modelo, datos, epochs=5)\n", "print(\"listo\")"])
        );
    }

    /// Replacing the code of a cell that ran empties its outputs and its
    /// execution count: they no longer describe what the cell says.
    #[tokio::test]
    async fn replacing_a_code_cells_source_clears_its_outputs_and_count() {
        let (_dir, path) = copy_of("nb45_ids.ipynb");
        let original = std::fs::read_to_string(&path).unwrap();

        notebook_edit(&json!({
            "path": path.to_str().unwrap(),
            "cell_id": "carga-datos",
            "new_source": "datos = [1, 2, 3]",
        }))
        .await
        .unwrap();

        let got = std::fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&got).unwrap();
        assert_eq!(value["cells"][1]["outputs"], json!([]), "outputs cleared");
        assert_eq!(
            value["cells"][1]["execution_count"],
            Value::Null,
            "no count left behind"
        );
        // The markdown cell before it and the raw cell after it keep their own
        // bytes: the whole file is the original with those two values and the
        // source swapped.
        let mut expected = original.replace(
            "\"execution_count\": 3,\n   \"id\": \"carga-datos\",",
            "\"execution_count\": null,\n   \"id\": \"carga-datos\",",
        );
        expected = expected.replace(
            "   \"outputs\": [\n    {\n     \"name\": \"stdout\",\n     \"output_type\": \"stream\",\n     \"text\": [\n      \"cargando 512 ejemplos\\n\"\n     ]\n    }\n   ],",
            "   \"outputs\": [],",
        );
        expected = expected.replace(
            "\"source\": [\n    \"import json\\n\",\n    \"\\n\",\n    \"datos = json.load(open(\\\"datos.json\\\"))\\n\",\n    \"print(f\\\"cargando {len(datos)} ejemplos\\\")\"\n   ]",
            "\"source\": [\n    \"datos = [1, 2, 3]\"\n   ]",
        );
        assert_eq!(got, expected, "the rest of the file is untouched");
        assert!(
            value["cells"][1]["metadata"]["colab"]["base_uri"]
                .as_str()
                .is_some(),
            "the cell's own metadata stays"
        );
    }

    /// An inserted code cell is born empty, in 4.5 with an id of its own, and
    /// lands after the cell that was named.
    #[tokio::test]
    async fn an_inserted_cell_lands_after_the_one_named() {
        let (_dir, path) = copy_of("nb45_ids.ipynb");
        let original = std::fs::read_to_string(&path).unwrap();

        notebook_edit(&json!({
            "path": path.to_str().unwrap(),
            "cell_id": "entrena",
            "cell_type": "code",
            "new_source": "print(\"nueva\")",
            "edit_mode": "insert",
        }))
        .await
        .unwrap();

        let got = std::fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&got).unwrap();
        let cells = value["cells"].as_array().unwrap();
        assert_eq!(cells.len(), 5);
        assert_eq!(cells[3]["cell_type"], "code");
        assert_eq!(cells[3]["source"], json!(["print(\"nueva\")"]));
        assert_eq!(cells[3]["outputs"], json!([]));
        assert_eq!(cells[3]["execution_count"], Value::Null);
        let id = cells[3]["id"].as_str().expect("a 4.5 cell has an id");
        assert_eq!(id.len(), 8, "an id of nbformat's own length: {id}");
        assert!(id.chars().all(|c| c.is_ascii_alphanumeric()), "{id}");
        assert_eq!(cells[4]["id"], "nota-cruda", "the raw cell moved down");

        // Everything else is the original file: the new cell is the only
        // difference, so replacing its id with a fixed word gives it back.
        assert_eq!(got.matches(id).count(), 1, "the id appears once");
        let without_id = got.replace(id, "NEWCELL");
        let block = "{\n   \"cell_type\": \"code\",\n   \"execution_count\": null,\n   \"id\": \"NEWCELL\",\n   \"metadata\": {},\n   \"outputs\": [],\n   \"source\": [\n    \"print(\\\"nueva\\\")\"\n   ]\n  }";
        let expected = original.replace(
            "\"source\": [\n    \"train(modelo, datos, epochs=3)\"\n   ]\n  },\n  {\n   \"cell_type\": \"raw\",",
            &format!("\"source\": [\n    \"train(modelo, datos, epochs=3)\"\n   ]\n  }},\n  {block},\n  {{\n   \"cell_type\": \"raw\","),
        );
        assert!(expected.contains("NEWCELL"), "the sample was inserted");
        assert_eq!(without_id, expected);
    }

    /// Insert without a `cell_id` is at the beginning, and a notebook from
    /// before 4.5 does not grow ids it never had.
    #[tokio::test]
    async fn an_insert_at_the_beginning_and_a_notebook_without_ids() {
        let (_dir, path) = copy_of("nb44_no_ids.ipynb");

        notebook_edit(&json!({
            "path": path.to_str().unwrap(),
            "cell_type": "markdown",
            "new_source": "# Antes que nada",
            "edit_mode": "insert",
        }))
        .await
        .unwrap();

        let got = std::fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&got).unwrap();
        let cells = value["cells"].as_array().unwrap();
        assert_eq!(cells.len(), 4);
        assert_eq!(cells[0]["cell_type"], "markdown");
        assert_eq!(cells[0]["source"], json!(["# Antes que nada"]));
        assert!(
            cells[0].get("id").is_none(),
            "4.4 has no ids and none is invented: {:?}",
            cells[0]
        );
        assert_eq!(
            cells[1]["source"],
            json!([
                "## Cuaderno viejo\n",
                "\n",
                "Sin id: cada celda se llama por su sitio."
            ]),
            "the cell that was first moved down whole"
        );
    }

    /// Deleting a cell takes that cell away and nothing else: a middle one, the
    /// last one, and the only one a notebook has.
    #[tokio::test]
    async fn deleting_a_cell_takes_only_that_cell_away() {
        let (_dir, path) = copy_of("nb45_ids.ipynb");
        let original = std::fs::read_to_string(&path).unwrap();

        notebook_edit(&json!({
            "path": path.to_str().unwrap(),
            "cell_id": "entrena",
            "edit_mode": "delete",
        }))
        .await
        .unwrap();

        let got = std::fs::read_to_string(&path).unwrap();
        // From the brace of the deleted cell to the brace of the one after it.
        let start = original
            .find("  {\n   \"cell_type\": \"code\",\n   \"execution_count\": null,\n   \"id\": \"entrena\",")
            .unwrap();
        let end = original
            .find("  {\n   \"cell_type\": \"raw\",\n   \"id\": \"nota-cruda\",")
            .unwrap();
        assert_eq!(got, format!("{}{}", &original[..start], &original[end..]));
        let value: Value = serde_json::from_str(&got).unwrap();
        assert_eq!(value["cells"].as_array().unwrap().len(), 3);

        // The last one.
        notebook_edit(&json!({
            "path": path.to_str().unwrap(),
            "cell_id": "nota-cruda",
            "edit_mode": "delete",
        }))
        .await
        .unwrap();
        let value = json_of(&path);
        assert_eq!(value["cells"].as_array().unwrap().len(), 2);
        assert_eq!(value["cells"][1]["id"], "carga-datos");

        // And the only one: the array is empty and still an array.
        let single = tempfile::tempdir().unwrap();
        let one = single.path().join("uno.ipynb");
        std::fs::write(
            &one,
            "{\n \"cells\": [\n  {\n   \"cell_type\": \"markdown\",\n   \"id\": \"solo\",\n   \"metadata\": {},\n   \"source\": [\n    \"hola\"\n   ]\n  }\n ],\n \"metadata\": {},\n \"nbformat\": 4,\n \"nbformat_minor\": 5\n}",
        )
        .unwrap();
        notebook_edit(&json!({
            "path": one.to_str().unwrap(),
            "cell_id": "solo",
            "edit_mode": "delete",
        }))
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&one).unwrap(),
            "{\n \"cells\": [],\n \"metadata\": {},\n \"nbformat\": 4,\n \"nbformat_minor\": 5\n}"
        );
    }

    /// Every error the design names, in words the model can act on.
    #[tokio::test]
    async fn the_errors_name_what_to_do_instead() {
        let (_dir, path) = copy_of("nb45_ids.ipynb");
        let name = path.to_str().unwrap();

        let missing = notebook_edit(&json!({
            "path": name,
            "cell_id": "no-existe",
            "new_source": "x",
        }))
        .await
        .unwrap_err()
        .to_string();
        assert!(missing.contains("no-existe"), "{missing}");
        assert!(
            missing.contains("intro") && missing.contains("carga-datos"),
            "it lists the cells it does have: {missing}"
        );

        let no_type = notebook_edit(&json!({
            "path": name,
            "cell_type": "code",
            "new_source": "x",
            "edit_mode": "insert",
            "cell_id": "intro",
        }))
        .await;
        assert!(no_type.is_ok(), "code is a type that exists");

        let broken = tempfile::tempdir().unwrap();
        let bad = broken.path().join("roto.ipynb");
        std::fs::write(&bad, "{ esto no es json").unwrap();
        let error = notebook_edit(&json!({
            "path": bad.to_str().unwrap(),
            "cell_id": "cell-1",
            "new_source": "x",
        }))
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("JSON"), "{error}");

        let old = broken.path().join("v3.ipynb");
        std::fs::write(
            &old,
            "{\"nbformat\": 3, \"nbformat_minor\": 0, \"worksheets\": []}",
        )
        .unwrap();
        let error = notebook_edit(&json!({
            "path": old.to_str().unwrap(),
            "cell_id": "cell-1",
            "new_source": "x",
        }))
        .await
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("nbformat 3") || error.contains("nbformat"),
            "{error}"
        );
    }

    /// `edit_file` is the wrong tool for a notebook: it breaks the JSON, and the
    /// model has to be told which one to use instead.
    #[tokio::test]
    async fn edit_file_refuses_a_notebook_and_points_at_notebook_edit() {
        let (_dir, path) = copy_of("nb45_ids.ipynb");
        let before = std::fs::read_to_string(&path).unwrap();

        let error = crate::tools::file::edit_file(&json!({
            "path": path.to_str().unwrap(),
            "old_string": "train(modelo, datos, epochs=3)",
            "new_string": "train(modelo, datos, epochs=5)",
        }))
        .await
        .unwrap_err()
        .to_string();

        assert!(error.contains("notebook_edit"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "nothing was written"
        );
    }

    /// `write_file` may still create a notebook whole: that is how one is
    /// authored from nothing, and it is not the edit that breaks a file.
    #[tokio::test]
    async fn write_file_still_creates_a_notebook() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nuevo.ipynb");
        let content = "{\n \"cells\": [],\n \"metadata\": {},\n \"nbformat\": 4,\n \"nbformat_minor\": 5\n}";
        crate::tools::file::write_file(&json!({
            "path": path.to_str().unwrap(),
            "content": content,
        }))
        .await
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
    }

    /// The person answers what they can see: the card gets the notebook, the
    /// cell and the cell's source as a diff, before the question is asked.
    #[tokio::test]
    async fn the_card_sees_the_cell_and_its_new_source() {
        let (_dir, path) = copy_of("nb45_ids.ipynb");
        let name = path.to_str().unwrap().to_string();

        let replace = change_preview(&json!({
            "path": name,
            "cell_id": "entrena",
            "new_source": "train(modelo, datos, epochs=5)",
        }))
        .await
        .expect("a replace has a diff");
        assert!(
            replace.file.ends_with(" · cell entrena"),
            "the card names the cell: {}",
            replace.file
        );
        assert!(
            replace
                .lines
                .contains(&"-train(modelo, datos, epochs=3)".to_string()),
            "the line that goes: {:?}",
            replace.lines
        );
        assert!(
            replace
                .lines
                .contains(&"+train(modelo, datos, epochs=5)".to_string()),
            "the line that comes: {:?}",
            replace.lines
        );

        let insert = change_preview(&json!({
            "path": name,
            "cell_id": "entrena",
            "cell_type": "code",
            "new_source": "print(\"nueva\")",
            "edit_mode": "insert",
        }))
        .await
        .expect("an insert adds lines");
        assert_eq!(insert.lines, vec!["+print(\"nueva\")".to_string()]);
        assert!(insert.file.ends_with(" · cell entrena"), "{}", insert.file);

        let delete = change_preview(&json!({
            "path": name,
            "cell_id": "entrena",
            "edit_mode": "delete",
        }))
        .await
        .expect("a delete removes lines");
        assert_eq!(
            delete.lines,
            vec!["-train(modelo, datos, epochs=3)".to_string()]
        );

        // Nothing to paint: the call will fail and say why.
        let unknown = change_preview(&json!({
            "path": name,
            "cell_id": "no-existe",
            "new_source": "x",
        }))
        .await;
        assert!(unknown.is_none(), "a cell that does not exist paints nothing");
    }

    /// What a person keeps in their own notebook stays out of the answer: an
    /// output is read through the same mask as any other tool result.
    #[tokio::test]
    async fn a_key_printed_in_an_output_is_masked() {
        let key = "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";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clave.ipynb");
        std::fs::write(
            &path,
            format!(
                "{{\n \"cells\": [\n  {{\n   \"cell_type\": \"code\",\n   \"execution_count\": 1,\n   \"id\": \"clave\",\n   \"metadata\": {{}},\n   \"outputs\": [\n    {{\n     \"name\": \"stdout\",\n     \"output_type\": \"stream\",\n     \"text\": [\n      \"OPENROUTER_API_KEY={key}\\n\"\n     ]\n    }}\n   ],\n   \"source\": [\n    \"print(\\\"OPENROUTER_API_KEY=\\\" + key)\"\n   ]\n  }}\n ],\n \"metadata\": {{}},\n \"nbformat\": 4,\n \"nbformat_minor\": 5\n}}"
            ),
        )
        .unwrap();

        let executor = crate::tools::ToolExecutor::new();
        let result = executor
            .execute(
                blazer_common::tools::ToolType::ReadFile,
                json!({ "path": path.to_str().unwrap() }),
            )
            .await
            .expect("the notebook is read");

        assert!(
            !result.output.contains(key),
            "the key must not reach the model: {}",
            result.output
        );
        assert!(
            result.output.contains(crate::tools::secrets::MASK),
            "{}",
            result.output
        );
    }

    /// The whole door: `read_file` on a `.ipynb` is the cell reading, and a
    /// notebook that is not JSON is still shown as the text it is.
    #[tokio::test]
    async fn read_file_reads_a_notebook_by_cells() {
        let path = fixture("nb45_ids.ipynb");
        let out = crate::tools::file::read_file(&json!({
            "path": path.to_str().unwrap(),
        }))
        .await
        .unwrap();
        assert!(out.starts_with("[Notebook:"), "{out}");
        assert!(!out.contains("\"nbformat\""), "{out}");

        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("roto.ipynb");
        std::fs::write(&broken, "{\n esto no es json\n}\n").unwrap();
        let out = crate::tools::file::read_file(&json!({
            "path": broken.to_str().unwrap(),
        }))
        .await
        .expect("a broken notebook is readable as text");
        assert!(
            out.contains("esto no es json"),
            "a file that is not a notebook reads as text: {out}"
        );
    }
}
