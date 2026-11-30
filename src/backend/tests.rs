//! Unit tests for the M0 reader, verifier and printer.

use super::bir::*;
use super::reader::read_module;
use super::verify::{dominators, predecessors, verify_function};
use super::{printer::print_module, roundtrip};

const HEAD: &str = "target datalayout = \"e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128\"\ntarget triple = \"x86_64-pc-linux-gnu\"\n";

fn module(body: &str) -> Module {
    read_module(&format!("{HEAD}{body}")).unwrap_or_else(|e| panic!("{e}"))
}

fn error(body: &str) -> String {
    read_module(&format!("{HEAD}{body}")).expect_err("should be rejected")
}

#[test]
fn reads_and_prints_a_simple_function() {
    let text = roundtrip(&format!(
        "{HEAD}define i32 @add(i32 %a, i32 %b) {{\nentry:\n  %t = add nsw i32 %a, %b\n  ret i32 %t\n}}\n"
    ))
    .expect("round trip");
    assert!(
        text.contains("define i32 @add(i32 %r0, i32 %r1) {"),
        "{text}"
    );
    assert!(text.contains("%r2 = add i32 %r0, %r1"), "{text}");
    assert!(text.contains("ret i32 %r2"), "{text}");
}

#[test]
fn gep_becomes_byte_offsets() {
    let m = module(
        "%struct.S = type { i8, i32, [4 x i16] }\n\
         define ptr @f(ptr %p, i64 %i) {\nentry:\n  \
         %q = getelementptr inbounds %struct.S, ptr %p, i64 1, i32 2, i64 %i\n  ret ptr %q\n}\n",
    );
    let insts = &m.funcs[0].blocks[0].insts;
    assert_eq!(insts.len(), 2);
    match &insts[0].op {
        Op::PtrIndex { scale, .. } => assert_eq!(*scale, 2),
        other => panic!("{other:?}"),
    }
    // sizeof(S) = 16, offsetof(S, field 2) = 8.
    assert_eq!(
        insts[1].op,
        Op::PtrOff {
            base: Val::Reg(insts[0].def.expect("def")),
            offset: 24
        }
    );
}

#[test]
fn blocks_keep_definition_order_and_phis_may_look_ahead() {
    let err = error(
        "define i32 @f(i1 %c) {\nentry:\n  br i1 %c, label %L2, label %L1\nL1:\n  br label %L2\n\
         L2:\n  %v = phi i32 [ 1, %entry ], [ %w, %L1 ]\n  ret i32 %v\n}\n",
    );
    assert!(err.contains("never defined"), "{err}");
    let m = module(
        "define i32 @f(i1 %c) {\nentry:\n  br i1 %c, label %L2, label %L1\nL1:\n  %w = add i32 2, 3\n  br label %L2\n\
         L2:\n  %v = phi i32 [ 1, %entry ], [ %w, %L1 ]\n  ret i32 %v\n}\n",
    );
    let names: Vec<&str> = m.funcs[0].blocks.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["entry", "L1", "L2"]);
    assert_eq!(
        m.funcs[0].blocks[0].term,
        Term::CondBr(Val::Reg(VReg(0)), BlockId(2), BlockId(1))
    );
    verify_function(&m.funcs[0]).expect("valid");
}

#[test]
fn a_loop_phi_may_use_its_back_edge_value() {
    let m = module(
        "define void @f() {\nentry:\n  br label %L1\nL1:\n  %i = phi i32 [ 0, %entry ], [ %n, %L1 ]\n  \
         %n = add i32 %i, 1\n  %c = icmp slt i32 %n, 10\n  br i1 %c, label %L1, label %L2\nL2:\n  ret void\n}\n",
    );
    verify_function(&m.funcs[0]).expect("valid SSA");
}

#[test]
fn verifier_rejects_a_use_not_dominated_by_its_definition() {
    let m = module(
        "define i32 @f(i1 %c) {\nentry:\n  br i1 %c, label %L1, label %L2\nL1:\n  %w = add i32 2, 3\n  br label %L2\n\
         L2:\n  ret i32 %w\n}\n",
    );
    let err = verify_function(&m.funcs[0]).expect_err("not dominated");
    assert!(err.contains("not dominated"), "{err}");
}

