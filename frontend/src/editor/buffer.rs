use super::history::Burst;
use rune::TextEdit;
use serde_json::{Value, json};

pub(super) struct Buffer {
    pub(super) edit: TextEdit,
    pub(super) draft: super::recovery::Draft,
    pub(super) saved: String,
    pub(super) revision: String,
    pub(super) dirty: bool,
    pub(super) version: u64,
    pub(super) burst: Burst,
    pub(super) indentation: super::indent_selection::Style,
    pub(super) conflict: Option<Value>,
    pub(super) review: Option<super::diff::Review>,
    pub(super) book: Option<Book>,
    pub(super) preview: bool,
    pub(super) image: Option<super::image::Preview>,
    pub(super) data: Option<super::data::Preview>,
    pub(super) gguf: Option<serde_json::Value>,
    pub(super) find: Option<super::find::Find>,
    pub(super) viewport: super::viewport::Viewport,
    pub(super) path: String,
}
pub(super) struct Book {
    pub(super) completions: Option<super::notebook_completion::Matches>,
    pub(super) catalog: super::notebook::Catalog,
    pub(super) selected: Option<usize>,
    pub(super) more: bool,
    pub(super) editing_markdown: Option<usize>,
    pub(super) images:
        std::cell::RefCell<std::collections::HashMap<(usize, usize), Option<rune::Image>>>,
    pub(super) doc: Value,
    pub(super) cells: Vec<TextEdit>,
}
pub(super) fn multiline(v: &Value) -> String {
    v.as_str()
        .map(str::to_string)
        .or_else(|| {
            v.as_array()?
                .iter()
                .map(Value::as_str)
                .collect::<Option<String>>()
        })
        .unwrap_or_default()
}
impl Book {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let doc: Value = serde_json::from_str(text).ok()?;
        if doc["nbformat"] != 4 {
            return None;
        }
        let nodes = doc["cells"].as_array()?;
        if nodes.iter().any(|node| !node.is_object()) {
            return None;
        }
        let cells = nodes
            .iter()
            .map(|c| TextEdit::new(multiline(&c["source"])))
            .collect();
        Some(Self {
            doc,
            cells,
            editing_markdown: None,
            selected: None,
            more: false,
            catalog: Default::default(),
            completions: None,
            images: Default::default(),
        })
    }
}
pub(super) fn has_rich_view(path: &str) -> bool {
    let ext = path.rsplit_once('.').map_or("", |(_, ext)| ext);
    ext.eq_ignore_ascii_case("md")
        || ext.eq_ignore_ascii_case("ipynb")
        || super::data::supports(path)
}

impl Buffer {
    pub(super) fn open(path: &str, text: &str, revision: &str) -> Self {
        let mut edit = TextEdit::new(text);
        edit.set_line_home_end(true);
        edit.focus = 0;
        edit.anchor = 0;
        let book = path
            .to_ascii_lowercase()
            .ends_with(".ipynb")
            .then(|| Book::parse(text))
            .flatten();
        let data = super::data::supports(path).then(|| super::data::Preview::new(path, text));
        let preview =
            data.is_some() || book.is_some() || path.to_ascii_lowercase().ends_with(".md");
        let mut buf = Self {
            edit,
            draft: Default::default(),
            saved: text.into(),
            revision: revision.into(),
            dirty: false,
            version: 0,
            burst: Default::default(),
            indentation: Default::default(),
            conflict: None,
            review: None,
            book,
            preview,
            data,
            gguf: None,
            image: None,
            find: None,
            viewport: Default::default(),
            path: path.into(),
        };
        buf.reindex();
        buf
    }
    pub(super) fn changed(&mut self) {
        self.version = self.version.wrapping_add(1);
        self.dirty = self.saved != self.edit.text;
        self.reindex();
    }
    pub(super) fn reindex(&mut self) {
        self.viewport.index(&self.edit.text);
    }
    pub(super) fn toggle(&mut self) -> Result<(), String> {
        if !self.preview && self.path.to_ascii_lowercase().ends_with(".ipynb") {
            self.book = Some(
                Book::parse(&self.edit.text)
                    .ok_or("Fix the notebook JSON before opening the cell view.")?,
            );
        }
        if !self.preview && super::data::supports(&self.path) {
            self.data = Some(super::data::Preview::new(&self.path, &self.edit.text));
        }
        self.preview = !self.preview;
        if !self.preview {
            self.reindex();
        }
        Ok(())
    }
    pub(super) fn update_cell(&mut self, index: usize) {
        if let Some(book) = self.book.as_mut() {
            book.completions = None;
            book.doc["cells"][index]["source"] = json!(book.cells[index].text);
            self.sync();
        }
    }
    pub(super) fn sync(&mut self) {
        if let Some(book) = self.book.as_ref() {
            let serialized = serde_json::to_string_pretty(&book.doc).unwrap() + "\n";
            self.edit.undo_group(|edit| {
                edit.set_selection(0, edit.text.len());
                edit.insert(&serialized);
            });
            self.dirty = self.edit.text != self.saved;
            self.version = self.version.wrapping_add(1);
        }
    }
    pub(super) fn apply_results(&mut self, results: &Value) -> Result<(), String> {
        if !self.preview {
            self.book = Book::parse(&self.edit.text);
        }
        let book = self.book.as_mut().ok_or("Invalid notebook")?;
        book.images.get_mut().clear();
        for cell in results.as_array().ok_or("Invalid kernel result")? {
            let i = cell["index"].as_u64().ok_or("Invalid cell index")? as usize;
            let dst = book.doc["cells"].get_mut(i).ok_or("Cell was removed")?;
            dst["outputs"] = cell["outputs"].clone();
            dst["execution_count"] = cell["execution_count"].clone();
        }
        self.sync();
        self.reindex();
        Ok(())
    }
}
pub(super) fn spans(lang: Option<&str>, src: &str, caret: usize) -> Vec<rune::Span> {
    let Some(lang) = lang else { return vec![] };
    // Keep work per edit bounded for very large files, without truncating the editable text.
    const WINDOW: usize = 96 * 1024;
    let begin = src.ceil_char_boundary(caret.min(src.len()).saturating_sub(WINDOW / 2));
    let end = src.floor_char_boundary(begin.saturating_add(WINDOW).min(src.len()));
    syntax_spans(lang, &src[begin..end], begin)
}

pub(super) fn syntax_spans(lang: &str, source: &str, offset: usize) -> Vec<rune::Span> {
    use rune_kit::syntax::{Syntax, SyntaxTheme, highlight};
    let kit = crate::appearance::kit();
    let theme = if kit.dark {
        SyntaxTheme::neutral(true)
    } else {
        SyntaxTheme::from_kit(kit)
            .with(Syntax::Comment, kit.c.text_muted)
            .with(Syntax::Variable, kit.c.text_base)
    };
    theme.spans(&highlight(Some(lang), source), offset)
}
