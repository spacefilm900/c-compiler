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

pub mod atomic;
pub mod bir;
pub mod call;
pub mod data;
pub mod emit;
pub mod fp;
pub mod frame;
pub mod intrin;
pub mod isel;
pub mod layout;
mod lex;
pub mod printer;
pub mod reader;
mod reader_func;
pub mod stack;
pub mod verify;
pub mod wide;

/// Read `ir` into BIR, check it and print it back as LLVM IR text.
pub fn roundtrip(ir: &str) -> Result<String, String> {
    let module = reader::read_module(ir)?;
    verify::verify_module(&module)?;
    printer::print_module(&module)
}

/// Read `ir`, check it and generate x86-64 Linux assembly (AT&T syntax).
pub fn compile(ir: &str) -> Result<String, String> {
    let module = reader::read_module(ir)?;
    verify::verify_module(&module)?;
    emit::module(&module)
}

#[cfg(test)]
mod codegen_tests;
#[cfg(test)]
mod tests;