#[test]
fn verifier_rejects_a_phi_missing_a_predecessor() {
    let m = module(
        "define i32 @f(i1 %c) {\nentry:\n  br i1 %c, label %L1, label %L2\nL1:\n  br label %L2\n\
         L2:\n  %v = phi i32 [ 1, %entry ]\n  ret i32 %v\n}\n",
    );
    let err = verify_function(&m.funcs[0]).expect_err("missing incoming");
    assert!(err.contains("predecessors"), "{err}");
}

#[test]
fn dominators_of_a_diamond() {
    let m = module(
        "define void @f(i1 %c) {\nentry:\n  br i1 %c, label %A, label %B\nA:\n  br label %J\nB:\n  br label %J\n\
         J:\n  ret void\n}\n",
    );
    let f = &m.funcs[0];
    let idom = dominators(f, &predecessors(f));
    assert_eq!(
        idom,
        [
            Some(BlockId(0)),
            Some(BlockId(0)),
            Some(BlockId(0)),
            Some(BlockId(0))
        ]
    );
}

#[test]
fn globals_become_bytes_and_relocations() {
    let m = module(
        "@x = global i32 7, align 4\n\
         @t = internal global { i32, ptr, i32 } { i32 1, ptr getelementptr (i8, ptr @x, i64 2), i32 -1 }, align 8\n",
    );
    let t = &m.globals[1];
    let data = t.init.as_ref().expect("init");
    assert_eq!(data.size, 24);
    assert_eq!(&data.bytes[0..4], &[1, 0, 0, 0]);
    assert_eq!(&data.bytes[16..20], &[0xff; 4]);
    assert_eq!(data.bytes.len(), 20, "the zero tail is not stored");
    assert_eq!(
        data.relocs,
        [Reloc {
            offset: 8,
            width: 8,
            target: RelocTarget::Sym("x".into()),
            addend: 2
        }]
    );
    let text = print_module(&m).expect("print");
    assert!(
        text.contains("@t = internal global <{ [8 x i8], ptr, [4 x i8], [4 x i8] }> <{ [8 x i8] c\"\\01\\00\\00\\00\\00\\00\\00\\00\", ptr getelementptr (i8, ptr @x, i64 2), [4 x i8] c\"\\FF\\FF\\FF\\FF\", [4 x i8] zeroinitializer }>, align 8"),
        "{text}"
    );
}

#[test]
fn zero_filled_globals_stay_compact() {
    let m = module(
        "@big = global [1073741824 x i8] zeroinitializer, align 16\n\
         @tail = global { i32, [1048576 x i8] } { i32 5, [1048576 x i8] zeroinitializer }, align 4\n",
    );
    let big = m.globals[0].init.as_ref().expect("init");
    assert_eq!((big.size, big.bytes.len()), (1 << 30, 0));
    let tail = m.globals[1].init.as_ref().expect("init");
    assert_eq!((tail.size, tail.bytes.len()), (1048580, 4));
    let text = print_module(&m).expect("print");
    assert!(
        text.contains("@big = global [1073741824 x i8] zeroinitializer, align 16"),
        "{text}"
    );
    assert!(
        text.contains(
            "@tail = global <{ [4 x i8], [1048576 x i8] }> \
             <{ [4 x i8] c\"\\05\\00\\00\\00\", [1048576 x i8] zeroinitializer }>, align 4"
        ),
        "{text}"
    );
}

#[test]
fn initializers_must_match_their_types() {
    let err = error("@x = global [1 x i8] c\"AB\"\n");
    assert!(
        err.starts_with("line 3:") && err.contains("2 bytes"),
        "{err}"
    );
    let err = error("@x = global [2 x i32] [i32 1, i32 2, i32 3]\n");
    assert!(err.contains("more than 2 elements"), "{err}");
    let err = error("@x = global [3 x i32] [i32 1, i32 2]\n");
    assert!(err.contains("2 elements in a constant of 3"), "{err}");
    let err = error("@x = global { i32, i8 } { i32 1 }\n");
    assert!(err.contains("1 fields in a constant of 2"), "{err}");
    let err = error("@x = global { i32, i8 } { i64 1, i8 2 }\n");
    assert!(err.contains("where"), "{err}");
    let err = error("@x = global i8 inttoptr (i64 16961 to ptr)\n");
    assert!(
        err.starts_with("line 3:") && err.contains("for type Int(8)"),
        "{err}"
    );
    let err = error("@x = global i64 <float 1.0, float 2.0>\n");
    assert!(err.contains("for type Int(64)"), "{err}");
    let err = error("@x = global i8 ptrtoint (ptr @x to i64)\n");
    assert!(err.contains("ptrtoint to Int(64)"), "{err}");
    let err = error("@x = global i32 @x\n");
    assert!(err.contains("for type Int(32)"), "{err}");
    let err = error("@x = global ptr 1.0\n");
    assert!(err.contains("for type Ptr"), "{err}");
    let err = error("%A = type { i32 }\n%B = type { i32 }\n@x = global [1 x %A] [%B { i32 1 }]\n");
    assert!(err.contains("where"), "{err}");
    module(
        "%A = type { i32 }\n%S = type { %A, [1 x %A] }\n\
         @x = global %S { %A { i32 1 }, [1 x %A] [%A { i32 2 }] }\n",
    );
    module("@x = global <2 x float> <float 1.0, float 2.0>\n@y = global i32 ptrtoint (ptr @x to i32)\n");
}

