//! The heap: the values that `SharedPtr`, `SyncSharedPtr`, `WeakPtr`, `CheckedPtr` and provided
//! capabilities point to, each with its counts.

use crate::value::{Caps, CellId, Value};
use types::Ty;

#[derive(Debug)]
pub struct Cell {
    /// Empty while `take` has the value, and after the last handle.
    pub value: Value,
    pub ty: Ty,
    pub strong: u32,
    pub weak: u32,
    /// How many `CheckedPtr.read` look at the value.
    pub readers: u32,
}

#[derive(Debug, Default)]
pub struct Heap {
    cells: Vec<Option<Cell>>,
    free: Vec<CellId>,
    /// How many cells are never given back, because a panic about a borrowed
    /// implementation left them.
    pub left_behind: usize,
}

impl Drop for Heap {
    fn drop(&mut self) {
        let left = self.cells.drain(..).flatten();
        crate::value::free(left.map(|c| c.value).collect());
    }
}

impl Heap {
    /// A new cell with one handle.
    pub fn add(&mut self, value: Value, ty: Ty) -> CellId {
        let cell = Some(Cell {
            value,
            ty,
            strong: 1,
            weak: 0,
            readers: 0,
        });
        match self.free.pop() {
            Some(id) => {
                self.cells[id as usize] = cell;
                id
            }
            None => {
                self.cells.push(cell);
                self.cells.len() as u32 - 1
            }
        }
    }

    pub fn get(&self, id: CellId) -> Option<&Cell> {
        self.cells.get(id as usize)?.as_ref()
    }

    pub fn get_mut(&mut self, id: CellId) -> Option<&mut Cell> {
        self.cells.get_mut(id as usize)?.as_mut()
    }

    pub fn retain(&mut self, id: CellId) {
        if let Some(c) = self.get_mut(id) {
            c.strong += 1;
        }
    }

    /// Gives up one handle; returns the value when it was the last one.
    pub fn release(&mut self, id: CellId) -> Option<(Value, Ty)> {
        let c = self.get_mut(id)?;
        c.strong -= 1;
        if c.strong > 0 {
            return None;
        }
        let out = (std::mem::take(&mut c.value), c.ty);
        self.sweep(id);
        Some(out)
    }

    pub fn release_weak(&mut self, id: CellId) {
        if let Some(c) = self.get_mut(id) {
            c.weak -= 1;
        }
        self.sweep(id);
    }

    fn sweep(&mut self, id: CellId) {
        if self.get(id).is_some_and(|c| c.strong == 0 && c.weak == 0) {
            self.cells[id as usize] = None;
            self.free.push(id);
        }
    }

    /// Counts one more keeper of each implementation in `caps`, and returns
    /// how many steps that counts for: a program can have thousands.
    #[must_use]
    pub fn retain_caps(&mut self, caps: &Caps) -> u64 {
        let mut at = caps.as_ref();
        let mut n = 0;
        while let Some(c) = at {
            n += 1;
            if let Some((_, id)) = c.by {
                self.retain(id);
            }
            at = c.next.as_ref();
        }
        n / 32
    }

    /// How many cells are in use.
    pub fn len(&self) -> usize {
        self.cells.len() - self.free.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
