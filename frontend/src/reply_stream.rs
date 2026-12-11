//! Spread provider bursts over frames without delaying storage or building a typing backlog.
use code_one_protocol::tasks::Run;
use rune::Tx;
use std::{cell::Cell, collections::VecDeque, time::Duration};

const CATCH_UP: f64 = 0.064;

struct Chunk {
    start: usize,
    end: usize,
    received: f64,
}

#[derive(Default)]
pub(crate) struct Stream {
    id: String,
    segment: u64,
    shown: usize,
    chunks: VecDeque<Chunk>,
    reduced: Cell<bool>,
}

impl Stream {
    pub fn reduced_motion(&self, reduced: bool) {
        self.reduced.set(reduced);
    }

    pub fn receive(&mut self, before: Option<&Run>, run: &Run, now: f64) {
        let append = before.filter(|old| {
            old.id == run.id
                && old.segment == run.segment
                && run.text.starts_with(&old.text)
                && self.id == run.id
                && self.segment == run.segment
        });
        let Some(before) = append else {
            self.id.clone_from(&run.id);
            self.segment = run.segment;
            self.shown = run.text.len();
            self.chunks.clear();
            return;
        };
        self.advance(&before.text, now);
        if run.state != "running" || self.reduced.get() {
            self.shown = run.text.len();
            self.chunks.clear();
        } else if run.text.len() > before.text.len() {
            self.chunks.push_back(Chunk {
                start: before.text.len(),
                end: run.text.len(),
                received: now,
            });
            // The first character is immediate, even when the first burst is large.
            if before.text.is_empty() {
                self.shown = run.text.chars().next().map_or(0, char::len_utf8);
            }
        }
    }

    fn advance(&mut self, source: &str, now: f64) {
        while let Some(chunk) = self.chunks.front() {
            let fraction = ((now - chunk.received) / CATCH_UP).clamp(0., 1.);
            let at = chunk.start + ((chunk.end - chunk.start) as f64 * fraction) as usize;
            self.shown = self
                .shown
                .max(source.floor_char_boundary(at.min(source.len())));
            if fraction < 1. {
                break;
            }
            self.chunks.pop_front();
        }
    }

    pub fn tick(&mut self, run: &Run, now: f64, visible: bool, tx: &mut Tx) -> bool {
        if self.id != run.id || self.segment != run.segment {
            return false;
        }
        let before = self.shown;
        if run.state != "running" || !visible || self.reduced.get() {
            self.shown = run.text.len();
            self.chunks.clear();
        } else {
            self.advance(&run.text, now);
        }
        if !self.chunks.is_empty() {
            tx.wake_after(Duration::from_millis(16));
        }
        before != self.shown
    }

    pub fn text<'a>(&self, run: &'a Run) -> &'a str {
        if self.id == run.id && self.segment == run.segment {
            run.text.get(..self.shown).unwrap_or(&run.text)
        } else {
            &run.text
        }
    }
}
