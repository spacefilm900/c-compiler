//! `switch` at `-O1` (milestone M15, docs/BACKEND_DESIGN.md).
//!
//! A dense `switch` jumps through a table of 32-bit offsets after one
//! unsigned range check; a sparse one with many cases searches a
//! balanced tree of compares; a short one keeps the chain of compares in
//! [`super::isel`]. The table sits in the function's own section right
//! after the indirect jump, and each entry is the distance from the table
//! to its target (`.long target - table`, GNU `as` manual, "Expressions"),
//! so it needs no relocation and stays position-independent wherever the
//! function is linked. `-O0` keeps the chain of compares.

use super::bir::*;
use super::edges::EdgeMoves;
use super::isel::{signed_imm, suffix, Gen, Reg};

/// Fewest cases for a table or a tree.
const MIN_TABLE_CASES: usize = 4;
const MIN_TREE_CASES: usize = 6;
/// A table is used when it has at most this many entries per case...
const TABLE_DENSITY: u128 = 3;
/// ...and at most this many entries.
const MAX_TABLE: u128 = 4096;
/// Tree leaves with at most this many cases compare them in turn.
const LEAF_CASES: usize = 3;

/// How a `switch` with these zero-extended case values is lowered.
#[derive(Debug, PartialEq, Eq)]
pub enum Shape {
    Chain,
    Table { min: u64, len: u64 },
    Tree,
}

/// Choose the shape for sorted, distinct zero-extended `keys`.
pub fn shape(keys: &[u64]) -> Shape {
    let n = keys.len();
    if n >= MIN_TABLE_CASES {
        let (min, max) = (keys[0], keys[n - 1]);
        let len = u128::from(max - min) + 1;
        if len <= TABLE_DENSITY * n as u128 && len <= MAX_TABLE {
            return Shape::Table {
                min,
                len: len as u64,
            };
        }
    }
    if n >= MIN_TREE_CASES {
        Shape::Tree
    } else {
        Shape::Chain
    }
}

impl Gen<'_> {
    /// Lower `switch` as a table or a tree, or return `false` for the
    /// chain of compares. `value` is the operand already in a register
    /// (its name at the type's width); `%rax`, `%rcx`, `%r10` and `%r11`
    /// are free here except for `value` itself.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn switch_shaped(
        &mut self,
        ty: &Ty,
        value: Reg,
        default: BlockId,
        cases: &[(u128, BlockId)],
        moves: &[EdgeMoves],
        tramps: &mut Vec<(String, BlockId)>,
    ) -> Result<bool, String> {
        let bytes: u32 = match ty {
            Ty::Int(8) => 1,
            Ty::Int(16) => 2,
            Ty::Int(32) => 4,
            Ty::Int(64) => 8,
            _ => return Ok(false),
        };
        let mask = if bytes == 8 {
            u64::MAX
        } else {
            (1u64 << (8 * bytes)) - 1
        };
        let mut sorted: Vec<(u64, BlockId)> = cases
            .iter()
            .map(|(v, to)| (*v as u64 & mask, *to))
            .collect();
        sorted.sort_by_key(|(k, _)| *k);
        sorted.dedup_by_key(|(k, _)| *k);
        if sorted.len() != cases.len() {
            return Ok(false);
        }
        let keys: Vec<u64> = sorted.iter().map(|(k, _)| *k).collect();
        match shape(&keys) {
            Shape::Chain => Ok(false),
            Shape::Table { min, len } => {
                let def = self.target(default, moves, tramps);
                // The index, zero-extended to 64 bits, minus the lowest
                // case: anything outside [0, len) is the default.
                let v = value.name(bytes);
                match bytes {
                    8 => self.ins(&format!("movq {v}, %rax")),
                    4 => self.ins(&format!("movl {v}, %eax")),
                    2 => self.ins(&format!("movzwl {v}, %eax")),
                    _ => self.ins(&format!("movzbl {v}, %eax")),
                }
                if min != 0 {
                    let m = min as i64;
                    if i32::try_from(m).is_ok() {
                        self.ins(&format!("subq ${m}, %rax"));
                    } else {
                        self.ins(&format!("movabsq ${m}, %rcx"));
                        self.ins("subq %rcx, %rax");
                    }
                }
                self.ins(&format!("cmpq ${}, %rax", len - 1));
                self.ins(&format!("ja {def}"));
                let table = self.label();
                self.ins(&format!("leaq {table}(%rip), %rcx"));
                self.ins("movslq (%rcx,%rax,4), %rax");
                self.ins("addq %rcx, %rax");
                self.ins("jmp *%rax");
                let mut entries = vec![def.clone(); len as usize];
                for (k, to) in &sorted {
                    entries[(k - min) as usize] = self.target(*to, moves, tramps);
                }
                self.ins(".p2align 2");
                self.line(&format!("{table}:"));
                for e in entries {
                    self.ins(&format!(".long {e}-{table}"));
                }
                Ok(true)
            }
            Shape::Tree => {
                let def = self.target(default, moves, tramps);
                let mut labels = Vec::with_capacity(sorted.len());
                for (_, to) in &sorted {
                    labels.push(self.target(*to, moves, tramps));
                }
                let keyed: Vec<(i64, String)> = sorted
                    .iter()
                    .zip(labels)
                    .map(|((k, _), l)| (signed_imm(u128::from(*k), bytes), l))
                    .collect();
                self.switch_tree(bytes, value, &keyed, &def);
                Ok(true)
            }
        }
    }

    /// Compare against the middle case: equal jumps there, above searches
    /// the upper half, below falls into the lower half. Keys are in
    /// unsigned order, so the conditions are unsigned (`ja`).
    fn switch_tree(&mut self, bytes: u32, value: Reg, keys: &[(i64, String)], default: &str) {
        let s = suffix(bytes);
        let v = value.name(bytes);
        let cmp = |g: &mut Self, k: i64| {
            if i32::try_from(k).is_ok() {
                g.ins(&format!("cmp{s} ${k}, {v}"));
            } else {
                g.ins(&format!("movabsq ${k}, %rcx"));
                g.ins(&format!("cmpq %rcx, {v}"));
            }
        };
        if keys.len() <= LEAF_CASES {
            for (k, label) in keys {
                cmp(self, *k);
                self.ins(&format!("je {label}"));
            }
            self.ins(&format!("jmp {default}"));
            return;
        }
        let mid = keys.len() / 2;
        let upper = self.label();
        cmp(self, keys[mid].0);
        self.ins(&format!("je {}", keys[mid].1));
        self.ins(&format!("ja {upper}"));
        self.switch_tree(bytes, value, &keys[..mid], default);
        self.line(&format!("{upper}:"));
        self.switch_tree(bytes, value, &keys[mid + 1..], default);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes() {
        assert_eq!(shape(&[1, 2, 3]), Shape::Chain);
        assert_eq!(shape(&[0, 1, 2, 3]), Shape::Table { min: 0, len: 4 });
        assert_eq!(shape(&[10, 12, 14, 21]), Shape::Table { min: 10, len: 12 });
        assert_eq!(shape(&[10, 12, 14, 22]), Shape::Chain);
        assert_eq!(
            shape(&[1, 100, 1000, 10_000, 100_000, 1_000_000]),
            Shape::Tree
        );
        assert_eq!(shape(&[0, u64::MAX - 1, u64::MAX]), Shape::Chain);
        assert_eq!(
            shape(&[0, 1, 2, 3, 4, u64::MAX]),
            Shape::Tree,
            "the span does not overflow"
        );
    }
}