#[test]
fn constants_print_in_llvm_form() {
    let text = roundtrip(&format!(
        "{HEAD}define void @f(ptr %p) {{\nentry:\n  store float 1.5, ptr %p, align 4\n  \
         store x86_fp80 0xK3FFF8000000000000000, ptr %p, align 16\n  store i8 -1, ptr %p, align 1\n  \
         store i1 true, ptr %p, align 1\n  fence syncscope(\"singlethread\") seq_cst\n  ret void\n}}\n"
    ))
    .expect("round trip");
    assert!(text.contains("store float 0x3FF8000000000000"), "{text}");
    assert!(
        text.contains("store x86_fp80 0xK3FFF8000000000000000"),
        "{text}"
    );
    assert!(text.contains("store i8 -1"), "{text}");
    assert!(text.contains("store i1 true"), "{text}");
    assert!(
        text.contains("fence syncscope(\"singlethread\") seq_cst"),
        "{text}"
    );
}

#[test]
fn aggregate_zero_store_becomes_memzero() {
    let m = module(
        "define void @f(ptr %p) {\nentry:\n  store [3 x i32] zeroinitializer, ptr %p, align 4\n  ret void\n}\n",
    );
    assert!(matches!(
        m.funcs[0].blocks[0].insts[0].op,
        Op::MemZero {
            size: 12,
            align: 4,
            ..
        }
    ));
}

#[test]
fn unsupported_constructs_name_themselves_and_their_line() {
    let err = error("define void @f() {\nentry:\n  %x = freeze i32 0\n  ret void\n}\n");
    assert!(
        err.starts_with("line 5:") && err.contains("'freeze'"),
        "{err}"
    );
    let err = read_module("target triple = \"aarch64-linux-gnu\"\n").expect_err("target");
    assert!(err.contains("x86-64 Linux"), "{err}");
    let err = error("$c = comdat any\n");
    assert!(err.contains("COMDAT"), "{err}");
    let err = error("define void @f() {\nentry:\n  br label %nowhere\n}\n");
    assert!(err.contains("never defined"), "{err}");
}

#[test]
fn i256_constants_are_limited_to_128_bits() {
    module("define i256 @f() {\nentry:\n  %a = shl i256 1, 128\n  %b = sub i256 %a, -1\n  ret i256 %b\n}\n");
    let err = error(
        "define i256 @f() {\nentry:\n  ret i256 340282366920938463463374607431768211455\n}\n",
    );
    assert!(err.contains("128-bit range"), "{err}");
}

#[test]
fn calls_keep_signatures_attributes_and_asm() {
    let text = roundtrip(&format!(
        "{HEAD}%struct.B = type {{ [5 x i64] }}\ndeclare i32 @printf(ptr, ...)\n\
         declare void @take(ptr byval(%struct.B) align 8)\n\
         define void @f(ptr %p) {{\nentry:\n  %r = call i32 (ptr, ...) @printf(ptr %p, double 1.0)\n  \
         call void @take(ptr byval(%struct.B) align 8 %p)\n  call void asm sideeffect \"nop $$0\", \"~{{memory}}\"()\n  \
         ret void\n}}\n"
    ))
    .expect("round trip");
    assert!(
        text.contains("call i32 (ptr, ...) @printf(ptr %r0, double 0x3FF0000000000000)"),
        "{text}"
    );
    assert!(
        text.contains("declare void @take(ptr byval([40 x i8]) align 8)"),
        "{text}"
    );
    assert!(
        text.contains("call void @take(ptr byval([40 x i8]) align 8 %r0)"),
        "{text}"
    );
    assert!(
        text.contains("asm sideeffect \"nop $$0\", \"~{memory}\"()"),
        "{text}"
    );
}
