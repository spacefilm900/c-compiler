//! The experimental own back end (PLAN.md step 18,
//! docs/BACKEND_DESIGN.md).
//!
//! Milestone M0 reads the LLVM IR text hcc writes into BIR
//! ([`reader::read_module`]), checks it ([`verify::verify_module`]) and
//! prints it back ([`printer::print_module`]). Clang compiling the printed
//! text and the test programs still passing is the M0 gate. Code
//! generation starts at M1.

pub mod bir;
pub mod layout;
mod lex;
pub mod printer;
pub mod reader;
mod reader_func;
pub mod verify;

/// Read `ir` into BIR, check it and print it back as LLVM IR text.
pub fn roundtrip(ir: &str) -> Result<String, String> {
    let module = reader::read_module(ir)?;
    verify::verify_module(&module)?;
    printer::print_module(&module)
}

#[cfg(test)]
mod tests;
