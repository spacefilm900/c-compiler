//! The experimental own back end (PLAN.md step 18,
//! docs/BACKEND_DESIGN.md).
//!
//! Milestone M0 reads the LLVM IR text hcc writes into BIR
//! ([`reader::read_module`]), checks it ([`verify::verify_module`]) and
//! prints it back ([`printer::print_module`]). Clang compiling the printed
//! text and the test programs still passing is the M0 gate.
//!
//! From milestone M1, [`compile`] turns the same BIR into x86-64 assembly
//! for the GNU assembler: [`frame`] gives every value a stack slot
//! (spill-everything), [`isel`] expands each operation into a fixed
//! instruction pattern, and [`emit`] adds the module's directives. The
//! system C compiler driver assembles and links the result
//! (`src/link.rs`).
//!
//! From milestone M7, [`compile_with`] first runs the optimisations in
//! [`opt`] (constant folding and dead-code removal) at `-O1` and above.

pub mod addr;
pub mod atomic;
pub mod bir;
pub mod blockorder;
pub mod call;
pub mod data;
pub mod direct;
pub mod edges;
pub mod emit;
pub mod fasthash;
pub mod fp;
pub mod fpo;
pub mod frame;
pub mod intrin;
pub mod isel;
pub mod layout;
mod lex;
pub mod memops;
pub mod o0_track;
pub mod opt;
pub mod peephole;
pub mod phase;
pub mod printer;
pub mod reader;
mod reader_func;
pub mod regalloc;
pub mod slot_order;
pub mod stack;
pub mod switch;
pub mod verify;
pub mod wide;

/// Read `ir` into BIR, check it and print it back as LLVM IR text.
pub fn roundtrip(ir: &str) -> Result<String, String> {
    let module = reader::read_module(ir)?;
    verify::verify_module(&module)?;
    printer::print_module(&module)
}

/// Read `ir`, check it and generate x86-64 Linux assembly (AT&T syntax)
/// with the spill-everything baseline and no optimisation (`-O0`).
pub fn compile(ir: &str) -> Result<String, String> {
    compile_with(ir, opt::Passes::NONE)
}

/// [`compile`], running the optimisations in `passes` on the BIR first
/// (`-O1` and above run [`opt::Passes::ALL`]).
pub fn compile_with(ir: &str, passes: opt::Passes) -> Result<String, String> {
    let mut module = phase::time("front/read", || reader::read_module(ir))?;
    phase::time("front/verify", || verify::verify_module(&module))?;
    phase::time("opt", || opt::run(&mut module, passes))?;
    phase::time("emit", || emit::module(&module, passes))
}

#[cfg(test)]
mod codegen_tests;
#[cfg(test)]
mod scaling_tests;
#[cfg(test)]
mod tests;
