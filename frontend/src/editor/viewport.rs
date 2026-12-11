//! Bound syntax work to the visible portion of large files. The Rune field owns the whole text.
use rune::{El, Span, Waker, col, text};
use std::fmt::Write;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
const LARGE: usize = 96 * 1024;
const BAND: usize = 24;
pub(super) const LINE_HEIGHT: f32 = 20.;
struct HighlightCache {
    band: usize,
    dark: bool,
    spans: Vec<Span>,
}

#[derive(Default)]
pub(super) struct Viewport {
    starts: Vec<usize>,
    large: bool,
    visible_rows: Rc<Cell<usize>>,
    size: Rc<Cell<[f32; 2]>>,
    longest: usize,
    band: Rc<Cell<usize>>,
    cache: RefCell<Option<HighlightCache>>,
    pub scroll: Rc<Cell<[f32; 2]>>,
    pub restore: Cell<bool>,
}
impl Viewport {
    pub fn index(&mut self, source: &str) {
        self.cache.get_mut().take();
        self.starts.clear();
        self.large = source.len() > LARGE;
        self.longest = 0;
        let bytes = source.as_bytes();
        let mut start = 0;
        let mut tab_extra = 0;
        self.starts.push(0);
        for offset in memchr::memchr2_iter(b'\n', b'\t', bytes) {
            if bytes[offset] == b'\t' {
                // Rune expands a tab to at most four columns.
                tab_extra += 3;
            } else {
                self.longest = self.longest.max(offset - start + tab_extra);
                start = offset + 1;
                self.starts.push(start);
                tab_extra = 0;
            }
        }
        self.longest = self.longest.max(bytes.len() - start + tab_extra);
    }
    pub fn height(&self) -> f32 {
        (self.starts.len() as f32 * LINE_HEIGHT + 20.).max(140.)
    }
    pub fn position(&self, source: &str, byte: usize) -> (usize, usize) {
        let at = source.floor_char_boundary(byte.min(source.len()));
        let line = self.starts.partition_point(|&b| b <= at).max(1);
        let before = &source[self.starts[line - 1]..at];
        let column = if before.is_ascii() {
            before.len()
        } else {
            before.chars().count()
        };
        (line, column + 1)
    }
    pub fn size(&self) -> [f32; 2] {
        self.size.get()
    }
    pub fn lines(&self) -> usize {
        self.starts.len()
    }
    /// Include neighboring rows and enough context to catch matches at either edge.
    pub fn find_window(&self, source: &str, context: usize) -> std::ops::Range<usize> {
        if !self.large {
            return 0..source.len();
        }
        let first = self.band.get().saturating_mul(BAND).saturating_sub(BAND);
        let last = first.saturating_add(self.visible_rows.get().max(72) + 3 * BAND);
        let start = self.starts.get(first).copied().unwrap_or(source.len());
        let end = self.starts.get(last).copied().unwrap_or(source.len());
        source.floor_char_boundary(start.saturating_sub(context))
            ..source.ceil_char_boundary(end.saturating_add(context).min(source.len()))
    }
    pub fn gutter(&self, style: rune::TextStyle) -> El {
        let count = self.lines();
        let width = (count.to_string().len() + 1) as f32 * rune::text::advance("M", style);
        let first = self
            .band
            .get()
            .saturating_mul(BAND)
            .saturating_sub(BAND)
            .min(count);
        let end = (first + self.visible_rows.get().max(72) + 3 * BAND).min(count);
        let mut numbers = String::new();
        for n in first + 1..=end {
            if n != first + 1 {
                numbers.push('\n');
            }
            let _ = write!(numbers, "{n}");
        }
        col().w(width).h(self.height()).child(
            text(numbers)
                .key("editor-line-numbers")
                .absolute(0., 10. + first as f32 * LINE_HEIGHT)
                .w(width)
                .nowrap()
                .font(style)
                .align(rune::Align::End)
                .color(super::view::tone("text-text-faint"))
                .a11y_hidden(),
        )
    }
    pub fn width(&self, style: rune::TextStyle) -> f32 {
        // Rune's paragraph layouts are keyed by wrap width. When the longest
        // source line grows, reserve a short run of columns so a keystroke
        // does not invalidate every unchanged paragraph in the document.
        let columns = self.longest.min(120_000);
        let width = if columns > 256 {
            columns.next_multiple_of(32)
        } else {
            columns
        };
        (width as f32 * rune::text::advance("M", style) + 20.).max(1.)
    }
    pub fn watch(&self, wake: Option<Waker>) -> impl Fn(rune::ScrollPos) + 'static {
        let band = self.band.clone();
        let scroll = self.scroll.clone();
        let rows = self.visible_rows.clone();
        let size = self.size.clone();
        move |pos| {
            scroll.set(pos.offset);
            size.set(pos.viewport);
            let visible = (pos.offset[1].max(0.) / LINE_HEIGHT) as usize / BAND;
            let visible_rows = (pos.viewport[1] / LINE_HEIGHT).ceil() as usize;
            let changed_band = band.replace(visible) != visible;
            if (rows.replace(visible_rows) != visible_rows || changed_band)
                && let Some(wake) = &wake
            {
                wake();
            }
        }
    }
    pub fn paint(&self, path: &str, text: &str) -> Vec<Span> {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let language = if name == ".env" || name.starts_with(".env.") {
            Some("python")
        } else {
            rune_kit::syntax::lang_for_path(path)
        };
        let Some(lang) = language else {
            return vec![];
        };
        let band = if self.large { self.band.get() } else { 0 };
        let dark = crate::appearance::kit().dark;
        if let Some(cache) = &*self.cache.borrow()
            && cache.band == band
            && cache.dark == dark
        {
            return cache.spans.clone();
        }
        let range = if self.large {
            let line = band.saturating_mul(BAND);
            let begin = *self.starts.get(line.saturating_sub(BAND)).unwrap_or(&0);
            let end = self
                .starts
                .get(line.saturating_add(2 * BAND + 128))
                .copied()
                .unwrap_or(text.len())
                .min(text.floor_char_boundary(begin.saturating_add(LARGE).min(text.len())));
            begin..end
        } else {
            0..text.len()
        };
        let spans = super::buffer::syntax_spans(lang, &text[range.clone()], range.start);
        *self.cache.borrow_mut() = Some(HighlightCache {
            band,
            dark,
            spans: spans.clone(),
        });
        spans
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reindex_preserves_line_starts_and_tab_expanded_width() {
        let mut view = Viewport::default();
        for source in ["", "\t", "\n", "\n\n", "a\n\t界\r\n", "λ\t\tz", "short"] {
            view.index(source);
            let mut starts = vec![0];
            starts.extend(source.match_indices('\n').map(|(at, _)| at + 1));
            let widest = source
                .split('\n')
                .map(|s| s.len() + 3 * s.matches('\t').count())
                .max();
            assert_eq!(view.starts, starts);
            assert_eq!(view.longest, widest.unwrap_or_default());
            assert_eq!(view.position(source, source.len()).0, starts.len());
        }
    }

    #[test]
    fn long_lines_keep_layout_width_as_characters_are_inserted() {
        let style = rune::TextStyle::new(13., 430.).lh(19.).mono();
        let mut view = Viewport {
            longest: 8193,
            ..Viewport::default()
        };
        let initial = view.width(style);
        for width in 8193..=8224 {
            view.longest = width;
            assert_eq!(initial, view.width(style));
        }
        view.longest = 8225;
        assert!(view.width(style) > initial);
        view.longest = 255;
        let short = view.width(style);
        view.longest = 256;
        assert!(view.width(style) > short);
    }
}
