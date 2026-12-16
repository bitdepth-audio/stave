//! A block's preallocated, frame-sorted list of timed items (parameter
//! changes, notes or expression), cut into the windows a plugin is run in.

use stave_core::Event;
use stave_host::realtime::{Expression, ParamChange};

/// Something at a frame of a block.
pub trait Timed: Copy {
    fn frame(&self) -> usize;
    /// The same item `by` frames earlier.
    fn earlier(self, by: usize) -> Self;
}

impl Timed for ParamChange {
    fn frame(&self) -> usize {
        self.frame as usize
    }
    fn earlier(self, by: usize) -> Self {
        Self {
            frame: self.frame - by as u32,
            ..self
        }
    }
}

impl Timed for Expression {
    fn frame(&self) -> usize {
        self.frame as usize
    }
    fn earlier(self, by: usize) -> Self {
        Self {
            frame: self.frame - by as u32,
            ..self
        }
    }
}

impl Timed for Event {
    fn frame(&self) -> usize {
        self.frame
    }
    fn earlier(self, by: usize) -> Self {
        Self {
            frame: self.frame - by,
            ..self
        }
    }
}

/// Items kept sorted by frame, equal frames in push order (a later push
/// at the same frame wins). Capacity is reserved off the audio thread;
/// a push past it is dropped, never allocated for.
pub struct Timeline<T> {
    items: Vec<T>,
    window: Vec<T>,
    capacity: usize,
}

impl<T: Timed> Timeline<T> {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            window: Vec::new(),
            capacity: 0,
        }
    }

    /// Room for `capacity` items. Allocates: call off the audio thread.
    pub fn reserve(&mut self, capacity: usize) {
        self.capacity = capacity;
        self.items
            .reserve(capacity.saturating_sub(self.items.len()));
        self.window
            .reserve(capacity.saturating_sub(self.window.len()));
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Insert `item` after every item at or before its frame.
    pub fn push(&mut self, item: T) {
        if self.items.len() >= self.capacity {
            return;
        }
        let at = self
            .items
            .iter()
            .rposition(|i| i.frame() <= item.frame())
            .map_or(0, |i| i + 1);
        self.items.insert(at, item);
    }

    /// The items in `start..end`, framed from `start`.
    pub fn window(&mut self, start: usize, end: usize) -> &[T] {
        if self.items.is_empty() {
            return &[];
        }
        let lo = if start == 0 {
            0
        } else {
            self.items.partition_point(|i| i.frame() < start)
        };
        let hi = self.items.partition_point(|i| i.frame() < end);
        if start == 0 {
            return &self.items[lo..hi];
        }
        self.window.clear();
        self.window
            .extend(self.items[lo..hi].iter().map(|i| i.earlier(start)));
        &self.window
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_stably_windows_and_drops_past_capacity() {
        let mut t = Timeline::new();
        t.reserve(4);
        for (frame, index) in [(40, 0), (3, 1), (40, 2), (70, 3), (90, 4)] {
            t.push(ParamChange::new(frame, index, 0.0));
        }
        let first: Vec<(u32, u32)> = t.window(0, 64).iter().map(|c| (c.frame, c.index)).collect();
        assert_eq!(first, [(3, 1), (40, 0), (40, 2)]);
        let second: Vec<(u32, u32)> = t
            .window(64, 128)
            .iter()
            .map(|c| (c.frame, c.index))
            .collect();
        assert_eq!(second, [(6, 3)]);
    }
}
