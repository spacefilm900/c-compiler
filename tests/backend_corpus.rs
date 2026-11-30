//! Round-trip a directory of LLVM IR files through the own back end's
//! reader, verifier and printer (docs/BACKEND_DESIGN.md, section 13).
//!
//! Ignored by default. Run with
//! `HCC_RT_CORPUS=DIR [HCC_RT_OUT=DIR] cargo test --release --test
//! backend_corpus -- --ignored`; every `.ll` file under `DIR` must read,
//! and with `HCC_RT_OUT` the printed text is written there under the same
//! name for building with Clang.

use std::fs;
use std::path::Path;

#[test]
#[ignore]
fn corpus_round_trips() {
    let Ok(dir) = std::env::var("HCC_RT_CORPUS") else {
        eprintln!("HCC_RT_CORPUS is not set; nothing to do");
        return;
    };
    let out = std::env::var("HCC_RT_OUT").ok();
    let mut failures = Vec::new();
    let mut count = 0;
    let mut entries: Vec<_> = fs::read_dir(&dir)
        .expect("corpus directory")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "ll"))
        .collect();
    entries.sort();
    for path in entries {
        count += 1;
        let text = fs::read_to_string(&path).expect("read");
        match hcc::backend::roundtrip(&text) {
            Ok(printed) => {
                if let Some(out) = &out {
                    let name = path.file_name().expect("name");
                    fs::write(Path::new(out).join(name), printed).expect("write");
                }
            }
            Err(message) => failures.push(format!("{}: {message}", path.display())),
        }
    }
    for failure in &failures {
        eprintln!("{failure}");
    }
    eprintln!("{count} files, {} failed", failures.len());
    assert!(failures.is_empty());
}
