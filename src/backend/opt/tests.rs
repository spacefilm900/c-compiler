//! Unit tests for the optimisations: BIR before and after each pass.

use std::collections::HashSet;

use super::super::bir::*;
use super::super::printer::print_module;
use super::super::reader::read_module;
use super::super::verify::verify_module;
use super::{constfold, dce, run, simplify, Passes};

const HEAD: &str = "target datalayout = \"e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128\"\ntarget triple = \"x86_64-pc-linux-gnu\"\n";

fn module(body: &str) -> Module {
    let m = read_module(&format!("{HEAD}{body}")).unwrap_or_else(|e| panic!("{e}"));
    verify_module(&m).unwrap_or_else(|e| panic!("{e}"));
    m
}

/// The module after `passes`, printed.
fn after(body: &str, passes: Passes) -> String {
    let mut m = module(body);
    run(&mut m, passes).unwrap_or_else(|e| panic!("{e}"));
    print_module(&m).unwrap_or_else(|e| panic!("{e}"))
}

fn folded(body: &str) -> String {
    after(body, Passes::ALL)
}

/// The single returned value of `@f` after both passes, for an operation
/// on constants written as `ret TY OPERATION`.
fn ret_of(ty: &str, op: &str) -> String {
    let text = folded(&format!(
        "define {ty} @f() {{\nentry:\n  %t = {op}\n  ret {ty} %t\n}}\n"
    ));
    let line = text
        .lines()
        .find(|l| l.trim_start().starts_with("ret "))
        .unwrap_or_else(|| panic!("no ret in\n{text}"));
    line.trim().to_string()
}

#[test]
fn levels_and_pass_lists() {
    assert_eq!(Passes::for_level(0), Passes::NONE);
    assert_eq!(Passes::for_level(1), Passes::O1);
    assert_eq!(Passes::for_level(2), Passes::O2);
    assert_eq!(Passes::for_level(3), Passes::O2);
    assert_eq!(Passes::parse("none"), Ok(Passes::NONE));
    assert_eq!(Passes::parse("o1"), Ok(Passes::O1));
    assert_eq!(Passes::parse("o2"), Ok(Passes::O2));
    assert_eq!(Passes::parse("all"), Ok(Passes::ALL));
    assert_eq!(
        Passes::parse("dce"),
        Ok(Passes {
            constfold: false,
            dce: true,
            ..Passes::NONE
        })
    );
    assert_eq!(
        Passes::parse(
            "dispatch,sra,mem2reg,constfold,simplify,branch,dce,gvn,loadelim,licm,ivsr,inline,regalloc,align,layout"
        ),
        Ok(Passes::O1)
    );
    assert_eq!(
        Passes::parse(
            "dispatch,sra,sroa_o2,mem2reg,constfold,simplify,known_bits_o2,branch,dce,gvn,gvn_o2,loadelim,dse,licm,alias_o2,base_hoist_o2,spec_licm_o2,hoist_addr_pin_o2,ivsr,loop_idiom,fill_nest_o2,memfill64_loop_o2,periodic_fill_o2,cmov_o2,rip_global_o2,got_addr_o2,loop_unroll,unroll_iv_o2,inline,inline_o2,inline_leaf_o2,inline_o2_ext,scalar_prom_o2,tailcall,addr_fold_o2,addr_chain_o2,mem_alu_o2,regalloc,regalloc_o2,short_temp_hint_o2,use_def_slots_o2,leaf_frame_o2,lea_fold_labels_o2,lea_fold_multi_o2,ret_copy_sink_o2,commute_copy_o2,align,align_o2,layout"
        ),
        Ok(Passes::O2)
    );
    assert!(Passes::parse("foo").unwrap_err().contains("unknown"));
    assert_eq!(
        Passes::parse("inline"),
        Ok(Passes {
            inlining: true,
            ..Passes::NONE
        })
    );
    assert_eq!(
        Passes::parse("inline_o2,tailcall,addr_fold_o2,regalloc_o2"),
        Ok(Passes {
            inline_o2: true,
            tailcall: true,
            addr_fold_o2: true,
            regalloc_o2: true,
            ..Passes::NONE
        })
    );
    for mixed in [
        "none,dce",
        "o1,dce",
        "o2,dce",
        "all,dce",
        "dce,none",
        "constfold,all",
    ] {
        assert!(
            Passes::parse(mixed).unwrap_err().contains("stands alone"),
            "{mixed}"
        );
    }
}

#[test]
fn o0_changes_nothing() {
    let body = "define i32 @f() {\nentry:\n  %t = add i32 2, 3\n  ret i32 %t\n}\n";
    let before = print_module(&module(body)).unwrap();
    assert_eq!(after(body, Passes::NONE), before);
}

#[test]
fn integer_arithmetic_wraps_at_the_width() {
    assert_eq!(ret_of("i32", "add i32 2, 3"), "ret i32 5");
    assert_eq!(ret_of("i8", "add i8 200, 100"), "ret i8 44");
    assert_eq!(ret_of("i32", "sub i32 0, 1"), "ret i32 -1");
    assert_eq!(ret_of("i16", "mul i16 300, 300"), "ret i16 24464");
    assert_eq!(ret_of("i64", "mul i64 4294967296, 4294967296"), "ret i64 0");
    assert_eq!(ret_of("i32", "and i32 12, 10"), "ret i32 8");
    assert_eq!(ret_of("i32", "or i32 12, 10"), "ret i32 14");
    assert_eq!(ret_of("i32", "xor i32 12, 10"), "ret i32 6");
}

#[test]
fn shifts_and_divisions() {
    assert_eq!(ret_of("i32", "shl i32 1, 31"), "ret i32 -2147483648");
    assert_eq!(ret_of("i32", "lshr i32 -1, 28"), "ret i32 15");
    assert_eq!(ret_of("i32", "ashr i32 -16, 2"), "ret i32 -4");
    assert_eq!(ret_of("i32", "sdiv i32 -7, 2"), "ret i32 -3");
    assert_eq!(ret_of("i32", "srem i32 -7, 2"), "ret i32 -1");
    assert_eq!(ret_of("i32", "udiv i32 -1, 2"), "ret i32 2147483647");
    assert_eq!(ret_of("i32", "urem i32 7, 4"), "ret i32 3");
}

#[test]
fn poison_and_traps_are_left_to_run_time() {
    for op in [
        "shl i32 1, 32",
        "lshr i32 1, 40",
        "sdiv i32 1, 0",
        "udiv i32 1, 0",
        "srem i32 -2147483648, -1",
        "sdiv i32 -2147483648, -1",
    ] {
        assert_eq!(ret_of("i32", op), "ret i32 %r0", "{op}");
    }
}

#[test]
fn comparisons() {
    assert_eq!(ret_of("i1", "icmp slt i32 -1, 0"), "ret i1 true");
    assert_eq!(ret_of("i1", "icmp ult i32 -1, 0"), "ret i1 false");
    assert_eq!(ret_of("i1", "icmp eq i64 8, 8"), "ret i1 true");
    assert_eq!(ret_of("i1", "icmp sge i8 127, -128"), "ret i1 true");
    assert_eq!(ret_of("i1", "fcmp olt double 1.0, 2.0"), "ret i1 true");
    assert_eq!(ret_of("i1", "fcmp une double 1.0, 1.0"), "ret i1 false");
}

#[test]
fn nan_comparisons_follow_ordered_and_unordered_rules() {
    let nan = "0x7FF8000000000000";
    assert_eq!(
        ret_of("i1", &format!("fcmp oeq double {nan}, 1.0")),
        "ret i1 false"
    );
    assert_eq!(
        ret_of("i1", &format!("fcmp une double {nan}, {nan}")),
        "ret i1 true"
    );
    assert_eq!(
        ret_of("i1", &format!("fcmp uno double {nan}, 1.0")),
        "ret i1 true"
    );
    assert_eq!(ret_of("i1", "fcmp ord double 1.0, 1.0"), "ret i1 true");
}

#[test]
fn conversions() {
    assert_eq!(ret_of("i64", "sext i32 -1 to i64"), "ret i64 -1");
    assert_eq!(ret_of("i64", "zext i32 -1 to i64"), "ret i64 4294967295");
    assert_eq!(ret_of("i8", "trunc i32 257 to i8"), "ret i8 1");
    assert_eq!(ret_of("i32", "zext i1 true to i32"), "ret i32 1");
    assert_eq!(ret_of("i32", "sext i1 true to i32"), "ret i32 -1");
    assert_eq!(ret_of("i32", "fptosi double -2.75 to i32"), "ret i32 -2");
    assert_eq!(ret_of("i32", "fptoui double 3.99 to i32"), "ret i32 3");
    // Out of range is poison: left alone.
    assert_eq!(ret_of("i32", "fptosi double 1.0e10 to i32"), "ret i32 %r0");
    assert_eq!(ret_of("i32", "fptoui double -1.0 to i32"), "ret i32 %r0");
}

#[test]
fn floating_conversions_round_once() {
    // 2^53 + 1 rounds to even as a double; 2^24 + 1 as a float.
    let d = ret_of("double", "sitofp i64 9007199254740993 to double");
    assert!(d.contains("0x4340000000000000"), "{d}");
    let f = ret_of("float", "uitofp i32 16777217 to float");
    assert!(f.contains("0x4170000000000000"), "{f}");
    let t = ret_of("float", "fptrunc double 0x3FB999999999999A to float");
    assert!(t.contains("0x3FB99999A0000000"), "{t}");
}

#[test]
fn ieee_arithmetic_in_the_types_own_precision() {
    let d = ret_of(
        "double",
        "fadd double 0x3FB999999999999A, 0x3FC999999999999A",
    );
    assert!(d.contains("0x3FD3333333333334"), "{d}");
    // In float, 0.1f + 0.2f is 0x3E99999A, exactly 0x3FD3333340000000.
    let f = ret_of("float", "fadd float 0x3FB99999A0000000, 0x3FC99999A0000000");
    assert!(f.contains("0x3FD3333340000000"), "{f}");
    let neg = ret_of("double", "fneg double 0.0");
    assert!(
        neg.contains("-0.0") || neg.contains("0x8000000000000000"),
        "{neg}"
    );
    let rem = ret_of("double", "frem double 7.5, 2.0");
    assert!(
        rem.contains("1.5") || rem.contains("0x3FF8000000000000"),
        "{rem}"
    );
}

#[test]
fn nan_results_and_long_double_are_left_alone() {
    assert_eq!(ret_of("double", "fdiv double 0.0, 0.0"), "ret double %r0");
    assert_eq!(
        ret_of(
            "x86_fp80",
            "fadd x86_fp80 0xK3FFF8000000000000000, 0xK3FFF8000000000000000"
        ),
        "ret x86_fp80 %r0"
    );
    assert_eq!(ret_of("i128", "add i128 1, 2"), "ret i128 %r0");
}

#[test]
fn chains_fold_in_one_go() {
    let text = folded(
        "define i32 @f() {\nentry:\n  %a = mul i32 3, 4\n  %b = add i32 %a, 10\n  \
         %c = shl i32 %b, 2\n  ret i32 %c\n}\n",
    );
    assert!(text.contains("ret i32 88"), "{text}");
    assert!(!text.contains("mul"), "{text}");
}

#[test]
fn constant_branches_become_jumps_and_dead_blocks_go() {
    let text = folded(
        "define i32 @f(i32 %x) {\nentry:\n  %c = icmp ne i32 1, 0\n  br i1 %c, label %yes, label %no\n\
         yes:\n  br label %join\nno:\n  br label %join\njoin:\n  \
         %p = phi i32 [ %x, %yes ], [ 7, %no ]\n  ret i32 %p\n}\n",
    );
    assert!(!text.contains("no:"), "{text}");
    assert!(!text.contains("phi"), "{text}");
    assert!(text.contains("ret i32 %r0"), "{text}");
}

#[test]
fn a_constant_switch_takes_its_case() {
    let text = folded(
        "define i32 @f() {\nentry:\n  switch i32 2, label %d [ i32 1, label %a i32 2, label %b ]\n\
         a:\n  ret i32 10\nb:\n  ret i32 20\nd:\n  ret i32 30\n}\n",
    );
    assert!(text.contains("ret i32 20"), "{text}");
    assert!(
        !text.contains("ret i32 10") && !text.contains("ret i32 30"),
        "{text}"
    );
}

#[test]
fn a_select_on_a_constant_picks_its_side() {
    assert_eq!(ret_of("i32", "select i1 false, i32 1, i32 2"), "ret i32 2");
}

#[test]
fn a_constant_index_becomes_an_offset() {
    let text = folded(
        "define ptr @f(ptr %p) {\nentry:\n  %i = add i64 1, 2\n  \
         %q = getelementptr i32, ptr %p, i64 %i\n  ret ptr %q\n}\n",
    );
    assert!(text.contains("getelementptr i8, ptr %r0, i64 12"), "{text}");
}

#[test]
fn unused_pure_instructions_go_and_side_effects_stay() {
    let text = after(
        "@g = global i32 0\ndeclare i32 @h()\n\
         define void @f(ptr %p, i32 %x, i32 %y) {\nentry:\n  %a = alloca i32\n  \
         %dead = add i32 %x, 1\n  %dead2 = mul i32 %dead, 3\n  %l = load i32, ptr %p\n  \
         %v = load volatile i32, ptr %p\n  %c = call i32 @h()\n  %d = sdiv i32 %x, %y\n  \
         %e = sdiv i32 %x, 4\n  %m = sdiv i32 %x, -1\n  store i32 %x, ptr @g\n  ret void\n}\n",
        Passes {
            constfold: false,
            dce: true,
            ..Passes::NONE
        },
    );
    for gone in ["alloca", " add ", " mul ", "sdiv i32 %r1, 4", "load i32,"] {
        assert!(!text.contains(gone), "{gone} in\n{text}");
    }
    for kept in [
        "load volatile",
        "call i32 @h()",
        "sdiv i32 %r1, %r2",
        "sdiv i32 %r1, -1",
        "store i32",
    ] {
        assert!(text.contains(kept), "{kept} missing in\n{text}");
    }
}

#[test]
fn a_block_whose_address_is_taken_survives() {
    let text = folded(
        "@tab = global ptr blockaddress(@f, %there)\n\
         define i32 @f() {\nentry:\n  ret i32 0\nthere:\n  ret i32 1\n}\n",
    );
    assert!(text.contains("there:"), "{text}");
}

#[test]
fn a_kept_block_keeps_the_definitions_it_uses() {
    // `taken` is reached by no path, but its address is taken; it uses a
    // value from `dead`, which must stay too, so code generation still
    // finds the value's slot.
    let ir = format!(
        "{HEAD}@tab = global ptr blockaddress(@f, %taken)\n\
         define i32 @f(i32 %x) {{\nentry:\n  ret i32 0\ndead:\n  %v = add i32 %x, 1\n  \
         br label %taken\ntaken:\n  ret i32 %v\ngone:\n  ret i32 3\n}}\n"
    );
    let mut m = read_module(&ir).unwrap();
    run(&mut m, Passes::ALL).unwrap();
    let names: Vec<&str> = m.funcs[0].blocks.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["entry", "dead", "taken"]);
    super::super::compile_with(&ir, Passes::ALL).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn each_pass_can_run_alone() {
    let body = "define i32 @f(i32 %x) {\nentry:\n  %a = add i32 1, 2\n  \
                %u = add i32 %x, 5\n  ret i32 %a\n}\n";
    let fold_only = after(
        body,
        Passes {
            constfold: true,
            dce: false,
            ..Passes::NONE
        },
    );
    assert!(fold_only.contains("ret i32 3"), "{fold_only}");
    assert!(fold_only.contains("add i32 %r0, 5"), "{fold_only}");
    let dce_only = after(
        body,
        Passes {
            constfold: false,
            dce: true,
            ..Passes::NONE
        },
    );
    assert!(dce_only.contains("add i32 1, 2"), "{dce_only}");
    assert!(!dce_only.contains("add i32 %r0, 5"), "{dce_only}");
}

#[test]
fn loop_phis_survive_folding() {
    let text = folded(
        "define i32 @f(i32 %n) {\nentry:\n  br label %loop\nloop:\n  \
         %i = phi i32 [ 0, %entry ], [ %next, %loop ]\n  %next = add i32 %i, 1\n  \
         %done = icmp eq i32 %next, %n\n  br i1 %done, label %out, label %loop\n\
         out:\n  ret i32 %next\n}\n",
    );
    assert!(text.contains("phi i32 [ 0, %entry ]"), "{text}");
}

#[test]
fn the_passes_report_whether_they_changed_anything() {
    let mut m = module("define i32 @f(i32 %x) {\nentry:\n  ret i32 %x\n}\n");
    assert!(!constfold::run(&mut m.funcs[0]));
    assert!(!dce::run(&mut m.funcs[0], &HashSet::new()));
}

#[test]
fn a_jump_to_the_next_block_is_left_out_with_dce() {
    let ir = format!(
        "{HEAD}define i32 @f(i32 %x) {{\nentry:\n  br label %next\nnext:\n  \
         %c = icmp eq i32 %x, 0\n  br i1 %c, label %far, label %near\nnear:\n  \
         ret i32 1\nfar:\n  ret i32 2\n}}\n"
    );
    // M45: fall-through jump elimination is active at -O0 too.
    let o0 = super::super::compile_with(&ir, Passes::NONE).unwrap();
    assert!(!o0.contains("jmp .LBB0_1"), "{o0}");
    assert!(!o0.contains("jmp .LBB0_2"), "{o0}");
    let o1 = super::super::compile_with(&ir, Passes::ALL).unwrap();
    assert!(!o1.contains("jmp .LBB0_1"), "{o1}");
    assert!(!o1.contains("jmp .LBB0_2"), "{o1}");
    assert!(o1.contains("je .LBB0_3"), "{o1}");
}

fn promoted(body: &str) -> String {
    after(
        body,
        Passes {
            mem2reg: true,
            ..Passes::NONE
        },
    )
}

#[test]
fn mem2reg_promotes_locals_with_phis_where_paths_meet() {
    // if/else assigning a local: one phi at the join, no memory left.
    let text = promoted(
        "define i32 @f(i32 %x) {\nentry:\n  %v = alloca i32, align 4\n  \
         store i32 1, ptr %v\n  %c = icmp sgt i32 %x, 0\n  br i1 %c, label %a, label %b\n\
         a:\n  store i32 %x, ptr %v\n  br label %j\nb:\n  br label %j\n\
         j:\n  %r = load i32, ptr %v\n  ret i32 %r\n}\n",
    );
    for gone in ["alloca", "load", "store"] {
        assert!(!text.contains(gone), "{gone} in\n{text}");
    }
    assert!(text.contains("phi i32"), "{text}");
    assert_eq!(text.matches("phi ").count(), 1, "{text}");
    // A loop counter: one phi in the header; the value after the loop is
    // that phi.
    let text = promoted(
        "define i32 @g(i32 %n) {\nentry:\n  %i = alloca i32, align 4\n  store i32 0, ptr %i\n  \
         br label %h\nh:\n  %v = load i32, ptr %i\n  %c = icmp slt i32 %v, %n\n  \
         br i1 %c, label %b, label %d\nb:\n  %w = add i32 %v, 1\n  store i32 %w, ptr %i\n  br label %h\n\
         d:\n  %r = load i32, ptr %i\n  ret i32 %r\n}\n",
    );
    assert_eq!(text.matches("phi i32").count(), 1, "{text}");
    assert!(!text.contains("alloca"), "{text}");
}

#[test]
fn mem2reg_prunes_dead_phis_and_reads_undef_before_a_store() {
    // The variable is stored in both arms but never read after the join:
    // no phi (pruned SSA). A load before any store reads undef.
    let text = promoted(
        "define i32 @f(i1 %c) {\nentry:\n  %v = alloca i32, align 4\n  %u = load i32, ptr %v\n  \
         br i1 %c, label %a, label %b\na:\n  store i32 1, ptr %v\n  br label %j\n\
         b:\n  store i32 2, ptr %v\n  br label %j\nj:\n  ret i32 %u\n}\n",
    );
    assert!(!text.contains("phi"), "{text}");
    assert!(text.contains("ret i32 undef"), "{text}");
}

#[test]
fn mem2reg_leaves_what_it_cannot_promote() {
    for (why, body) in [
        (
            "address escapes",
            "declare void @h(ptr)\ndefine i32 @f() {\nentry:\n  %v = alloca i32, align 4\n  \
             store i32 1, ptr %v\n  call void @h(ptr %v)\n  %r = load i32, ptr %v\n  ret i32 %r\n}\n",
        ),
        (
            "volatile",
            "define i32 @f() {\nentry:\n  %v = alloca i32, align 4\n  \
             store volatile i32 1, ptr %v\n  %r = load i32, ptr %v\n  ret i32 %r\n}\n",
        ),
        (
            "two types",
            "define i32 @f() {\nentry:\n  %v = alloca i32, align 4\n  \
             store float 1.0, ptr %v\n  %r = load i32, ptr %v\n  ret i32 %r\n}\n",
        ),
        (
            "an array",
            "define i32 @f() {\nentry:\n  %v = alloca [2 x i32], align 4\n  \
             %p = getelementptr inbounds [2 x i32], ptr %v, i64 0, i64 1\n  store i32 1, ptr %p\n  \
             %r = load i32, ptr %p\n  ret i32 %r\n}\n",
        ),
        (
            "a phi would be needed where an indirectbr goes",
            "@t = global [2 x ptr] [ptr blockaddress(@f, %a), ptr blockaddress(@f, %b)]\n\
             define i32 @f(i32 %n) {\nentry:\n  %v = alloca i32, align 4\n  store i32 0, ptr %v\n  \
             br label %a\na:\n  %x = load i32, ptr %v\n  %y = add i32 %x, 1\n  store i32 %y, ptr %v\n  \
             %c = icmp slt i32 %y, %n\n  %i = zext i1 %c to i64\n  \
             %p = getelementptr [2 x ptr], ptr @t, i64 0, i64 %i\n  %d = load ptr, ptr %p\n  \
             indirectbr ptr %d, [label %a, label %b]\nb:\n  %r = load i32, ptr %v\n  ret i32 %r\n}\n",
        ),
        (
            "setjmp",
            "declare i32 @setjmp(ptr)\ndefine i32 @f(ptr %b) {\nentry:\n  %v = alloca i32, align 4\n  \
             store i32 1, ptr %v\n  %s = call i32 @setjmp(ptr %b)\n  %r = load i32, ptr %v\n  ret i32 %r\n}\n",
        ),
    ] {
        let text = promoted(body);
        assert!(text.contains("alloca"), "{why}:\n{text}");
    }
}

#[test]
fn gvn_replaces_a_dominated_common_subexpression() {
    let body = concat!(
        "define i32 @f(i32 %a, i32 %b) {\n",
        "entry:\n",
        "  %t = add i32 %a, %b\n",
        "  %u = add i32 %a, %b\n",
        "  %s = mul i32 %t, %u\n",
        "  ret i32 %s\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            gvn: true,
            dce: true,
            ..Passes::NONE
        },
    );
    // One add remains; the multiply uses it twice. The printer
    // numbers the remaining register as %r2.
    assert_eq!(text.matches("add i32").count(), 1, "{text}");
    assert!(text.contains("mul i32 %r2, %r2"), "{text}");
}

#[test]
fn gvn_does_not_use_a_value_that_does_not_dominate() {
    // The two adds sit on sibling branches; neither is available on
    // the other, so both stay.
    let body = concat!(
        "define i32 @f(i1 %c, i32 %a, i32 %b) {\n",
        "entry:\n",
        "  br i1 %c, label %t, label %e\n",
        "t:\n",
        "  %x = add i32 %a, %b\n",
        "  br label %m\n",
        "e:\n",
        "  %y = add i32 %a, %b\n",
        "  br label %m\n",
        "m:\n",
        "  %z = phi i32 [ %x, %t ], [ %y, %e ]\n",
        "  ret i32 %z\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            gvn: true,
            dce: true,
            ..Passes::NONE
        },
    );
    assert_eq!(text.matches("add i32").count(), 2, "{text}");
}

#[test]
fn gvn_treats_commutative_adds_as_the_same() {
    let body = concat!(
        "define i32 @f(i32 %a, i32 %b) {\n",
        "entry:\n",
        "  %t = add i32 %a, %b\n",
        "  %u = add i32 %b, %a\n",
        "  %s = add i32 %t, %u\n",
        "  ret i32 %s\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            gvn: true,
            dce: true,
            ..Passes::NONE
        },
    );
    assert_eq!(text.matches("add i32").count(), 2, "{text}");
}

#[test]
fn gvn_is_off_at_o0() {
    let body = concat!(
        "define i32 @f(i32 %a, i32 %b) {\n",
        "entry:\n",
        "  %t = add i32 %a, %b\n",
        "  %u = add i32 %a, %b\n",
        "  %s = mul i32 %t, %u\n",
        "  ret i32 %s\n",
        "}\n",
    );
    let before = print_module(&module(body)).unwrap();
    assert_eq!(after(body, Passes::NONE), before);
}

#[test]
fn licm_hoists_an_invariant_add_from_a_header() {
    let body = concat!(
        "define i32 @f(i32 %a, i32 %b, i32 %n) {\n",
        "entry:\n",
        "  br label %header\n",
        "header:\n",
        "  %i = phi i32 [ 0, %entry ], [ %next, %body ]\n",
        "  %x = add i32 %a, %b\n",
        "  %c = icmp slt i32 %i, %n\n",
        "  br i1 %c, label %body, label %exit\n",
        "body:\n",
        "  %next = add i32 %i, 1\n",
        "  br label %header\n",
        "exit:\n",
        "  ret i32 %x\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            licm: true,
            ..Passes::NONE
        },
    );
    // The unique predecessor of the header is the preheader; the
    // invariant add should sit there, before the loop.
    let entry = text.split("header:").next().unwrap();
    assert!(entry.contains("add i32"), "{text}");
    let header = text
        .split("header:")
        .nth(1)
        .unwrap()
        .split("body:")
        .next()
        .unwrap();
    assert!(!header.contains("add i32"), "{text}");
}

#[test]
fn licm_leaves_an_invariant_in_a_body_that_is_not_must_execute() {
    let body = concat!(
        "define i32 @f(i32 %a, i32 %b, i32 %n) {\n",
        "entry:\n",
        "  br label %header\n",
        "header:\n",
        "  %i = phi i32 [ 0, %entry ], [ %next, %body ]\n",
        "  %s = phi i32 [ 0, %entry ], [ %s2, %body ]\n",
        "  %c = icmp slt i32 %i, %n\n",
        "  br i1 %c, label %body, label %exit\n",
        "body:\n",
        "  %x = add i32 %a, %b\n",
        "  %s2 = add i32 %s, %x\n",
        "  %next = add i32 %i, 1\n",
        "  br label %header\n",
        "exit:\n",
        "  ret i32 %s\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            licm: true,
            ..Passes::NONE
        },
    );
    // All three adds, the invariant %x included, stay in the body; none
    // moves to the entry block or the header.
    let body_text = text.split("body:").nth(1).unwrap();
    assert_eq!(body_text.matches("add i32").count(), 3, "{text}");
    let entry = text.split("header:").next().unwrap();
    assert!(!entry.contains("add i32"), "{text}");
    let header = text
        .split("header:")
        .nth(1)
        .unwrap()
        .split("body:")
        .next()
        .unwrap();
    assert!(!header.contains("add i32"), "{text}");
}

#[test]
fn licm_hoists_from_a_do_while_header() {
    let body = concat!(
        "define i32 @f(i32 %a, i32 %b, i32 %n) {\n",
        "entry:\n",
        "  br label %header\n",
        "header:\n",
        "  %i = phi i32 [ 0, %entry ], [ %next, %header ]\n",
        "  %x = add i32 %a, %b\n",
        "  %next = add i32 %i, 1\n",
        "  %c = icmp slt i32 %next, %n\n",
        "  br i1 %c, label %header, label %exit\n",
        "exit:\n",
        "  ret i32 %x\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            licm: true,
            ..Passes::NONE
        },
    );
    let entry = text.split("header:").next().unwrap();
    assert!(entry.contains("add i32"), "{text}");
    let header = text.split("header:").nth(1).unwrap();
    // The induction increment stays; the invariant add does not.
    assert_eq!(header.matches("add i32").count(), 1, "{text}");
}

#[test]
fn licm_is_off_at_o0() {
    let body = concat!(
        "define i32 @f(i32 %a, i32 %b, i32 %n) {\n",
        "entry:\n",
        "  br label %header\n",
        "header:\n",
        "  %i = phi i32 [ 0, %entry ], [ %next, %header ]\n",
        "  %x = add i32 %a, %b\n",
        "  %next = add i32 %i, 1\n",
        "  %c = icmp slt i32 %next, %n\n",
        "  br i1 %c, label %header, label %exit\n",
        "exit:\n",
        "  ret i32 %x\n",
        "}\n",
    );
    let before = print_module(&module(body)).unwrap();
    assert_eq!(after(body, Passes::NONE), before);
}

#[test]
fn inlining_replaces_a_call_to_a_small_add() {
    let body = concat!(
        "define i32 @add(i32 %a, i32 %b) {\n",
        "entry:\n",
        "  %s = add i32 %a, %b\n",
        "  ret i32 %s\n",
        "}\n",
        "define i32 @f(i32 %x, i32 %y) {\n",
        "entry:\n",
        "  %r = call i32 @add(i32 %x, i32 %y)\n",
        "  ret i32 %r\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            dce: true,
            ..Passes::NONE
        },
    );
    // The caller should now add its arguments itself.
    let f = text.split("define i32 @f").nth(1).unwrap();
    assert!(!f.contains("call i32 @add"), "{text}");
    assert!(f.contains("add i32"), "{text}");
}

#[test]
fn inlining_respects_noinline() {
    let body = concat!(
        "define i32 @add(i32 %a, i32 %b) noinline {\n",
        "entry:\n",
        "  %s = add i32 %a, %b\n",
        "  ret i32 %s\n",
        "}\n",
        "define i32 @f(i32 %x, i32 %y) {\n",
        "entry:\n",
        "  %r = call i32 @add(i32 %x, i32 %y)\n",
        "  ret i32 %r\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let f = text.split("define i32 @f").nth(1).unwrap();
    assert!(f.contains("call i32 @add"), "{text}");
}

#[test]
fn inlining_is_off_at_o0() {
    let body = concat!(
        "define i32 @add(i32 %a, i32 %b) {\n",
        "entry:\n",
        "  %s = add i32 %a, %b\n",
        "  ret i32 %s\n",
        "}\n",
        "define i32 @f(i32 %x, i32 %y) {\n",
        "entry:\n",
        "  %r = call i32 @add(i32 %x, i32 %y)\n",
        "  ret i32 %r\n",
        "}\n",
    );
    let before = print_module(&module(body)).unwrap();
    assert_eq!(after(body, Passes::NONE), before);
}

#[test]
fn inlining_does_not_treat_a_caller_register_as_a_callee_one() {
    // The callee's second parameter is %r1. The caller already has a
    // %r1 of its own and passes it as the first argument; a chaining
    // substitution would then rewrite that argument as if it were the
    // callee parameter.
    let body = concat!(
        "define i32 @sub(i32 %a, i32 %b) {\n",
        "entry:\n",
        "  %d = sub i32 %a, %b\n",
        "  ret i32 %d\n",
        "}\n",
        "define i32 @f(i32 %x, i32 %y) {\n",
        "entry:\n",
        "  %t = add i32 %x, %y\n",
        "  %r = call i32 @sub(i32 %t, i32 %x)\n",
        "  ret i32 %r\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            dce: true,
            ..Passes::NONE
        },
    );
    let f = text.split("define i32 @f").nth(1).unwrap();
    assert!(!f.contains("call i32 @sub"), "{text}");
    // The inlined subtract takes the add's result and the first
    // parameter, not the callee's second parameter in place of either.
    assert!(f.contains("%r2 = add i32 %r0, %r1"), "{text}");
    assert!(f.contains("sub i32 %r2, %r0"), "{text}");
}

#[test]
fn licm_appends_after_existing_preheader_insts() {
    // The unique predecessor already defines the operand of the
    // invariant add; the hoist must sit after that definition.
    let body = concat!(
        "define i32 @f(i32 %n) {\n",
        "entry:\n",
        "  %t = add i32 %n, 1\n",
        "  br label %header\n",
        "header:\n",
        "  %i = phi i32 [ 0, %entry ], [ %next, %header ]\n",
        "  %x = add i32 %t, 2\n",
        "  %next = add i32 %i, 1\n",
        "  %c = icmp slt i32 %next, %n\n",
        "  br i1 %c, label %header, label %exit\n",
        "exit:\n",
        "  ret i32 %x\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            licm: true,
            ..Passes::NONE
        },
    );
    let entry = text.split("header:").next().unwrap();
    assert!(entry.contains("add i32"), "{text}");
    // %t then the hoisted add, in that order.
    let t_at = entry.find("add i32").unwrap();
    let x_at = entry.rfind("add i32").unwrap();
    assert!(x_at > t_at, "{text}");
    super::super::verify::verify_module(&module(body)).unwrap();
    let mut m = module(body);
    run(
        &mut m,
        Passes {
            licm: true,
            ..Passes::NONE
        },
    )
    .unwrap();
    super::super::verify::verify_module(&m).unwrap();
}

#[test]
fn gvn_does_not_merge_a_ptr_select_with_an_i64_select() {
    let body = concat!(
        "declare void @use(ptr, i64)\n",
        "define void @f(i1 %c) {\n",
        "entry:\n",
        "  %p = select i1 %c, ptr zeroinitializer, ptr zeroinitializer\n",
        "  %i = select i1 %c, i64 zeroinitializer, i64 zeroinitializer\n",
        "  call void @use(ptr %p, i64 %i)\n",
        "  ret void\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            gvn: true,
            dce: true,
            ..Passes::NONE
        },
    );
    assert_eq!(text.matches("select i1").count(), 2, "{text}");
}

#[test]
fn licm_does_not_hoist_a_division_past_a_call() {
    let body = concat!(
        "declare void @maybe_exit(i32)\n",
        "define i32 @f(i32 %d, i32 %n) {\n",
        "entry:\n",
        "  br label %header\n",
        "header:\n",
        "  %i = phi i32 [ 0, %entry ], [ %next, %header ]\n",
        "  call void @maybe_exit(i32 %d)\n",
        "  %q = sdiv i32 42, %d\n",
        "  %next = add i32 %i, %q\n",
        "  %c = icmp slt i32 %next, %n\n",
        "  br i1 %c, label %header, label %exit\n",
        "exit:\n",
        "  ret i32 %next\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            licm: true,
            ..Passes::NONE
        },
    );
    let entry = text.split("header:").next().unwrap();
    assert!(!entry.contains("sdiv"), "{text}");
}

#[test]
fn inlining_skips_weak_callees_and_dynamic_allocas() {
    // A weak body may be replaced at link time; an alloca outside the
    // entry block is dynamic and cannot get a fixed slot in the caller.
    let body = concat!(
        "define weak i32 @w() {\n",
        "entry:\n",
        "  ret i32 1\n",
        "}\n",
        "define i32 @a(i32 %x) {\n",
        "entry:\n",
        "  br label %next\n",
        "next:\n",
        "  %s = alloca i32\n",
        "  store i32 %x, ptr %s\n",
        "  %v = load i32, ptr %s\n",
        "  ret i32 %v\n",
        "}\n",
        "define i32 @f(i32 %x) {\n",
        "entry:\n",
        "  %r = call i32 @w()\n",
        "  %t = call i32 @a(i32 %x)\n",
        "  %s = add i32 %r, %t\n",
        "  ret i32 %s\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let f = text.split("define i32 @f").nth(1).unwrap();
    assert!(f.contains("call i32 @w"), "{text}");
    assert!(f.contains("call i32 @a"), "{text}");
}

/// `define i32 @NAME(i32 %x)` whose cost (instructions plus
/// terminators) is `cost`: a chain of adds.
fn chain(name: &str, attrs: &str, cost: usize) -> String {
    let mut body = format!("define i32 @{name}(i32 %x) {attrs} {{\nentry:\n");
    let mut prev = "%x".to_string();
    for k in 0..cost - 1 {
        body += &format!("  %b{k} = add i32 {prev}, 1\n");
        prev = format!("%b{k}");
    }
    body += &format!("  ret i32 {prev}\n}}\n");
    body
}

#[test]
fn inlining_stops_at_the_callers_budget_but_not_for_alwaysinline() {
    // A caller may grow by half its own size or by 256, whichever is
    // larger: six medium (40) copies fit, the seventh and eighth do not.
    // The alwaysinline call ranks first and ignores the budget anyway.
    let mut body = chain("big", "", 40);
    body +=
        "define i32 @tiny(i32 %x) alwaysinline {\nentry:\n  %y = add i32 %x, 7\n  ret i32 %y\n}\n";
    body += "define i32 @f(i32 %x) {\nentry:\n";
    let mut prev = "%x".to_string();
    for k in 0..8 {
        body += &format!("  %c{k} = call i32 @big(i32 {prev})\n");
        prev = format!("%c{k}");
    }
    body += &format!("  %t = call i32 @tiny(i32 {prev})\n  ret i32 %t\n}}\n");
    let text = after(
        &body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let f = text.split("define i32 @f").nth(1).unwrap();
    assert!(!f.contains("call i32 @tiny"), "{text}");
    assert_eq!(f.matches("call i32 @big").count(), 2, "{text}");
}

#[test]
fn inlining_copies_a_medium_callee_that_calls_others() {
    let mut body = String::from("declare void @g(i32)\n");
    body += "define i32 @m(i32 %x) {\nentry:\n  call void @g(i32 %x)\n";
    let mut prev = "%x".to_string();
    for k in 0..30 {
        body += &format!("  %b{k} = mul i32 {prev}, 3\n");
        prev = format!("%b{k}");
    }
    body += &format!("  ret i32 {prev}\n}}\n");
    body += "define i32 @f(i32 %x) {\nentry:\n  %r = call i32 @m(i32 %x)\n  ret i32 %r\n}\n";
    let text = after(
        &body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let f = text.split("define i32 @f").nth(1).unwrap();
    assert!(!f.contains("call i32 @m"), "{text}");
    assert!(f.contains("call void @g"), "{text}");
}

#[test]
fn inlining_goes_bottom_up_through_a_call_chain() {
    // f calls b calls c: c is copied into b first, then the finished b
    // into f, so f ends with neither call.
    let body = concat!(
        "define i32 @c(i32 %x) {\nentry:\n  %y = mul i32 %x, 5\n  ret i32 %y\n}\n",
        "define i32 @f(i32 %x) {\nentry:\n  %r = call i32 @b(i32 %x)\n  ret i32 %r\n}\n",
        "define i32 @b(i32 %x) {\nentry:\n  %y = call i32 @c(i32 %x)\n  %z = add i32 %y, 1\n  ret i32 %z\n}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let f = text.split("define i32 @f").nth(1).unwrap();
    let f = f.split("define").next().unwrap();
    assert!(!f.contains("call"), "{text}");
    assert!(f.contains("mul i32"), "{text}");
}

#[test]
fn inlining_never_copies_within_a_cycle_of_calls() {
    // @self calls itself, @even and @odd call each other: those calls
    // stay. A caller outside the cycle may still get a copy.
    let body = concat!(
        "define i32 @self(i32 %x) {\nentry:\n  %c = icmp eq i32 %x, 0\n  br i1 %c, label %z, label %r\n",
        "z:\n  ret i32 0\nr:\n  %y = sub i32 %x, 1\n  %v = call i32 @self(i32 %y)\n  ret i32 %v\n}\n",
        "define i32 @even(i32 %x) {\nentry:\n  %y = sub i32 %x, 1\n  %v = call i32 @odd(i32 %y)\n  ret i32 %v\n}\n",
        "define i32 @odd(i32 %x) {\nentry:\n  %y = sub i32 %x, 1\n  %v = call i32 @even(i32 %y)\n  ret i32 %v\n}\n",
        "define i32 @f(i32 %x) {\nentry:\n  %a = call i32 @self(i32 %x)\n  %b = call i32 @even(i32 %a)\n  ret i32 %b\n}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let part = |name: &str| {
        text.split(&format!("define i32 @{name}("))
            .nth(1)
            .unwrap()
            .split("define")
            .next()
            .unwrap()
            .to_string()
    };
    assert_eq!(part("self").matches("call i32 @self").count(), 1, "{text}");
    assert!(part("even").contains("call i32 @odd"), "{text}");
    assert!(!part("even").contains("call i32 @even"), "{text}");
    assert!(part("odd").contains("call i32 @even"), "{text}");
    assert!(!part("odd").contains("call i32 @odd"), "{text}");
    // @f gets copies of both (its own code has no compare and no call to
    // @odd), and the copies keep the recursive calls.
    let f = part("f");
    assert!(f.contains("icmp eq i32"), "{text}");
    assert!(f.contains("call i32 @self"), "{text}");
    assert!(f.contains("call i32 @odd"), "{text}");
    assert!(!f.contains("call i32 @even"), "{text}");
}

#[test]
fn inlining_skips_setjmp_callers_frame_readers_and_mismatched_calls() {
    let body = concat!(
        "declare i32 @_setjmp(ptr)\n",
        "declare ptr @llvm.frameaddress.p0(i32)\n",
        "define i32 @sj(ptr %b) {\nentry:\n  %r = call i32 @_setjmp(ptr %b)\n  ret i32 %r\n}\n",
        "define ptr @fa() {\nentry:\n  %r = call ptr @llvm.frameaddress.p0(i32 0)\n  ret ptr %r\n}\n",
        "define i32 @sq(i32 %x) {\nentry:\n  %y = mul i32 %x, %x\n  ret i32 %y\n}\n",
        "define i32 @f(ptr %b, i64 %w) {\nentry:\n",
        "  %a = call i32 @sj(ptr %b)\n",
        "  %p = call ptr @fa()\n",
        "  %q = call i32 (i64) @sq(i64 %w)\n",
        "  %u = add i32 %a, %q\n",
        "  ret i32 %u\n}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let f = text.split("define i32 @f").nth(1).unwrap();
    assert!(f.contains("call i32 @sj"), "{text}");
    assert!(f.contains("call ptr @fa"), "{text}");
    assert!(f.contains("@sq"), "{text}");
}

#[test]
fn inlining_moves_a_callees_allocas_to_the_callers_entry() {
    // The callee's buffer is called for in a loop; its alloca must land
    // in the caller's entry block (a fixed slot), not in the loop.
    let body = concat!(
        "declare void @use(ptr)\n",
        "define i32 @buf(i32 %x) {\nentry:\n  %s = alloca [4 x i32], align 4\n",
        "  store i32 %x, ptr %s\n  call void @use(ptr %s)\n  %v = load i32, ptr %s\n  ret i32 %v\n}\n",
        "define i32 @f(i32 %n) {\nentry:\n  br label %loop\n",
        "loop:\n  %i = phi i32 [ 0, %entry ], [ %j, %loop ]\n  %v = call i32 @buf(i32 %i)\n",
        "  %j = add i32 %i, %v\n  %c = icmp slt i32 %j, %n\n  br i1 %c, label %loop, label %exit\n",
        "exit:\n  ret i32 %j\n}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let f = text.split("define i32 @f").nth(1).unwrap();
    assert!(!f.contains("call i32 @buf"), "{text}");
    let entry = f.split("loop:").next().unwrap();
    assert!(entry.contains("alloca"), "{text}");
    assert_eq!(f.matches("alloca").count(), 1, "{text}");
}

#[test]
fn inlining_joins_a_struct_result_from_several_returns_field_by_field() {
    let body = concat!(
        "define { i64, i64 } @pick(i1 %c, i64 %a) {\nentry:\n  br i1 %c, label %l, label %r\n",
        "l:\n  %x = insertvalue { i64, i64 } poison, i64 %a, 0\n  %y = insertvalue { i64, i64 } %x, i64 1, 1\n  ret { i64, i64 } %y\n",
        "r:\n  %p = insertvalue { i64, i64 } poison, i64 2, 0\n  %q = insertvalue { i64, i64 } %p, i64 %a, 1\n  ret { i64, i64 } %q\n}\n",
        "define i64 @f(i1 %c, i64 %a) {\nentry:\n  %v = call { i64, i64 } @pick(i1 %c, i64 %a)\n",
        "  %m = extractvalue { i64, i64 } %v, 0\n  %n = extractvalue { i64, i64 } %v, 1\n  %s = add i64 %m, %n\n  ret i64 %s\n}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let f = text.split("define i64 @f").nth(1).unwrap();
    assert!(!f.contains("call"), "{text}");
    assert!(!f.contains("phi { i64, i64 }"), "{text}");
    assert_eq!(f.matches("phi i64").count(), 2, "{text}");
}

#[test]
fn inlining_skips_medium_callees_at_cold_sites() {
    // Three nested conditions leave the innermost arm an eighth of the
    // entry or less: a medium callee is not copied there, while the
    // same callee at the entry is.
    let mut body = String::from("declare void @g()\n");
    body += &chain("mid", "", 30);
    body += concat!(
        "define i32 @f(i32 %x, i1 %a, i1 %b, i1 %c, i1 %d) {\nentry:\n",
        "  %h = call i32 @mid(i32 %x)\n  br i1 %a, label %a1, label %out\n",
        "a1:\n  br i1 %b, label %b1, label %out\n",
        "b1:\n  br i1 %c, label %c1, label %out\n",
        "c1:\n  br i1 %d, label %d1, label %out\n",
        "d1:\n  %k = call i32 @mid(i32 %h)\n  br label %out\n",
        "out:\n  %r = phi i32 [ %h, %entry ], [ %h, %a1 ], [ %h, %b1 ], [ %h, %c1 ], [ %k, %d1 ]\n  ret i32 %r\n}\n",
    );
    let text = after(
        &body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let f = text.split("define i32 @f").nth(1).unwrap();
    assert_eq!(f.matches("call i32 @mid").count(), 1, "{text}");
    let d1 = f.split("d1:").nth(1).unwrap();
    assert!(d1.contains("call i32 @mid"), "{text}");
}

#[test]
fn inlining_deletes_internal_functions_left_unreferenced() {
    let body = concat!(
        "@tab = global ptr @kept\n",
        "define internal i32 @gone(i32 %x) {\nentry:\n  %y = add i32 %x, 1\n  ret i32 %y\n}\n",
        "define internal i32 @kept(i32 %x) {\nentry:\n  %y = add i32 %x, 2\n  ret i32 %y\n}\n",
        "define i32 @ext(i32 %x) {\nentry:\n  %y = add i32 %x, 3\n  ret i32 %y\n}\n",
        "define i32 @f(i32 %x) {\nentry:\n  %a = call i32 @gone(i32 %x)\n  %b = call i32 @kept(i32 %a)\n",
        "  %c = call i32 @ext(i32 %b)\n  ret i32 %c\n}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    assert!(!text.contains("@gone("), "{text}");
    assert!(text.contains("define internal i32 @kept"), "{text}");
    assert!(text.contains("define i32 @ext"), "{text}");
    let f = text.split("define i32 @f").nth(1).unwrap();
    assert!(!f.contains("call"), "{text}");
}

#[test]
fn inlining_rewrites_a_phi_on_the_call_blocks_self_edge() {
    let body = concat!(
        "define i32 @inc(i32 %x) {\n",
        "entry:\n",
        "  %y = add i32 %x, 1\n",
        "  ret i32 %y\n",
        "}\n",
        "define i32 @f(i32 %n) {\n",
        "entry:\n",
        "  br label %loop\n",
        "loop:\n",
        "  %i = phi i32 [ 0, %entry ], [ %j, %loop ]\n",
        "  %j = call i32 @inc(i32 %i)\n",
        "  %c = icmp slt i32 %j, %n\n",
        "  br i1 %c, label %loop, label %exit\n",
        "exit:\n",
        "  ret i32 %j\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let f = text.split("define i32 @f").nth(1).unwrap();
    assert!(!f.contains("call i32 @inc"), "{text}");
}

fn branch_only() -> Passes {
    Passes {
        branch: true,
        dce: true,
        ..Passes::NONE
    }
}

#[test]
fn a_negated_condition_swaps_the_targets() {
    // `!(a == 3)` and `!(x < y)`: the branch reads the compare and the
    // targets swap. The floating predicate is kept, so a NaN operand
    // still goes to the "not less" side.
    let text = after(
        "define i32 @f(i32 %a, double %x, double %y) {\nentry:\n  %c = icmp eq i32 %a, 3\n  \
         %n = xor i1 %c, true\n  br i1 %n, label %one, label %two\none:\n  \
         %d = fcmp olt double %x, %y\n  %m = xor i1 true, %d\n  br i1 %m, label %three, label %two\n\
         two:\n  ret i32 2\nthree:\n  ret i32 3\n}\n",
        branch_only(),
    );
    assert!(!text.contains("xor"), "{text}");
    assert!(text.contains("br i1 %r3, label %two, label %one"), "{text}");
    assert!(text.contains("fcmp olt double"), "{text}");
    assert!(text.contains("label %two, label %three"), "{text}");
}

#[test]
fn a_stored_condition_is_tested_directly() {
    // `int c = a < b; if (c)` and `if (!c)`: icmp ne/eq of a zext of i1.
    let text = after(
        "define i32 @f(i32 %a, i32 %b) {\nentry:\n  %c = icmp slt i32 %a, %b\n  \
         %z = zext i1 %c to i32\n  %t = icmp ne i32 %z, 0\n  br i1 %t, label %one, label %two\n\
         one:\n  %u = icmp eq i32 0, %z\n  br i1 %u, label %two, label %three\ntwo:\n  ret i32 2\n\
         three:\n  ret i32 3\n}\n",
        branch_only(),
    );
    assert!(!text.contains("zext"), "{text}");
    assert!(!text.contains("icmp ne"), "{text}");
    assert!(text.contains("label %three, label %two"), "{text}");
}

#[test]
fn and_and_or_chains_branch_on_the_compares() {
    // `if (!(a && b))`, then `if (a || b)` as the front end writes them.
    let text = after(
        "define i32 @f(i32 %a, i32 %b) {\nentry:\n  %ta = icmp ne i32 %a, 0\n  \
         br i1 %ta, label %rhs, label %no\nrhs:\n  %tb = icmp ne i32 %b, 0\n  br label %join\n\
         no:\n  br label %join\njoin:\n  %p = phi i1 [ %tb, %rhs ], [ false, %no ]\n  \
         %n = xor i1 %p, true\n  br i1 %n, label %four, label %next\nfour:\n  ret i32 4\n\
         next:\n  %ua = icmp ne i32 %a, 7\n  br i1 %ua, label %yes, label %rhs2\nyes:\n  br label %j2\n\
         rhs2:\n  %ub = icmp ne i32 %b, 7\n  br label %j2\nj2:\n  %q = phi i1 [ true, %yes ], [ %ub, %rhs2 ]\n  \
         br i1 %q, label %five, label %zero\nfive:\n  ret i32 5\nzero:\n  ret i32 0\n}\n",
        branch_only(),
    );
    assert!(!text.contains("phi"), "{text}");
    assert!(!text.contains("xor"), "{text}");
    for want in [
        "label %rhs, label %four",
        "label %next, label %four",
        "label %five, label %rhs2",
        "label %five, label %zero",
    ] {
        assert!(text.contains(want), "{want} in\n{text}");
    }
}

#[test]
fn a_loop_header_on_a_boolean_phi_is_not_threaded() {
    // Threading the entry edge would jump into the loop body from
    // outside it and make the loop irreducible.
    let text = after(
        "declare i1 @g()\ndefine void @f() {\nentry:\n  br label %head\nhead:\n  \
         %p = phi i1 [ true, %entry ], [ %c, %body ]\n  br i1 %p, label %body, label %out\n\
         body:\n  %c = call i1 @g()\n  br label %head\nout:\n  ret void\n}\n",
        branch_only(),
    );
    assert!(text.contains("phi i1 [ true, %entry ]"), "{text}");
}

#[test]
fn a_phi_with_other_uses_or_a_taken_address_stays() {
    let text = after(
        "@tab = global ptr blockaddress(@g, %join)\n\
         define i32 @f(i1 %a, i1 %b) {\nentry:\n  br i1 %a, label %l, label %r\nl:\n  br label %join\n\
         r:\n  br label %join\njoin:\n  %p = phi i1 [ true, %l ], [ %b, %r ]\n  \
         br i1 %p, label %y, label %n\ny:\n  %z = zext i1 %p to i32\n  ret i32 %z\nn:\n  ret i32 0\n}\n\
         define i32 @g(i1 %a) {\nentry:\n  br i1 %a, label %l, label %join\nl:\n  br label %join\n\
         join:\n  %p = phi i1 [ true, %l ], [ false, %entry ]\n  br i1 %p, label %y, label %n\n\
         y:\n  ret i32 1\nn:\n  ret i32 0\n}\n",
        branch_only(),
    );
    assert_eq!(text.matches("phi i1").count(), 2, "{text}");
}

#[test]
fn a_shared_compare_is_copied_to_each_branch() {
    // Value numbering leaves one compare for two branches; each branch
    // gets its own copy as the last instruction of its block so code
    // generation can fuse compare and jump.
    let text = after(
        "declare void @h()\ndefine i32 @f(i32 %a) {\nentry:\n  %c = icmp sgt i32 %a, 1\n  \
         call void @h()\n  br i1 %c, label %one, label %two\none:\n  call void @h()\n  \
         br i1 %c, label %two, label %three\ntwo:\n  ret i32 2\nthree:\n  ret i32 3\n}\n",
        branch_only(),
    );
    assert_eq!(text.matches("icmp sgt").count(), 2, "{text}");
    for block in text.split("\n\n").flat_map(|f| f.split(":\n").skip(1)) {
        let lines: Vec<&str> = block.lines().map(str::trim).collect();
        if let Some(i) = lines.iter().position(|l| l.starts_with("br i1")) {
            assert!(lines[i - 1].contains("icmp sgt"), "{block}");
        }
    }
}

#[test]
fn a_compare_moved_to_the_end_does_not_steal_the_next_compares_index() {
    // Two compares in the same block: the first is moved to the end so
    // it fuses with this block's branch. The second is used by the
    // successor, which must copy that compare, not the one just moved.
    let text = after(
        "define i32 @f(i32 %a, i32 %b) {\nentry:\n  %ca = icmp eq i32 %a, 0\n           %cb = icmp eq i32 %b, 0\n  br i1 %ca, label %t, label %f\n         t:\n  br i1 %cb, label %z, label %f\nz:\n  ret i32 0\nf:\n  ret i32 1\n}\n",
        branch_only(),
    );
    let t = text.split("\nt:\n").nth(1).expect(&text);
    let before_br = t.split("br i1").next().unwrap();
    assert!(
        before_br.contains("icmp eq i32 %r1, 0") || before_br.contains("icmp eq i32 %b, 0"),
        "{text}"
    );
    assert!(
        !before_br.contains("icmp eq i32 %r0, 0") && !before_br.contains("icmp eq i32 %a, 0"),
        "{text}"
    );
}

#[test]
fn a_double_stored_float_negation_is_the_original_compare() {
    // `!!(x < y)` is two stored xors of `fcmp olt`. Folding the first to
    // `uge` must invert that with the floating complement (`olt`), not
    // the integer one (`ult`), so a NaN operand stays false.
    let text = after(
        "declare void @use(i1)\ndefine i32 @f(double %x, double %y) {\nentry:\n           %c = fcmp olt double %x, %y\n  %n1 = xor i1 %c, true\n  %n2 = xor i1 %n1, true\n           call void @use(i1 %n2)\n  ret i32 0\n}\n",
        branch_only(),
    );
    assert!(text.contains("fcmp olt double"), "{text}");
    assert!(!text.contains("fcmp ult"), "{text}");
    assert!(!text.contains("xor"), "{text}");
}

#[test]
fn empty_blocks_are_bypassed_but_preheaders_stay() {
    let text = after(
        "define i32 @f(i1 %a, i32 %n) {\nentry:\n  br i1 %a, label %e, label %out\ne:\n  br label %out\n\
         out:\n  br label %pre\npre:\n  br label %loop\n\
         loop:\n  %i = phi i32 [ 0, %pre ], [ %j, %loop ]\n  %j = add i32 %i, 1\n  \
         %c = icmp slt i32 %j, %n\n  br i1 %c, label %loop, label %done\ndone:\n  ret i32 %j\n}\n\
         define i32 @g(i1 %a) {\nentry:\n  br i1 %a, label %e, label %out\ne:\n  br label %out\n\
         out:\n  %v = phi i32 [ 1, %e ], [ 2, %entry ]\n  ret i32 %v\n}\n",
        branch_only(),
    );
    // In @f the empty block goes; in @g the edge from `entry` would be
    // critical with a phi copy on it, so `e` stays.
    assert_eq!(text.matches("\ne:").count(), 1, "{text}");
    assert!(text.contains("pre:"), "{text}");
}

#[test]
fn a_stored_negation_is_the_inverse_compare() {
    // `r = !(x < y)` is `fcmp uge` (true for NaN, like the negation), and
    // `!!p` and `unlikely(!p)` (`xor` twice or three times, then widened)
    // are the compare itself.
    let text = after(
        "declare void @use(i1)\ndefine i32 @f(double %x, double %y, i32 %a, ptr %p) {\nentry:\n  \
         %c = fcmp olt double %x, %y\n  %n = xor i1 %c, true\n  call void @use(i1 %n)\n  \
         %d = icmp slt i32 %a, 5\n  %m = xor i1 true, %d\n  call void @use(i1 %m)\n  \
         %e = icmp ne ptr %p, null\n  %n1 = xor i1 %e, true\n  %n2 = xor i1 %n1, true\n  \
         %n3 = xor i1 %n2, true\n  %z = zext i1 %n3 to i32\n  %w = sext i32 %z to i64\n  \
         %t = icmp ne i64 %w, 0\n  br i1 %t, label %one, label %two\none:\n  ret i32 1\n\
         two:\n  ret i32 2\n}\n",
        branch_only(),
    );
    assert!(text.contains("fcmp uge double"), "{text}");
    assert!(text.contains("icmp sge i32"), "{text}");
    assert!(!text.contains("xor"), "{text}");
    assert!(!text.contains("ext"), "{text}");
    assert!(text.contains("label %two, label %one"), "{text}");
}

#[test]
fn an_integer_phi_compared_with_a_constant_is_threaded() {
    // `if (!(tt == 3 ? 1 : conv()))`: the constant side jumps straight
    // on, the call's side compares its own result.
    let text = after(
        "declare i32 @conv()\ndefine i32 @f(i32 %tt) {\nentry:\n  %c = icmp eq i32 %tt, 3\n  \
         br i1 %c, label %one, label %call\none:\n  br label %join\ncall:\n  %r = call i32 @conv()\n  \
         br label %join\njoin:\n  %x = phi i32 [ 1, %one ], [ %r, %call ]\n  %z = icmp eq i32 %x, 0\n  \
         br i1 %z, label %bad, label %good\nbad:\n  ret i32 -1\ngood:\n  ret i32 0\n}\n",
        branch_only(),
    );
    assert!(!text.contains("phi"), "{text}");
    assert!(text.contains("label %good, label %call"), "{text}");
    assert!(text.contains("icmp eq i32 %r"), "{text}");
}

#[test]
fn values_carried_through_an_and_chain_get_their_own_joins() {
    // `do {} while (*++s == *++m && *++s == *++m && s < end)`: the join
    // blocks carry `s` and `m` as well as the boolean. Threading them
    // gives the targets their own phis, and the result still verifies.
    let ir = "define ptr @f(ptr %s0, ptr %m0, ptr %end) {\nentry:\n  br label %top\n\
         top:\n  %s = phi ptr [ %s0, %entry ], [ %s3, %latch ]\n  %m = phi ptr [ %m0, %entry ], [ %m3, %latch ]\n  \
         %s1 = getelementptr i8, ptr %s, i64 1\n  %a = load i8, ptr %s1\n  %m1 = getelementptr i8, ptr %m, i64 1\n  \
         %b = load i8, ptr %m1\n  %c = icmp eq i8 %a, %b\n  br i1 %c, label %rhs, label %no\n\
         rhs:\n  %s2 = getelementptr i8, ptr %s1, i64 1\n  %d = load i8, ptr %s2\n  %m2 = getelementptr i8, ptr %m1, i64 1\n  \
         %e = load i8, ptr %m2\n  %g = icmp eq i8 %d, %e\n  br label %join\nno:\n  br label %join\n\
         join:\n  %p = phi i1 [ %g, %rhs ], [ false, %no ]\n  %s3 = phi ptr [ %s2, %rhs ], [ %s1, %no ]\n  \
         %m3 = phi ptr [ %m2, %rhs ], [ %m1, %no ]\n  br i1 %p, label %latch, label %out\n\
         latch:\n  %lt = icmp ult ptr %s3, %end\n  br i1 %lt, label %top, label %out\n\
         out:\n  %r = phi ptr [ %s3, %join ], [ %s3, %latch ]\n  ret ptr %r\n}\n";
    let text = after(ir, branch_only());
    assert!(!text.contains("phi i1"), "{text}");
    // The latch and the exit each merge the pointers themselves.
    assert!(text.matches("phi ptr").count() >= 4, "{text}");
    super::super::compile_with(&format!("{HEAD}{ir}"), Passes::ALL)
        .unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn inlining_keeps_widely_used_helpers_and_callee_locals_to_hot_sites() {
    // @h (cost 10) is called from 33 places, all behind a condition (half
    // the entry frequency): it stays a call there, while the tiny @t is
    // still copied. @buf keeps a local in memory: copied at the entry
    // (as often as the caller runs), not in the conditional arm.
    let mut body = chain("h", "", 10);
    body += "define i32 @t(i32 %x) {\nentry:\n  %y = add i32 %x, 1\n  ret i32 %y\n}\n";
    body += concat!(
        "declare void @use(ptr)\n",
        "define i32 @buf(i32 %x) {\nentry:\n  %s = alloca i32, align 4\n",
        "  store i32 %x, ptr %s\n  call void @use(ptr %s)\n  %v = load i32, ptr %s\n  ret i32 %v\n}\n",
    );
    body += "define i32 @f(i32 %x, i1 %c) {\nentry:\n  %e = call i32 @buf(i32 %x)\n  br i1 %c, label %arm, label %out\narm:\n";
    let mut prev = "%e".to_string();
    for k in 0..33 {
        body += &format!("  %h{k} = call i32 @h(i32 {prev})\n");
        prev = format!("%h{k}");
    }
    body += &format!(
        "  %tt = call i32 @t(i32 {prev})\n  %b2 = call i32 @buf(i32 %tt)\n  br label %out\n"
    );
    body += "out:\n  %r = phi i32 [ %e, %entry ], [ %b2, %arm ]\n  ret i32 %r\n}\n";
    let text = after(
        &body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let f = text.split("define i32 @f").nth(1).unwrap();
    assert_eq!(f.matches("call i32 @h").count(), 33, "{text}");
    assert!(!f.contains("call i32 @t("), "{text}");
    assert_eq!(f.matches("call i32 @buf").count(), 1, "{text}");
    let arm = f.split("arm:").nth(1).unwrap();
    assert!(arm.contains("call i32 @buf"), "{text}");
}

#[test]
fn inlining_keeps_internal_functions_whose_labels_are_still_taken() {
    // No call reaches @jt or @kb, but a static table and @f hold
    // addresses of their blocks: neither may be deleted.
    let body = concat!(
        "@tab = internal global [1 x ptr] [ptr blockaddress(@jt, %a)]\n",
        "define internal i32 @jt(ptr %p) {\nentry:\n  indirectbr ptr %p, [label %a, label %b]\n",
        "a:\n  ret i32 1\nb:\n  ret i32 2\n}\n",
        "define internal i32 @kb(ptr %p) {\nentry:\n  indirectbr ptr %p, [label %c]\nc:\n  ret i32 3\n}\n",
        "define ptr @f() {\nentry:\n  ret ptr blockaddress(@kb, %c)\n}\n",
        "define ptr @g() {\nentry:\n  ret ptr @tab\n}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    assert!(text.contains("define internal i32 @jt"), "{text}");
    assert!(text.contains("define internal i32 @kb"), "{text}");
}

#[test]
fn inlining_skips_labelled_asm_empty_struct_joins_and_overaligned_locals() {
    // A label in @lab's asm would be defined twice; @empty's two returns
    // have nothing to join; @big's one-byte local takes 4 KiB of frame
    // once its alignment is counted.
    let body = concat!(
        "define i32 @lab(i32 %x) {\nentry:\n  call void asm sideeffect \"done:\", \"~{memory}\"()\n  ret i32 %x\n}\n",
        "define {} @empty(i1 %c) {\nentry:\n  br i1 %c, label %l, label %r\n",
        "l:\n  ret {} zeroinitializer\nr:\n  ret {} zeroinitializer\n}\n",
        "declare void @use(ptr)\n",
        "define i32 @big(i32 %x) {\nentry:\n  %s = alloca i8, align 4096\n  call void @use(ptr %s)\n  ret i32 %x\n}\n",
        "define i32 @f(i32 %x, i1 %c) {\nentry:\n  %a = call i32 @lab(i32 %x)\n  %e = call {} @empty(i1 %c)\n",
        "  %b = call i32 @big(i32 %a)\n  ret i32 %b\n}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let f = text.split("define i32 @f(").nth(1).unwrap();
    assert!(f.contains("call i32 @lab"), "{text}");
    assert!(f.contains("call {} @empty"), "{text}");
    assert!(f.contains("call i32 @big"), "{text}");
}

#[test]
fn inlining_judges_a_callee_by_its_finished_body() {
    // @leaf brings 200 bytes of locals. @mid takes two copies and so
    // holds 400, over the 256-byte limit for a callee: @f keeps its call.
    let body = concat!(
        "declare void @use(ptr)\n",
        "define i32 @leaf(i32 %x) {\nentry:\n  %s = alloca [200 x i8], align 1\n",
        "  call void @use(ptr %s)\n  ret i32 %x\n}\n",
        "define i32 @mid(i32 %x) {\nentry:\n  %a = call i32 @leaf(i32 %x)\n",
        "  %b = call i32 @leaf(i32 %a)\n  ret i32 %b\n}\n",
        "define i32 @f(i32 %x) {\nentry:\n  %r = call i32 @mid(i32 %x)\n  ret i32 %r\n}\n",
    );
    let text = after(
        body,
        Passes {
            inlining: true,
            ..Passes::NONE
        },
    );
    let mid = text
        .split("define i32 @mid(")
        .nth(1)
        .unwrap()
        .split("define")
        .next()
        .unwrap();
    assert!(!mid.contains("call i32 @leaf"), "{text}");
    let f = text.split("define i32 @f(").nth(1).unwrap();
    assert!(f.contains("call i32 @mid"), "{text}");
}

/// `@f`'s body after the M23 simplification pass alone.
fn simplified(body: &str) -> String {
    let mut m = module(body);
    let changed = simplify::run(&mut m.funcs[0]);
    verify_module(&m).unwrap_or_else(|e| panic!("{e}"));
    let text = print_module(&m).unwrap_or_else(|e| panic!("{e}"));
    assert!(changed, "{text}");
    text
}

#[test]
fn identities_with_a_constant_go() {
    let text = simplified(
        "define i64 @f(i64 %x, i32 %y) {\nentry:\n  %a = add i64 %x, 0\n  %b = or i64 0, %a\n  \
         %c = mul i64 %b, 1\n  %d = and i64 %c, -1\n  %e = shl i64 %d, 0\n  %f = sdiv i64 %e, 1\n  \
         %g = xor i64 %f, 0\n  %h = sub i64 %g, 0\n  %z = mul i32 %y, 0\n  %w = srem i32 %y, 1\n  \
         %s = add i32 %z, %w\n  %t = sext i32 %s to i64\n  %r = add i64 %h, %t\n  ret i64 %r\n}\n",
    );
    for gone in [
        " mul ",
        " or ",
        " and ",
        " shl ",
        " sdiv ",
        " xor ",
        " sub ",
        " srem ",
        "add i64 %r0, 0",
    ] {
        assert!(!text.contains(gone), "{gone} in\n{text}");
    }
    assert!(text.contains("sext i32 0 to i64"), "{text}");
    // `0 - x` and `x / 3` are not identities.
    let mut m = module(
        "define i32 @f(i32 %x) {\nentry:\n  %a = sub i32 0, %x\n  %b = udiv i32 %a, 3\n  ret i32 %b\n}\n",
    );
    assert!(!simplify::run(&mut m.funcs[0]));
    // Division and remainder by zero are left alone.
    let mut m = module(
        "define i32 @f(i32 %x) {\nentry:\n  %a = udiv i32 %x, 0\n  %b = sdiv i32 %a, 0\n  \
         %c = urem i32 %b, 0\n  %d = srem i32 %c, 0\n  ret i32 %d\n}\n",
    );
    assert!(!simplify::run(&mut m.funcs[0]));
}

#[test]
fn compares_move_onto_a_sum_only_when_the_sum_is_used() {
    // `%y` is used by the return, so `%x == 5` becomes `%y == 8`.
    let text = simplified(
        "define i32 @f(i32 %x) {\nentry:\n  %y = add i32 %x, 3\n  %c = icmp eq i32 %x, 5\n  \
         %z = zext i1 %c to i32\n  %r = add i32 %y, %z\n  ret i32 %r\n}\n",
    );
    assert!(text.contains("icmp eq i32 %r1, 8"), "{text}");
    // An unused `%y` stays dead: the compare keeps testing `%x`.
    let mut m = module(
        "define i1 @f(i32 %x) {\nentry:\n  %y = add i32 %x, 3\n  %c = icmp eq i32 %x, 5\n  ret i1 %c\n}\n",
    );
    simplify::run(&mut m.funcs[0]);
    let text = print_module(&m).unwrap_or_else(|e| panic!("{e}"));
    assert!(text.contains("icmp eq i32 %r0, 5"), "{text}"); // Nor when `%y`'s only use is itself dead.
    let mut m = module(
        "define i1 @f(i32 %x) {\nentry:\n  %y = add i32 %x, 3\n  %u = mul i32 %y, 2\n  \
         %c = icmp eq i32 %x, 5\n  ret i1 %c\n}\n",
    );
    simplify::run(&mut m.funcs[0]);
    let text = print_module(&m).unwrap_or_else(|e| panic!("{e}"));
    assert!(text.contains("icmp eq i32 %r0, 5"), "{text}");
}

#[test]
fn division_by_a_power_of_two_becomes_shifts() {
    let text = simplified(
        "define i32 @f(i32 %x, i64 %y, i8 %z) {\nentry:\n  %a = udiv i32 %x, 16\n  %b = urem i32 %x, 8\n  \
         %c = sdiv i32 %x, 2\n  %d = srem i64 %y, 1024\n  %e = sdiv i8 %z, 4\n  \
         %s = add i32 %a, %b\n  %t = add i32 %s, %c\n  ret i32 %t\n}\n",
    );
    for want in [
        "lshr i32 %r0, 4",
        "and i32 %r0, 7",
        "lshr i32 %r0, 31",
        "ashr i64 %r1, 63",
        "lshr i64 ",
        "and i64 ",
        "ashr i8 %r2, 7",
    ] {
        assert!(text.contains(want), "{want} missing in\n{text}");
    }
    assert!(!text.contains("div ") && !text.contains("rem "), "{text}");
    // The most negative value is not a positive divisor, and neither is
    // a non-power of two: those stay divisions.
    let mut m = module(
        "define i32 @f(i32 %x) {\nentry:\n  %a = sdiv i32 %x, -2147483648\n  %b = srem i32 %a, 6\n  \
         %c = sdiv i32 %b, -4\n  ret i32 %c\n}\n",
    );
    assert!(!simplify::run(&mut m.funcs[0]));
}

#[test]
fn sign_extension_of_a_non_negative_value_is_a_zero_extension() {
    let text = simplified(
        "define i64 @f(i32 %x, i8 %b) {\nentry:\n  %s = lshr i32 %x, 7\n  %m = and i32 %s, 255\n  \
         %e = sext i32 %m to i64\n  %z = zext i8 %b to i32\n  %f = sext i32 %z to i64\n  \
         %u = urem i32 %x, 100\n  %g = sext i32 %u to i64\n  %r1 = add i64 %e, %f\n  \
         %r = add i64 %r1, %g\n  ret i64 %r\n}\n",
    );
    assert!(!text.contains("sext"), "{text}");
    // Not when the sign bit may be set.
    let mut m = module(
        "define i64 @f(i32 %x) {\nentry:\n  %a = and i32 %x, -256\n  %e = sext i32 %a to i64\n  \
         %s = ashr i32 %x, 3\n  %g = sext i32 %s to i64\n  %r = add i64 %e, %g\n  ret i64 %r\n}\n",
    );
    assert!(!simplify::run(&mut m.funcs[0]));
}

/// A loop reading `@ext` (may be preempted: its address comes from the
/// GOT), `@mine` (internal: `%rip`-relative) and `@tl` (thread-local).
const SYMBOL_LOOP: &str = concat!(
    "@ext = external global i32\n",
    "@mine = internal global i32 0\n",
    "@tl = external thread_local global i32\n",
    "define i32 @f(i32 %n) {\n",
    "entry:\n",
    "  br label %header\n",
    "header:\n",
    "  %i = phi i32 [ 0, %entry ], [ %next, %body ]\n",
    "  %s = phi i32 [ 0, %entry ], [ %s3, %body ]\n",
    "  %c = icmp slt i32 %i, %n\n",
    "  br i1 %c, label %body, label %exit\n",
    "body:\n",
    "  %a = load i32, ptr @ext\n",
    "  %b = load i32, ptr @mine\n",
    "  %t = load i32, ptr @tl\n",
    "  %s1 = add i32 %s, %a\n",
    "  %s2 = add i32 %s1, %b\n",
    "  %s3 = add i32 %s2, %t\n",
    "  store i32 %s3, ptr @ext\n",
    "  %next = add i32 %i, 1\n",
    "  br label %header\n",
    "exit:\n",
    "  ret i32 %s\n",
    "}\n",
);

#[test]
fn licm_hoists_a_got_address_out_of_a_loop() {
    let text = after(
        SYMBOL_LOOP,
        Passes {
            licm: true,
            ..Passes::NONE
        },
    );
    let body = text.split("body:").nth(1).unwrap();
    // `@ext` is read once, before the loop; the loop uses the value.
    assert!(!body.contains("@ext"), "{text}");
    let before = text.split("header:").next().unwrap();
    assert!(before.contains("@ext"), "{text}");
    // Locally bound and thread-local symbols stay where they were.
    assert!(!before.contains("getelementptr i8, ptr @mine"), "{text}");
    assert!(text.contains("ptr @mine"), "{text}");
    assert!(body.contains("ptr @tl"), "{text}");
}

#[test]
fn symbol_hoisting_is_off_at_o0() {
    let text = after(SYMBOL_LOOP, Passes::NONE);
    let body = text.split("body:").nth(1).unwrap();
    assert_eq!(body.matches("ptr @ext").count(), 2, "{text}");
}

/// Two computed gotos over the same labels.
const TWO_GOTOS: &str = concat!(
    "@t = global [2 x ptr] [ptr blockaddress(@f, %a), ptr blockaddress(@f, %b)]\n",
    "define i32 @f(i64 %k, i32 %x) {\n",
    "entry:\n",
    "  %p = getelementptr [2 x ptr], ptr @t, i64 0, i64 %k\n",
    "  %d = load ptr, ptr %p\n",
    "  indirectbr ptr %d, [label %a, label %b]\n",
    "a:\n",
    "  %v = phi i32 [ %x, %entry ], [ %w, %b ]\n",
    "  %c = icmp eq i32 %v, 0\n",
    "  br i1 %c, label %done, label %b\n",
    "b:\n",
    "  %w = phi i32 [ %x, %entry ], [ %v, %a ], [ %w1, %b ]\n",
    "  %w1 = add i32 %w, -1\n",
    "  %e = load ptr, ptr @t\n",
    "  indirectbr ptr %e, [label %a, label %b]\n",
    "done:\n",
    "  ret i32 %v\n",
    "}\n",
);

#[test]
fn computed_gotos_with_one_label_list_share_one_dispatch_block() {
    let text = after(
        TWO_GOTOS,
        Passes {
            dispatch: true,
            ..Passes::NONE
        },
    );
    assert_eq!(text.matches("indirectbr").count(), 1, "{text}");
    assert!(text.contains("hcc.dispatch"), "{text}");
    // Each label's phi now has one entry from the dispatch block.
    let a = text.split("\na:").nth(1).unwrap().lines().nth(1).unwrap();
    assert_eq!(a.matches("%hcc.dispatch").count(), 1, "{text}");
}

#[test]
fn a_single_computed_goto_is_left_alone() {
    let body = TWO_GOTOS
        .replace(
            "  %e = load ptr, ptr @t\n  indirectbr ptr %e, [label %a, label %b]\n",
            "  br label %a\n",
        )
        .replace("[ %v, %a ], [ %w1, %b ]", "[ %v, %a ]");
    let text = after(
        &body,
        Passes {
            dispatch: true,
            ..Passes::NONE
        },
    );
    assert!(!text.contains("hcc.dispatch"), "{text}");
}

#[test]
fn dce_removes_a_cycle_of_phis_nothing_else_uses() {
    let body = concat!(
        "define i32 @f(i32 %n) {\n",
        "entry:\n",
        "  br label %header\n",
        "header:\n",
        "  %i = phi i32 [ 0, %entry ], [ %next, %header ]\n",
        "  %dead = phi i32 [ 7, %entry ], [ %dead2, %header ]\n",
        "  %dead2 = phi i32 [ %dead, %header ], [ 1, %entry ]\n",
        "  %next = add i32 %i, 1\n",
        "  %c = icmp slt i32 %next, %n\n",
        "  br i1 %c, label %header, label %exit\n",
        "exit:\n",
        "  ret i32 %i\n",
        "}\n",
    );
    let text = after(
        body,
        Passes {
            dce: true,
            ..Passes::NONE
        },
    );
    assert_eq!(text.matches(" phi ").count(), 1, "{text}");
}

#[test]
fn a_got_address_used_once_per_call_stays_in_the_loop() {
    let body = SYMBOL_LOOP
        .replace("define i32 @f", "declare void @g()\ndefine i32 @f")
        .replace("  store i32 %s3, ptr @ext\n", "  call void @g()\n");
    let text = after(
        &body,
        Passes {
            licm: true,
            ..Passes::NONE
        },
    );
    let body = text.split("body:").nth(1).unwrap();
    assert!(body.contains("load i32, ptr @ext"), "{text}");
}

/// M39: scalar replacement, then register promotion.
fn split(body: &str) -> String {
    after(
        body,
        Passes {
            sra: true,
            mem2reg: true,
            ..Passes::NONE
        },
    )
}

#[test]
fn sra_splits_a_struct_copied_in_and_read_by_field() {
    // The DOOM cmap_to_fb shape: c = colors[i] (a 4-byte memmove into a
    // local struct), then reads of a field through an offset.
    let body = concat!(
        "@colors = internal global [256 x i32] zeroinitializer\n",
        "declare void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1)\n",
        "define i32 @f(i64 %i) {\n",
        "entry:\n",
        "  %c = alloca [4 x i8], align 4\n",
        "  %s = getelementptr inbounds [256 x i32], ptr @colors, i64 0, i64 %i\n",
        "  call void @llvm.memmove.p0.p0.i64(ptr %c, ptr %s, i64 4, i1 false)\n",
        "  %p = getelementptr inbounds i8, ptr %c, i64 0\n",
        "  %a = load i16, ptr %p, align 4\n",
        "  %q = getelementptr inbounds i8, ptr %c, i64 2\n",
        "  %b = load i8, ptr %q, align 1\n",
        "  %y = zext i16 %a to i32\n",
        "  %z = zext i8 %b to i32\n",
        "  %r = add i32 %y, %z\n",
        "  ret i32 %r\n",
        "}\n",
    );
    let text = split(body);
    assert!(!text.contains("alloca"), "{text}");
    assert!(!text.contains("call void @llvm.memmove"), "{text}");
    // Each field is loaded from the source of the copy.
    assert_eq!(text.matches("load i16").count(), 1, "{text}");
    assert_eq!(text.matches("load i8").count(), 1, "{text}");
}

#[test]
fn sra_copies_a_struct_out_field_by_field_when_the_fields_cover_it() {
    let body = concat!(
        "declare void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)\n",
        "define void @f(ptr %out, i32 %x, i32 %y) {\n",
        "entry:\n",
        "  %s = alloca [8 x i8], align 4\n",
        "  store i32 %x, ptr %s, align 4\n",
        "  %q = getelementptr inbounds i8, ptr %s, i64 4\n",
        "  store i32 %y, ptr %q, align 4\n",
        "  call void @llvm.memcpy.p0.p0.i64(ptr %out, ptr %s, i64 8, i1 false)\n",
        "  ret void\n",
        "}\n",
    );
    let text = split(body);
    assert!(!text.contains("alloca"), "{text}");
    assert!(text.contains("store i32 %r1, ptr %r0"), "{text}");
    assert_eq!(text.matches("store i32").count(), 2, "{text}");
}

#[test]
fn sra_leaves_aggregates_it_cannot_prove_alone() {
    for (why, body) in [
        (
            "the address escapes to a call",
            "declare void @g(ptr)\ndefine i32 @f() {\nentry:\n  %s = alloca [8 x i8], align 4\n  \
             call void @g(ptr %s)\n  %q = getelementptr inbounds i8, ptr %s, i64 4\n  \
             %r = load i32, ptr %q\n  ret i32 %r\n}\n",
        ),
        (
            "a copy out would lose bytes no field covers",
            "declare void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)\n\
             define void @f(ptr %out, ptr %in) {\nentry:\n  %s = alloca [8 x i8], align 4\n  \
             call void @llvm.memcpy.p0.p0.i64(ptr %s, ptr %in, i64 8, i1 false)\n  \
             store i32 1, ptr %s\n  \
             call void @llvm.memcpy.p0.p0.i64(ptr %out, ptr %s, i64 8, i1 false)\n  ret void\n}\n",
        ),
        (
            "two fields overlap",
            "define i32 @f(i64 %x) {\nentry:\n  %s = alloca [8 x i8], align 8\n  \
             store i64 %x, ptr %s\n  %q = getelementptr inbounds i8, ptr %s, i64 4\n  \
             %r = load i32, ptr %q\n  ret i32 %r\n}\n",
        ),
        (
            "a volatile copy",
            "declare void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)\n\
             define i32 @f(ptr %in) {\nentry:\n  %s = alloca [8 x i8], align 4\n  \
             call void @llvm.memcpy.p0.p0.i64(ptr %s, ptr %in, i64 8, i1 true)\n  \
             %q = getelementptr inbounds i8, ptr %s, i64 4\n  \
             %r = load i32, ptr %q\n  ret i32 %r\n}\n",
        ),
        (
            "a variable index",
            "define i32 @f(i64 %i) {\nentry:\n  %s = alloca [2 x i32], align 4\n  \
             store i32 1, ptr %s\n  %q = getelementptr inbounds [2 x i32], ptr %s, i64 0, i64 %i\n  \
             %r = load i32, ptr %q\n  ret i32 %r\n}\n",
        ),
    ] {
        let text = split(body);
        assert!(text.contains("alloca"), "{why}:\n{text}");
    }
}

/// M39: load elimination alone (value numbering off).
fn loads_removed(body: &str) -> String {
    after(
        body,
        Passes {
            loadelim: true,
            ..Passes::NONE
        },
    )
}

#[test]
fn loadelim_reuses_a_dominating_load_and_a_stored_value() {
    let body = concat!(
        "@g = internal global [4 x i32] zeroinitializer\n",
        "define i32 @f(ptr %p, i1 %c) {\n",
        "entry:\n",
        "  %a = load i32, ptr getelementptr inbounds ([4 x i32], ptr @g, i64 0, i64 1)\n",
        "  store i32 7, ptr %p\n",
        "  br i1 %c, label %t, label %e\n",
        "t:\n",
        "  %b = load i32, ptr getelementptr inbounds ([4 x i32], ptr @g, i64 0, i64 1)\n",
        "  %v = load i32, ptr %p\n",
        "  %s = add i32 %b, %v\n",
        "  ret i32 %s\n",
        "e:\n",
        "  ret i32 %a\n",
        "}\n",
    );
    let text = loads_removed(body);
    // @g is internal and only loaded, so the store through %p cannot
    // change it; the load of %p reads the 7 just stored.
    assert_eq!(text.matches("load i32").count(), 1, "{text}");
    assert!(text.contains("add i32 %r2, 7"), "{text}");
}

#[test]
fn loadelim_keeps_loads_that_may_see_a_new_value() {
    for (why, body) in [
        (
            "a store through a pointer may write an external global",
            "@g = global i32 0\ndefine i32 @f(ptr %p) {\nentry:\n  %a = load i32, ptr @g\n  \
             store i32 1, ptr %p\n  %b = load i32, ptr @g\n  %s = add i32 %a, %b\n  ret i32 %s\n}\n",
        ),
        (
            "a call may write a global",
            "@g = internal global i32 0\ndeclare void @h()\ndefine i32 @f() {\nentry:\n  \
             %a = load i32, ptr @g\n  call void @h()\n  %b = load i32, ptr @g\n  \
             %s = add i32 %a, %b\n  ret i32 %s\n}\n",
        ),
        (
            "a volatile load",
            "define i32 @f(ptr %p) {\nentry:\n  %a = load i32, ptr %p\n  \
             %b = load volatile i32, ptr %p\n  %s = add i32 %a, %b\n  ret i32 %s\n}\n",
        ),
        (
            "two different pointers",
            "define i32 @f(ptr %p, ptr %q) {\nentry:\n  %a = load i32, ptr %p\n  \
             store i32 1, ptr %q\n  %b = load i32, ptr %p\n  %s = add i32 %a, %b\n  ret i32 %s\n}\n",
        ),
        (
            "a loop back edge",
            "define i32 @f(ptr %p, ptr %q) {\nentry:\n  %a = load i32, ptr %p\n  br label %l\n\
             l:\n  %b = load i32, ptr %p\n  store i32 %b, ptr %q\n  %c = icmp eq i32 %b, %a\n  \
             br i1 %c, label %l, label %x\nx:\n  ret i32 %b\n}\n",
        ),
        (
            "a local whose address escapes",
            "declare void @h(ptr)\ndefine i32 @f() {\nentry:\n  %v = alloca [2 x i32], align 4\n  \
             call void @h(ptr %v)\n  %a = load i32, ptr %v\n  call void @h(ptr null)\n  \
             %b = load i32, ptr %v\n  %s = add i32 %a, %b\n  ret i32 %s\n}\n",
        ),
    ] {
        let text = loads_removed(body);
        assert_eq!(text.matches(" load ").count(), 2, "{why}:\n{text}");
    }
}

#[test]
fn loadelim_keeps_a_private_local_across_calls_and_stores_through_pointers() {
    let body = concat!(
        "declare void @h(ptr)\n",
        "define i32 @f(ptr %p, i64 %i) {\n",
        "entry:\n",
        "  %v = alloca [2 x i32], align 4\n",
        "  %e = getelementptr inbounds [2 x i32], ptr %v, i64 0, i64 1\n",
        "  store i32 5, ptr %e\n",
        "  call void @h(ptr %p)\n",
        "  store i32 6, ptr %p\n",
        "  %x = getelementptr inbounds [2 x i32], ptr %v, i64 0, i64 %i\n",
        "  %a = load i32, ptr %e\n",
        "  ret i32 %a\n",
        "}\n",
    );
    let text = loads_removed(body);
    assert!(!text.contains("load i32"), "{text}");
    assert!(text.contains("ret i32 5"), "{text}");
}

#[test]
fn m45_alwaysinline_runs_at_o0_with_guards() {
    // 1. alwaysinline helper is inlined at Passes::NONE; ordinary static helper is NOT.
    let body = concat!(
        "define internal i32 @ai(i32 %x) alwaysinline {
",
        "entry:
",
        "  %p = alloca i32, align 4
",
        "  store i32 %x, ptr %p
",
        "  %v = load i32, ptr %p
",
        "  %r = add i32 %v, 1
",
        "  ret i32 %r
",
        "}
",
        "define internal i32 @plain(i32 %x) {
",
        "entry:
",
        "  %r = add i32 %x, 2
",
        "  ret i32 %r
",
        "}
",
        "define i32 @caller(i32 %n) {
",
        "entry:
",
        "  br label %loop
",
        "loop:
",
        "  %a = call i32 @ai(i32 %n)
",
        "  %b = call i32 @plain(i32 %a)
",
        "  ret i32 %b
",
        "}
",
    );
    let text = after(body, Passes::NONE);
    assert!(
        !text.contains("call i32 @ai("),
        "alwaysinline must be inlined at -O0:
{text}"
    );
    assert!(
        text.contains("call i32 @plain("),
        "non-alwaysinline must NOT be inlined at -O0:
{text}"
    );
    // Entry alloca from @ai must be hoisted to @caller's entry block (before loop:).
    let entry_pos = text.find("entry:").expect("entry");
    let loop_pos = text.find("loop:").expect("loop");
    let alloca_pos = text.find("alloca ").expect("hoisted alloca");
    assert!(
        alloca_pos > entry_pos && alloca_pos < loop_pos,
        "alloca not hoisted to entry:
{text}"
    );
    // Dead internal alwaysinline helper is removed; plain helper remains.
    assert!(!text.contains("define internal i32 @ai("), "{text}");
    assert!(text.contains("define internal i32 @plain("), "{text}");

    // 2. Recursive alwaysinline is NOT inlined.
    let rec = concat!(
        "define internal i32 @rec(i32 %x) alwaysinline {
",
        "entry:
",
        "  %c = icmp eq i32 %x, 0
",
        "  br i1 %c, label %done, label %go
",
        "done:
",
        "  ret i32 0
",
        "go:
",
        "  %d = sub i32 %x, 1
",
        "  %r = call i32 @rec(i32 %d)
",
        "  ret i32 %r
",
        "}
",
        "define i32 @top(i32 %n) {
",
        "entry:
",
        "  %r = call i32 @rec(i32 %n)
",
        "  ret i32 %r
",
        "}
",
    );
    let text = after(rec, Passes::NONE);
    assert!(
        text.contains("call i32 @rec("),
        "recursive call must remain:
{text}"
    );

    // 3. setjmp caller does not inline a non-leaf alwaysinline callee.
    let sj = concat!(
        "declare i32 @setjmp(ptr)
",
        "declare i32 @ext(i32)
",
        "define available_externally i32 @big_ai(i32 %x) alwaysinline {
",
        "entry:
",
        "  %r = call i32 @ext(i32 %x)
",
        "  ret i32 %r
",
        "}
",
        "define i32 @sj_caller(ptr %b, i32 %x) {
",
        "entry:
",
        "  %s = call i32 @setjmp(ptr %b)
",
        "  %r = call i32 @big_ai(i32 %x)
",
        "  %t = add i32 %s, %r
",
        "  ret i32 %t
",
        "}
",
    );
    let text = after(sj, Passes::NONE);
    assert!(
        text.contains("call i32 @big_ai("),
        "non-leaf alwaysinline must not inline into setjmp caller:
{text}"
    );
    assert!(
        text.contains("define available_externally i32 @big_ai("),
        "available_externally body must remain when a site was not inlined:
{text}"
    );

    // 4. available_externally alwaysinline is inlined into normal caller and its dead body dropped.
    let ae = concat!(
        "define available_externally i32 @ae_ai(i32 %x) alwaysinline {
",
        "entry:
",
        "  %r = add i32 %x, 9
",
        "  ret i32 %r
",
        "}
",
        "define i32 @use_ae(i32 %x) {
",
        "entry:
",
        "  %r = call i32 @ae_ai(i32 %x)
",
        "  ret i32 %r
",
        "}
",
    );
    let text = after(ae, Passes::NONE);
    assert!(!text.contains("call i32 @ae_ai("), "{text}");
    assert!(
        !text.contains("define available_externally i32 @ae_ai("),
        "{text}"
    );
}

#[test]
fn m46_inline_hot_single_and_small_agg() {
    // 1. Hot-site callee above MEDIUM_COST (cost ~50 <= HOT_COST 96) is inlined at -O1,
    //    even with > 32 call sites, while -O0 leaves it untouched.
    let mut ir = String::from("define internal i32 @hot_helper(i32 %x) {\nentry:\n");
    let mut prev = "%x".to_string();
    for k in 0..48 {
        let next = format!("%a{k}");
        ir.push_str(&format!("  {next} = add i32 {prev}, 1\n"));
        prev = next;
    }
    ir.push_str(&format!("  ret i32 {prev}\n}}\n"));
    ir.push_str("define i32 @hot_caller(i32 %n) {\nentry:\n  br label %loop\nloop:\n");
    ir.push_str("  %i = phi i32 [ 0, %entry ], [ %ni, %loop ]\n");
    ir.push_str("  %s = phi i32 [ 0, %entry ], [ %ns, %loop ]\n");
    ir.push_str("  %v = call i32 @hot_helper(i32 %i)\n");
    ir.push_str("  %ns = add i32 %s, %v\n");
    ir.push_str("  %ni = add i32 %i, 1\n");
    ir.push_str("  %c = icmp slt i32 %ni, %n\n");
    ir.push_str("  br i1 %c, label %loop, label %done\ndone:\n  ret i32 %ns\n}\n");
    for k in 0..34 {
        ir.push_str(&format!(
            "define i32 @cold_{k}(i32 %x, i1 %c) {{\nentry:\n  br i1 %c, label %t, label %f\nt:\n  %r = call i32 @hot_helper(i32 %x)\n  ret i32 %r\nf:\n  ret i32 0\n}}\n"
        ));
    }
    let o1 = after(&ir, Passes::parse("inline").unwrap());
    let caller_pos = o1.find("define i32 @hot_caller").unwrap();
    let caller_end = o1[caller_pos..].find("\n}\n").unwrap() + caller_pos;
    assert!(
        !o1[caller_pos..caller_end].contains("call i32 @hot_helper("),
        "hot loop call site should inline hot_helper:\n{}",
        &o1[caller_pos..caller_end]
    );
    let o0 = after(&ir, Passes::NONE);
    let c0_pos = o0.find("define i32 @hot_caller").unwrap();
    let c0_end = o0[c0_pos..].find("\n}\n").unwrap() + c0_pos;
    assert!(
        o0[c0_pos..c0_end].contains("call i32 @hot_helper("),
        "-O0 must not inline non-alwaysinline helper into @hot_caller"
    );

    // 2. Single-site internal callee between 120 and 320 cost is inlined and removed.
    let mut single = String::from("define internal i32 @big_single(i32 %x) {\nentry:\n");
    let mut prev = "%x".to_string();
    for k in 0..160 {
        let next = format!("%s{k}");
        single.push_str(&format!("  {next} = add i32 {prev}, 1\n"));
        prev = next;
    }
    single.push_str(&format!("  ret i32 {prev}\n}}\n"));
    single.push_str(
        "define i32 @main_single(i32 %x) {\nentry:\n  %r = call i32 @big_single(i32 %x)\n  ret i32 %r\n}\n",
    );
    let o1s = after(&single, Passes::parse("inline").unwrap());
    assert!(
        !o1s.contains("call i32 @big_single("),
        "single-site internal callee should be inlined:\n{o1s}"
    );
    assert!(
        !o1s.contains("define internal i32 @big_single"),
        "dead single-site internal callee should be removed:\n{o1s}"
    );

    // 3. Small internal {i64, i64} helper (cost 17..32, above SMALL_COST) is inlined
    // into a loop inside a large caller (> CALLER_MAX) via the small_agg exception.
    let mut agg = String::from(
        "define internal { i64, i64 } @mk_val(i64 %a, i64 %b) {\nentry:\n  %slot = alloca [16 x i8], align 8\n  store i64 %a, ptr %slot, align 8\n  %v0 = load i64, ptr %slot, align 8\n",
    );
    let mut ap = "%v0".to_string();
    for k in 0..16 {
        let an = format!("%m{k}");
        agg.push_str(&format!("  {an} = add i64 {ap}, 1\n"));
        ap = an;
    }
    agg.push_str(&format!(
        "  %p1 = insertvalue {{ i64, i64 }} poison, i64 {ap}, 0\n  %p2 = insertvalue {{ i64, i64 }} %p1, i64 %b, 1\n  ret {{ i64, i64 }} %p2\n}}\n"
    ));
    agg.push_str("define i64 @use_val(i64 %n, i64 %b) {\nentry:\n");
    let mut up = "%b".to_string();
    for k in 0..320 {
        let un = format!("%u{k}");
        agg.push_str(&format!("  {un} = add i64 {up}, 1\n"));
        up = un;
    }
    agg.push_str(&format!(
        "  br label %loop\nloop:\n  %i = phi i64 [ 0, %entry ], [ %ni, %loop ]\n  %acc = phi i64 [ {up}, %entry ], [ %ns, %loop ]\n  %r = call {{ i64, i64 }} @mk_val(i64 %i, i64 %acc)\n  %x = extractvalue {{ i64, i64 }} %r, 0\n  %y = extractvalue {{ i64, i64 }} %r, 1\n  %s = add i64 %x, %y\n  %ns = add i64 %acc, %s\n  %ni = add i64 %i, 1\n  %c = icmp slt i64 %ni, %n\n  br i1 %c, label %loop, label %done\ndone:\n  ret i64 %ns\n}}\n"
    ));
    let o1a = after(&agg, Passes::parse("inline").unwrap());
    assert!(
        !o1a.contains("call { i64, i64 } @mk_val("),
        "small {{i64, i64}} helper should be inlined via small_agg:\n{o1a}"
    );
}

#[test]
fn m46_licm_hoists_safe_invariant_loads_and_wide_consts() {
    // 1. Invariant load of a global + 64-bit FNV prime in a call-free, store-free loop.
    let ir = concat!(
        "@g_buf = global ptr null, align 8\n",
        "define i64 @checksum(i64 %n) {\n",
        "entry:\n",
        "  br label %loop\n",
        "loop:\n",
        "  %i = phi i64 [ 0, %entry ], [ %ni, %loop ]\n",
        "  %h = phi i64 [ 14695981039346656037, %entry ], [ %nh, %loop ]\n",
        "  %buf = load ptr, ptr @g_buf, align 8\n",
        "  %p = getelementptr inbounds i32, ptr %buf, i64 %i\n",
        "  %v = load i32, ptr %p, align 4\n",
        "  %vz = zext i32 %v to i64\n",
        "  %x = xor i64 %h, %vz\n",
        "  %nh = mul i64 %x, 1099511628211\n",
        "  %ni = add i64 %i, 1\n",
        "  %c = icmp slt i64 %ni, %n\n",
        "  br i1 %c, label %loop, label %done\n",
        "done:\n",
        "  ret i64 %nh\n",
        "}\n",
    );
    let out = after(ir, Passes::parse("licm").unwrap());
    let loop_pos = out.find("loop:").unwrap();
    let before_loop = &out[..loop_pos];
    let in_loop = &out[loop_pos..];
    assert!(
        before_loop.contains("load ptr, ptr @g_buf"),
        "invariant global load should be hoisted to preheader:\n{out}"
    );
    assert!(
        !in_loop.contains("load ptr, ptr @g_buf"),
        "invariant global load should not remain in loop:\n{out}"
    );
    assert!(
        before_loop.contains("bitcast i64 1099511628211 to i64"),
        "wide 64-bit constant should be hoisted to preheader:\n{out}"
    );
    assert!(
        !in_loop.contains("1099511628211"),
        "wide 64-bit constant should not remain inline in loop:\n{out}"
    );

    // 2. Non-private global load in a loop with an arbitrary pointer store must NOT be hoisted.
    let aliased = concat!(
        "@g_ext = global i32 0, align 4\n",
        "define i32 @may_alias_loop(ptr %p, i32 %n) {\n",
        "entry:\n",
        "  br label %loop\n",
        "loop:\n",
        "  %i = phi i32 [ 0, %entry ], [ %ni, %loop ]\n",
        "  %s = phi i32 [ 0, %entry ], [ %ns, %loop ]\n",
        "  store i32 %i, ptr %p, align 4\n",
        "  %g = load i32, ptr @g_ext, align 4\n",
        "  %ns = add i32 %s, %g\n",
        "  %ni = add i32 %i, 1\n",
        "  %c = icmp slt i32 %ni, %n\n",
        "  br i1 %c, label %loop, label %done\n",
        "done:\n",
        "  ret i32 %ns\n",
        "}\n",
    );
    let out2 = after(aliased, Passes::parse("licm").unwrap());
    let loop_pos2 = out2.find("loop:").unwrap();
    assert!(
        out2[loop_pos2..].contains("load i32, ptr "),
        "potentially aliased external global load must remain in loop:\n{out2}"
    );
}

#[test]
fn m46_ivsr_eliminates_row_stride_ptrindex_in_nested_loops() {
    let ir = concat!(
        "@arr = global [25 x [25 x i64]] zeroinitializer, align 8\n",
        "define void @fill(i64 %n) {\n",
        "entry:\n",
        "  br label %outer\n",
        "outer:\n",
        "  %i = phi i64 [ 0, %entry ], [ %ni, %outer_latch ]\n",
        "  %co = icmp slt i64 %i, %n\n",
        "  br i1 %co, label %inner_pre, label %done\n",
        "inner_pre:\n",
        "  br label %inner\n",
        "inner:\n",
        "  %j = phi i64 [ 0, %inner_pre ], [ %nj, %inner ]\n",
        "  %row = getelementptr inbounds [25 x i64], ptr @arr, i64 %i\n",
        "  %cell = getelementptr inbounds i64, ptr %row, i64 %j\n",
        "  store i64 42, ptr %cell, align 8\n",
        "  %nj = add i64 %j, 1\n",
        "  %ci = icmp slt i64 %nj, 25\n",
        "  br i1 %ci, label %inner, label %outer_latch\n",
        "outer_latch:\n",
        "  %ni = add i64 %i, 1\n",
        "  br label %outer\n",
        "done:\n",
        "  ret void\n",
        "}\n",
    );
    let out = after(ir, Passes::parse("ivsr,dce").unwrap());
    // The 200-byte stride PtrIndex should be replaced by a pointer phi advancing by +200.
    assert!(
        out.contains("getelementptr i8, ptr ") && out.contains(", i64 200"),
        "expected pointer IV stepping by 200:\n{out}"
    );
    assert!(
        !out.contains("[25 x i64]"),
        "non-SIB stride PtrIndex should be eliminated:\n{out}"
    );
}

#[test]
fn m46_sra_splits_mixed_type_jsvalue_aggregate() {
    let ir = concat!(
        "declare void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1)\n",
        "define { i64, i64 } @dup_like(i64 %u, i64 %tag) {\n",
        "entry:\n",
        "  %v = alloca [16 x i8], align 8\n",
        "  %tmp = alloca [16 x i8], align 8\n",
        "  store i64 %u, ptr %v, align 8\n",
        "  %v_tag = getelementptr i8, ptr %v, i64 8\n",
        "  store i64 %tag, ptr %v_tag, align 8\n",
        "  %p = load ptr, ptr %v, align 8\n",
        "  %x = load i32, ptr %p, align 4\n",
        "  %x1 = add i32 %x, 1\n",
        "  store i32 %x1, ptr %p, align 4\n",
        "  call void @llvm.memmove.p0.p0.i64(ptr %tmp, ptr %v, i64 16, i1 false)\n",
        "  %r0 = load i64, ptr %tmp, align 8\n",
        "  %tmp1 = getelementptr i8, ptr %tmp, i64 8\n",
        "  %r1 = load i64, ptr %tmp1, align 8\n",
        "  %s0 = insertvalue { i64, i64 } poison, i64 %r0, 0\n",
        "  %s1 = insertvalue { i64, i64 } %s0, i64 %r1, 1\n",
        "  ret { i64, i64 } %s1\n",
        "}\n",
    );
    let out = after(ir, Passes::parse("sra,mem2reg,dce").unwrap());
    assert!(
        !out.contains("alloca"),
        "mixed-type aggregate allocas should be promoted:\n{out}"
    );
    assert!(
        !out.contains("call void @llvm.memmove"),
        "memmove should be eliminated:\n{out}"
    );
}

#[test]
fn m46_review_licm_keeps_shared_load_after_acquire() {
    let ir = concat!(
        "@flag = global i32 0, align 4\n",
        "@data = global i64 0, align 8\n",
        "define i64 @spin_read() {\n",
        "entry:\n",
        "  br label %loop\n",
        "loop:\n",
        "  %f = load atomic i32, ptr @flag acquire, align 4\n",
        "  %v = load i64, ptr @data, align 8\n",
        "  %ok = icmp eq i32 %f, 0\n",
        "  br i1 %ok, label %loop, label %done\n",
        "done:\n",
        "  ret i64 %v\n",
        "}\n",
    );
    let out = after(ir, Passes::parse("licm").unwrap());
    let loop_pos = out.find("loop:").unwrap();
    let done_pos = out.find("done:").unwrap();
    assert!(
        out[loop_pos..done_pos].contains("load i64, ptr"),
        "shared load must stay inside loop after acquire load:\n{out}"
    );
}

#[test]
fn m46_review_sra_caps_alignment_to_slot_alignment() {
    let ir = concat!(
        "define ptr @align16_union(i64 %x, i64 %tag) {\n",
        "entry:\n",
        "  %u = alloca [16 x i8], align 16\n",
        "  %t = getelementptr i8, ptr %u, i64 8\n",
        "  store i64 %x, ptr %u, align 16\n",
        "  store i64 %tag, ptr %t, align 8\n",
        "  %p = load ptr, ptr %u, align 16\n",
        "  ret ptr %p\n",
        "}\n",
    );
    let out = after(ir, Passes::parse("sra").unwrap());
    assert!(
        !out.contains("align 16"),
        "redirected i64/ptr accesses must cap alignment to 8:\n{out}"
    );
}

#[test]
fn m46_review_loop_call_does_not_inline_external_callee() {
    // An external callee of cost between SMALL_COST and MEDIUM_COST, called
    // only from a loop. The loop counts as warm only for internal callees,
    // so the external definition (which may be preempted) stays a call
    // unless the site is warm by frequency.
    let helper = |linkage: &str, name: &str| {
        let mut s = format!("define {linkage}i32 @{name}(i32 %x) {{\nentry:\n");
        let mut prev = "%x".to_string();
        for k in 0..10 {
            let next = format!("%h{k}");
            s.push_str(&format!("  {next} = add i32 {prev}, 1\n"));
            prev = next;
        }
        s.push_str(&format!("  ret i32 {prev}\n}}\n"));
        s
    };
    let caller = |name: &str, callee: &str| {
        // Seven halvings put the path into the loop at frequency 8; the
        // loop multiplies by 8, so the loop body is at 64, below the warm
        // threshold (128) but still inside a loop.
        let mut s = format!("define i32 @{name}(i32 %n, i1 %c0, i1 %c1, i1 %c2, i1 %c3, i1 %c4, i1 %c5, i1 %c6) {{\nentry:\n");
        for k in 0..7 {
            let next = if k == 6 {
                "loop".to_string()
            } else {
                format!("d{}", k + 1)
            };
            let here = if k == 0 {
                String::new()
            } else {
                format!("d{k}:\n")
            };
            s.push_str(&format!("{here}  br i1 %c{k}, label %out, label %{next}\n"));
        }
        s.push_str(&format!(
            "loop:\n  %i = phi i32 [ 0, %d6 ], [ %ni, %loop ]\n  %s = phi i32 [ 0, %d6 ], [ %ns, %loop ]\n  %v = call i32 @{callee}(i32 %i)\n  %ns = add i32 %s, %v\n  %ni = add i32 %i, 1\n  %c = icmp slt i32 %ni, %n\n  br i1 %c, label %loop, label %done\ndone:\n  ret i32 %ns\nout:\n  ret i32 0\n}}\n"
        ));
        s
    };
    let ext = helper("", "ext_mid") + &caller("use_ext", "ext_mid");
    let o1 = after(&ext, Passes::parse("inline").unwrap());
    assert!(
        o1.contains("call i32 @ext_mid("),
        "external loop callee must not be inlined:\n{o1}"
    );
    let int = helper("internal ", "int_mid") + &caller("use_int", "int_mid");
    let o1i = after(&int, Passes::parse("inline").unwrap());
    assert!(
        !o1i.contains("call i32 @int_mid("),
        "internal loop callee is still inlined:\n{o1i}"
    );
}

#[test]
fn m48_inline_o2_single_site_and_small_leaf() {
    // An internal single-site callee of ~400 instructions exceeds O1's
    // SINGLE_COST (320) so -O1 leaves the call, while -O2 inlines it.
    let mut ir = chain("big_helper", "", 380)
        .replace("define i32 @big_helper", "define internal i32 @big_helper");
    ir += "define i32 @caller(i32 %x) {
entry:
  %r = call i32 @big_helper(i32 %x)
  ret i32 %r
}
";
    let o1 = after(&ir, Passes::O1);
    let o2 = after(&ir, Passes::O2);
    assert!(
        o1.contains("call i32 @big_helper"),
        "O1 should keep >320 single-site call:
{o1}"
    );
    assert!(
        !o2.contains("call i32 @big_helper"),
        "O2 should inline >320 single-site call:
{o2}"
    );

    // A small leaf helper (cost ~10) called 40 times in a small caller
    // exceeds O1's 50% caller-growth cap (CALLER_MIN = 256), while O2
    // exempts small leaf callees up to SMALL_LEAF_BUDGET_O2.
    let mut ir2 = chain("leaf_hash", "", 10)
        .replace("define i32 @leaf_hash", "define internal i32 @leaf_hash");
    ir2 += "define i32 @checksum(i32 %x) {
entry:
";
    let mut prev = "%x".to_string();
    for k in 0..40 {
        ir2 += &format!(
            "  %h{k} = call i32 @leaf_hash(i32 {prev})
"
        );
        prev = format!("%h{k}");
    }
    ir2 += &format!(
        "  ret i32 {prev}
}}
"
    );
    let o1_leaf = after(&ir2, Passes::O1);
    let o2_leaf = after(&ir2, Passes::O2);
    let o1_calls = o1_leaf.matches("call i32 @leaf_hash").count();
    let o2_calls = o2_leaf.matches("call i32 @leaf_hash").count();
    assert!(
        o1_calls > 0,
        "O1 should hit caller budget on 40x small leaf:
{o1_leaf}"
    );
    assert_eq!(
        o2_calls, 0,
        "O2 should inline all 40 small leaf calls:
{o2_leaf}"
    );
}

#[test]
fn m50_loop_idiom_zero_and_splat_fill() {
    let ir = "define void @f(ptr %p, i64 %n) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %ni, %body ]
  %cmp = icmp slt i64 %i, %n
  br i1 %cmp, label %body, label %exit
body:
  %q = getelementptr inbounds i8, ptr %p, i64 %i
  store i8 0, ptr %q, align 1
  %ni = add i64 %i, 1
  br label %loop
exit:
  ret void
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.constfold = true;
    p.loop_idiom = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        text.contains("llvm.memset.p0.i64"),
        "expected llvm.memset lowering:\n{text}"
    );
}

#[test]
fn m50_loop_idiom_wide_const_fill() {
    let ir = "define void @f(ptr %p, i64 %n) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %ni, %body ]
  %cmp = icmp slt i64 %i, %n
  br i1 %cmp, label %body, label %exit
body:
  %q = getelementptr inbounds i32, ptr %p, i64 %i
  store i32 305419896, ptr %q, align 4
  %ni = add i64 %i, 1
  br label %loop
exit:
  ret void
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.constfold = true;
    p.loop_idiom = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        text.contains("store i64 "),
        "expected 64-bit wide store lowering:\n{text}"
    );
}

#[test]
fn m50_loop_idiom_memcpy_non_aliasing() {
    let ir = "define void @f(i64 %n) {
entry:
  %src = alloca [64 x i32], align 4
  %dst = alloca [64 x i32], align 4
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %ni, %body ]
  %cmp = icmp slt i64 %i, %n
  br i1 %cmp, label %body, label %exit
body:
  %ps = getelementptr inbounds i32, ptr %src, i64 %i
  %v = load i32, ptr %ps, align 4
  %pd = getelementptr inbounds i32, ptr %dst, i64 %i
  store i32 %v, ptr %pd, align 4
  %ni = add i64 %i, 1
  br label %loop
exit:
  ret void
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.constfold = true;
    p.loop_idiom = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        text.contains("llvm.memcpy.p0.p0.i64"),
        "expected llvm.memcpy lowering:\n{text}"
    );
}

#[test]
fn m50_loop_unroll_full_and_partial() {
    let ir = "define i64 @f(ptr %p) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %ni, %body ]
  %acc = phi i64 [ 0, %entry ], [ %nacc, %body ]
  %cmp = icmp slt i64 %i, 4
  br i1 %cmp, label %body, label %exit
body:
  %q = getelementptr inbounds i64, ptr %p, i64 %i
  %v = load i64, ptr %q, align 8
  %nacc = add i64 %acc, %v
  %ni = add i64 %i, 1
  br label %loop
exit:
  ret i64 %acc
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.loop_unroll = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert_eq!(
        text.matches("= load i64").count(),
        4,
        "expected 4 unrolled loads:\n{text}"
    );
}

#[test]
fn m50_loop_unroll_parallel_rotating_phis() {
    // Rotating loop-carried phis (x = y; y = z; z = x + y) must use
    // simultaneous single-step substitution when unrolling so chains
    // x -> y -> z -> t do not collapse transitively.
    let mut m = module(
        "define i64 @f() {
entry:
  br label %loop
loop:
  %x = phi i64 [ 1, %entry ], [ %y, %body ]
  %y = phi i64 [ 2, %entry ], [ %z, %body ]
  %z = phi i64 [ 3, %entry ], [ %t, %body ]
  %i = phi i64 [ 0, %entry ], [ %ni, %body ]
  %cmp = icmp slt i64 %i, 20
  br i1 %cmp, label %body, label %exit
body:
  %t = add i64 %x, %y
  %ni = add i64 %i, 1
  br label %loop
exit:
  %s1 = add i64 %x, %y
  %s2 = add i64 %s1, %z
  ret i64 %s2
}",
    );
    let mut p = Passes::NONE;
    p.loop_unroll = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    let adds: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("= add i64 ") && !l.contains(", 1"))
        .collect();
    assert!(adds.len() >= 6, "expected 4x unrolled body:\n{text}");
    for a in &adds {
        let rhs = a.split("= add i64 ").nth(1).unwrap();
        let parts: Vec<&str> = rhs.split(", ").collect();
        assert_ne!(
            parts[0], parts[1],
            "transitive phi substitution collapsed operands in {a}:\n{text}"
        );
    }
}

#[test]
fn m50_dse_intrablock_and_alloca_exit() {
    let ir = "define i32 @f(ptr %p) {
entry:
  %loc = alloca i32, align 4
  store i32 1, ptr %p, align 4
  store i32 2, ptr %p, align 4
  store i32 99, ptr %loc, align 4
  ret i32 7
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.dse = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert_eq!(
        text.matches("store i32 ").count(),
        1,
        "expected only store 2 to survive:\n{text}"
    );
    assert!(text.contains("store i32 2,"));
}

#[test]
fn m50_alias_o2_memzero_non_escaping() {
    let ir = "define i32 @f(i32 %n) {
entry:
  %buf = alloca [16 x i32], align 4
  %x = alloca i32, align 4
  store i32 42, ptr %x, align 4
  call void @llvm.memset.p0.i64(ptr %buf, i8 0, i64 64, i1 false)
  br label %loop
loop:
  %i = phi i32 [ 0, %entry ], [ %ni, %loop ]
  %acc = phi i32 [ 0, %entry ], [ %nacc, %loop ]
  %v = load i32, ptr %x, align 4
  %nacc = add i32 %acc, %v
  %ni = add i32 %i, 1
  %c = icmp slt i32 %ni, %n
  br i1 %c, label %loop, label %exit
exit:
  ret i32 %nacc
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.licm = true;
    p.alias_o2 = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    let loop_body = text
        .split("loop:")
        .nth(1)
        .unwrap()
        .split("exit:")
        .next()
        .unwrap();
    assert!(
        !loop_body.contains("= load i32"),
        "expected load of %x to be hoisted out of loop:\n{text}"
    );
}

#[test]
fn m50_dse_overlapping_memmove_keeps_earlier_store() {
    let ir = "declare void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1)
define void @f(ptr %p) {
entry:
  store i32 7, ptr %p, align 4
  call void @llvm.memmove.p0.p0.i64(ptr %p, ptr %p, i64 4, i1 false)
  ret void
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.dse = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        text.contains("store i32 7,"),
        "overlapping memmove must not kill earlier store:\n{text}"
    );
}

#[test]
fn m50_loop_idiom_zext_high_unsigned_start_preserves_ext() {
    let ir = "define void @f(ptr %p) {
entry:
  br label %loop
loop:
  %i = phi i32 [ 2147483648, %entry ], [ %ni, %body ]
  %cmp = icmp ult i32 %i, 2147483664
  br i1 %cmp, label %body, label %exit
body:
  %ext = zext i32 %i to i64
  %q = getelementptr inbounds i8, ptr %p, i64 %ext
  store i8 0, ptr %q, align 1
  %ni = add i32 %i, 1
  br label %loop
exit:
  ret void
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.constfold = true;
    p.loop_idiom = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        text.contains("i64 2147483648"),
        "expected zero-extended i64 2147483648 start index, not sign-extended i32:\n{text}"
    );
    assert!(
        !text.contains("i32 2147483648"),
        "must not emit raw i32 index for zext start:\n{text}"
    );
}

#[test]
fn m50_loop_idiom_rejects_wrapping_zext_from_negative_signed_iv() {
    let ir = "define void @f(ptr %p) {
entry:
  br label %loop
loop:
  %i = phi i32 [ -1, %entry ], [ %ni, %body ]
  %cmp = icmp slt i32 %i, 1
  br i1 %cmp, label %body, label %exit
body:
  %ext = zext i32 %i to i64
  %q = getelementptr inbounds i8, ptr %p, i64 %ext
  store i8 0, ptr %q, align 1
  %ni = add i32 %i, 1
  br label %loop
exit:
  ret void
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.constfold = true;
    p.loop_idiom = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        !text.contains("llvm.memset"),
        "non-contiguous zext from [-1, 1) must not lower to memset:\n{text}"
    );
    assert!(
        text.contains("store i8 0,"),
        "original scalar store must remain:\n{text}"
    );
}

#[test]
fn m50_loop_idiom_declares_inserted_intrinsics() {
    let ir = "define void @f(ptr %p, i64 %n) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %ni, %body ]
  %cmp = icmp slt i64 %i, %n
  br i1 %cmp, label %body, label %exit
body:
  %q = getelementptr inbounds i8, ptr %p, i64 %i
  store i8 42, ptr %q, align 1
  %ni = add i64 %i, 1
  br label %loop
exit:
  ret void
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.constfold = true;
    p.loop_idiom = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        text.contains("declare void @llvm.memset.p0.i64(ptr, i8, i64, i1)"),
        "expected declaration for inserted llvm.memset.p0.i64:\n{text}"
    );
}

#[test]
fn m50_loop_unroll_preserves_cmp_with_data_uses() {
    let ir = "define void @f(ptr %p) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %ni, %loop ]
  %ni = add i64 %i, 1
  %cmp = icmp slt i64 %ni, 16
  %z = zext i1 %cmp to i8
  %q = getelementptr inbounds i8, ptr %p, i64 %i
  store i8 %z, ptr %q, align 1
  br i1 %cmp, label %loop, label %exit
exit:
  ret void
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.loop_unroll = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
}

#[test]
fn m50_dse_atomic_rmw_keeps_earlier_local_store() {
    let ir = "define i32 @f() {
entry:
  %loc = alloca i32, align 4
  store i32 10, ptr %loc, align 4
  %old = atomicrmw add ptr %loc, i32 5 seq_cst
  store i32 20, ptr %loc, align 4
  %after = load i32, ptr %loc, align 4
  %sum = add i32 %old, %after
  ret i32 %sum
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.dse = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        text.contains("store i32 10,"),
        "atomicrmw on local must keep earlier store live:\n{text}"
    );
}

// --- M51 scalar IR depth unit tests ---

#[test]
fn m51_known_bits_and_range_edge_sext_to_zext_and_redundant_cmp() {
    let ir = "define i64 @f(i32 %x) {
entry:
  %c1 = icmp sge i32 %x, 0
  br i1 %c1, label %pos, label %neg
pos:
  %c2 = icmp slt i32 %x, 0
  br i1 %c2, label %dead, label %ok
ok:
  %ext = sext i32 %x to i64
  ret i64 %ext
dead:
  ret i64 -1
neg:
  ret i64 0
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.known_bits_o2 = true;
    p.constfold = true;
    p.dce = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        text.contains("zext i32 %r0 to i64"),
        "expected sext->zext after x >= 0 edge:\n{text}"
    );
    assert!(
        !text.contains("icmp slt"),
        "expected redundant x < 0 compare to fold:\n{text}"
    );
    assert!(
        !text.contains("dead:"),
        "expected dead block to be removed:\n{text}"
    );
}

#[test]
fn m51_known_bits_drops_redundant_and_and_folds_shift_mask_scale() {
    let ir = "define i32 @f(i8 %b, i32 %inst) {
entry:
  %z = zext i8 %b to i32
  %m = and i32 %z, 255
  %sh = lshr i32 %inst, 16
  %lo = and i32 %sh, 255
  %sc = shl i32 %lo, 4
  %sum = add i32 %m, %sc
  ret i32 %sum
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.known_bits_o2 = true;
    p.dce = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    // The printer renames registers (`%z` becomes `%rN`), so look for any
    // `and` by 255 rather than for the original name.
    assert!(
        !text
            .lines()
            .any(|l| l.contains(" = and i32 ") && l.trim_end().ends_with(", 255")),
        "redundant mask after zext i8 should be dropped:\n{text}"
    );
    assert!(
        !text.contains("shl i32"),
        "shift-mask-scale should fold into lshr 12 + and 4080:\n{text}"
    );
    assert!(
        text.contains("lshr i32 %r1, 12") && text.contains("4080"),
        "expected folded shift 12 and mask 4080:\n{text}"
    );
}

#[test]
fn m51_sroa_o2_splits_overlapping_chunk_and_folds_insert_extract() {
    let ir = "define i64 @f(i32 %a, i32 %b) {
entry:
  %p = alloca [8 x i8], align 8
  store i32 %a, ptr %p, align 4
  %p4 = getelementptr i8, ptr %p, i64 4
  store i32 %b, ptr %p4, align 4
  %chunk = load i64, ptr %p, align 8
  %agg0 = insertvalue { i64, i64 } undef, i64 %chunk, 0
  %agg1 = insertvalue { i64, i64 } %agg0, i64 42, 1
  %e0 = extractvalue { i64, i64 } %agg1, 0
  %e1 = extractvalue { i64, i64 } %agg1, 1
  %res = add i64 %e0, %e1
  ret i64 %res
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.sroa_o2 = true;
    p.mem2reg = true;
    p.dce = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        !text.contains("alloca"),
        "overlapping 8-byte chunk alloca should be split and promoted:\n{text}"
    );
    assert!(
        !text.contains("extractvalue"),
        "extractvalue(insertvalue) should fold away:\n{text}"
    );
}

#[test]
fn m51_sroa_o2_keeps_volatile_and_setjmp_in_memory() {
    let ir = "declare i32 @setjmp(ptr)
define i64 @vol(i32 %a) {
entry:
  %p = alloca [8 x i8], align 8
  store volatile i32 %a, ptr %p, align 4
  %v = load i64, ptr %p, align 8
  ret i64 %v
}
define i64 @sj(ptr %jb, i32 %a) {
entry:
  %p = alloca [8 x i8], align 8
  store i32 %a, ptr %p, align 4
  %r = call i32 @setjmp(ptr %jb)
  %v = load i64, ptr %p, align 8
  ret i64 %v
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.sroa_o2 = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert_eq!(
        text.matches("alloca").count(),
        2,
        "volatile and setjmp allocas must stay in memory:\n{text}"
    );
}

#[test]
fn m51_gvn_o2_canonical_cmp_reassoc_and_congruent_phi() {
    let ir = "define i32 @f(i32 %a, i32 %b, i1 %c) {
entry:
  %c1 = icmp slt i32 %a, %b
  %c2 = icmp sgt i32 %b, %a
  %t1 = add i32 %a, 3
  %t2 = add i32 %t1, 5
  %t3 = add i32 %a, 8
  %diff = sub i32 %t2, %t3
  br i1 %c, label %l1, label %l2
l1:
  br label %join
l2:
  br label %join
join:
  %p1 = phi i32 [ %a, %l1 ], [ %b, %l2 ]
  %p2 = phi i32 [ %a, %l1 ], [ %b, %l2 ]
  %eq = icmp eq i1 %c1, %c2
  %ez = zext i1 %eq to i32
  %pd = sub i32 %p1, %p2
  %s1 = add i32 %ez, %diff
  %s2 = add i32 %s1, %pd
  ret i32 %s2
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.gvn_o2 = true;
    p.constfold = true;
    p.simplify = true;
    p.dce = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        text.contains("ret i32 1"),
        "swapped cmp, reassociated add, and congruent phi should collapse to 1:\n{text}"
    );
}

#[test]
fn m51_jump_thread_o2_threads_small_join_and_skips_loop_header() {
    let ir = "define i32 @f(i1 %cond, i32 %x) {
entry:
  br i1 %cond, label %left, label %right
left:
  %a = add i32 %x, 1
  br label %join
right:
  %b = add i32 %x, 2
  br label %join
join:
  %flag = phi i1 [ true, %left ], [ false, %right ]
  %val = phi i32 [ %a, %left ], [ %b, %right ]
  %k = mul i32 %val, 3
  br i1 %flag, label %t, label %f
t:
  %r1 = add i32 %k, 10
  ret i32 %r1
f:
  %r2 = add i32 %k, 20
  ret i32 %r2
}";
    let mut m = module(ir);
    let mut p = Passes::NONE;
    p.jump_thread_o2 = true;
    p.dce = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        text.contains(".jt"),
        "expected jump_thread_o2 to thread through non-empty join block:\n{text}"
    );
}

#[test]
fn m51_peephole_drops_redundant_test_only_when_known_bits_o2() {
    let asm = "\tandl $15, %edi\n\ttestl %edi, %edi\n\tje .L1\n";
    let empty = std::collections::HashSet::new();
    let o1 = super::super::peephole::run_with_options(asm, &empty, false);
    let o2 = super::super::peephole::run_with_options(asm, &empty, true);
    assert!(
        o1.contains("testl %edi, %edi"),
        "-O1 must keep testl:\n{o1}"
    );
    assert!(
        !o2.contains("testl %edi, %edi"),
        "-O2 known_bits_o2 must drop redundant testl:\n{o2}"
    );
}

#[test]
fn m52_fill_nest_collapses_2d_short_fill_into_memfill64() {
    let ir = "
@a = global [4 x [8 x i16]] zeroinitializer, align 2
define void @f() {
entry:
  br label %outer
outer:
  %i = phi i64 [ 0, %entry ], [ %inext, %outer_latch ]
  %oc = icmp ult i64 %i, 4
  br i1 %oc, label %inner_pre, label %done
inner_pre:
  %row = getelementptr [8 x i16], ptr @a, i64 %i
  br label %inner
inner:
  %j = phi i64 [ 0, %inner_pre ], [ %jnext, %inner_body ]
  %ic = icmp ult i64 %j, 8
  br i1 %ic, label %inner_body, label %outer_latch
inner_body:
  %p = getelementptr i16, ptr %row, i64 %j
  store i16 12345, ptr %p, align 2
  %jnext = add i64 %j, 1
  br label %inner
outer_latch:
  %inext = add i64 %i, 1
  br label %outer
done:
  ret void
}";
    let mut m = module(ir);
    let mut p = Passes::O1;
    p.loop_idiom = true;
    p.fill_nest_o2 = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        text.contains("@llvm.hcc.memfill64.p0.i64") && text.contains("i64 64"),
        "expected collapsed 64-byte memfill64:
{text}"
    );
}

#[test]
fn m52_fill_nest_declines_gapped_2d_fill() {
    // Row stride is 16 bytes (8 x i16), inner writes only 4 x i16 (8 bytes) -> gap!
    let ir = "
@a = global [4 x [8 x i16]] zeroinitializer, align 2
define void @f() {
entry:
  br label %outer
outer:
  %i = phi i64 [ 0, %entry ], [ %inext, %outer_latch ]
  %oc = icmp ult i64 %i, 4
  br i1 %oc, label %inner_pre, label %done
inner_pre:
  %row = getelementptr [8 x i16], ptr @a, i64 %i
  br label %inner
inner:
  %j = phi i64 [ 0, %inner_pre ], [ %jnext, %inner_body ]
  %ic = icmp ult i64 %j, 4
  br i1 %ic, label %inner_body, label %outer_latch
inner_body:
  %p = getelementptr i16, ptr %row, i64 %j
  store i16 0, ptr %p, align 2
  %jnext = add i64 %j, 1
  br label %inner
outer_latch:
  %inext = add i64 %i, 1
  br label %outer
done:
  ret void
}";
    let mut m = module(ir);
    let mut p = Passes::O1;
    p.loop_idiom = true;
    p.fill_nest_o2 = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    // Outer loop must NOT collapse into a 64-byte fill across the gaps, nor
    // into a contiguous 32-byte fill (the payload size 4 * 4 * 2), which
    // would clear the gaps of the first rows and skip the last rows.
    assert!(
        !text.contains("i64 64") && !text.contains("i64 32"),
        "gapped 2D fill must not collapse into one contiguous fill:
{text}"
    );
    // The row traversal must remain: either the outer loop survives, or each
    // row became its own 8-byte fill (4 rows x 4 x i16).
    let row_fills = text.matches("i64 8").count();
    assert!(
        text.contains("icmp ult i64") || row_fills >= 4,
        "gapped 2D fill must keep per-row writes:
{text}"
    );
}

#[test]
fn m52_invariant_branch_diamond_fill_unswitches() {
    let ir = "
@a = global [32 x i8] zeroinitializer, align 1
define void @f(i64 %flag) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %inext, %latch ]
  %c = icmp ult i64 %i, 32
  br i1 %c, label %body, label %done
body:
  %p = getelementptr i8, ptr @a, i64 %i
  %bit = and i64 %flag, 1
  %cond = icmp eq i64 %bit, 0
  br i1 %cond, label %tb, label %fb
tb:
  br label %merge
fb:
  br label %merge
merge:
  %v = phi i32 [ 124, %tb ], [ -64, %fb ]
  %b = trunc i32 %v to i8
  store i8 %b, ptr %p, align 1
  br label %latch
latch:
  %inext = add i64 %i, 1
  br label %loop
done:
  ret void
}";
    let mut m = module(ir);
    let mut p = Passes::O1;
    p.loop_idiom = true;
    p.fill_nest_o2 = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    // Count call instructions only; the intrinsic declaration also names
    // @llvm.memset.p0.i64.
    let count = text
        .lines()
        .filter(|l| l.contains("call ") && l.contains("@llvm.memset.p0.i64"))
        .count();
    assert!(
        count >= 2,
        "expected unswitched invariant-branch fill to emit two memset calls:
{text}"
    );
}

#[test]
fn m52_nested_copy_collapses_into_single_memcpy() {
    let ir = "
@src = global [4 x [8 x i32]] zeroinitializer, align 4
@dst = global [4 x [8 x i32]] zeroinitializer, align 4
define void @f() {
entry:
  br label %outer
outer:
  %i = phi i64 [ 0, %entry ], [ %inext, %outer_latch ]
  %oc = icmp ult i64 %i, 4
  br i1 %oc, label %inner_pre, label %done
inner_pre:
  %srow = getelementptr [8 x i32], ptr @src, i64 %i
  %drow = getelementptr [8 x i32], ptr @dst, i64 %i
  br label %inner
inner:
  %j = phi i64 [ 0, %inner_pre ], [ %jnext, %inner_body ]
  %ic = icmp ult i64 %j, 8
  br i1 %ic, label %inner_body, label %outer_latch
inner_body:
  %sp = getelementptr i32, ptr %srow, i64 %j
  %dp = getelementptr i32, ptr %drow, i64 %j
  %v = load i32, ptr %sp, align 4
  store i32 %v, ptr %dp, align 4
  %jnext = add i64 %j, 1
  br label %inner
outer_latch:
  %inext = add i64 %i, 1
  br label %outer
done:
  ret void
}";
    let mut m = module(ir);
    let mut p = Passes::O1;
    p.loop_idiom = true;
    p.fill_nest_o2 = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        text.contains("@llvm.memcpy.p0.p0.i64") && text.contains("i64 128"),
        "expected nested copy to collapse into 128-byte memcpy:
{text}"
    );
}

#[test]
fn m52_volatile_nested_fill_is_declined() {
    let ir = "
@a = global [4 x [8 x i32]] zeroinitializer, align 4
define void @f() {
entry:
  br label %outer
outer:
  %i = phi i64 [ 0, %entry ], [ %inext, %outer_latch ]
  %oc = icmp ult i64 %i, 4
  br i1 %oc, label %inner_pre, label %done
inner_pre:
  %row = getelementptr [8 x i32], ptr @a, i64 %i
  br label %inner
inner:
  %j = phi i64 [ 0, %inner_pre ], [ %jnext, %inner_body ]
  %ic = icmp ult i64 %j, 8
  br i1 %ic, label %inner_body, label %outer_latch
inner_body:
  %p = getelementptr i32, ptr %row, i64 %j
  store volatile i32 0, ptr %p, align 4
  %jnext = add i64 %j, 1
  br label %inner
outer_latch:
  %inext = add i64 %i, 1
  br label %outer
done:
  ret void
}";
    let mut m = module(ir);
    let mut p = Passes::O1;
    p.loop_idiom = true;
    p.fill_nest_o2 = true;
    run(&mut m, p).unwrap();
    verify_module(&m).unwrap();
    let text = print_module(&m).unwrap();
    assert!(
        text.contains("store volatile i32 0"),
        "volatile store must not be replaced by fill_nest_o2:
{text}"
    );
}

/// M52 review: a nested fill whose runtime outer count is multiplied by a
/// non-power-of-two row length must multiply, not shift by trailing_zeros.
#[test]
fn m52_runtime_outer_non_power_of_two_row_uses_multiply() {
    for (elem, decl, store, row, mult) in [
        ("i8", "align 1", "store i8 %v", "26 x i8", 26),
        ("i16", "align 2", "store i16 %v", "13 x i16", 26),
    ] {
        let ir = format!(
            "
@a = global [64 x [{row}]] zeroinitializer, {decl}
define void @f(i32 %n, {elem} %v) {{
entry:
  br label %outer
outer:
  %i = phi i32 [ 0, %entry ], [ %inext, %outer_latch ]
  %oc = icmp ult i32 %i, %n
  br i1 %oc, label %inner_pre, label %done
inner_pre:
  %iz = zext i32 %i to i64
  %row = getelementptr [{row}], ptr @a, i64 %iz
  br label %inner
inner:
  %j = phi i64 [ 0, %inner_pre ], [ %jnext, %inner_body ]
  %ic = icmp ult i64 %j, {k}
  br i1 %ic, label %inner_body, label %outer_latch
inner_body:
  %p = getelementptr {elem}, ptr %row, i64 %j
  {store}, ptr %p, {decl}
  %jnext = add i64 %j, 1
  br label %inner
outer_latch:
  %inext = add i32 %i, 1
  br label %outer
done:
  ret void
}}",
            k = if elem == "i8" { 26 } else { 13 },
        );
        let mut m = module(&ir);
        let mut p = Passes::O1;
        p.loop_idiom = true;
        p.fill_nest_o2 = true;
        run(&mut m, p).unwrap();
        verify_module(&m).unwrap();
        let text = print_module(&m).unwrap();
        // Bytes: length = n * 26. Shorts: element count = n * 13.
        let factor = if elem == "i8" { mult } else { 13 };
        let collapsed = text
            .lines()
            .any(|l| l.contains("mul i64") && l.ends_with(&format!(", {factor}")));
        let shifted = text
            .lines()
            .any(|l| l.contains("shl i64") && l.contains("%r16"));
        assert!(
            collapsed && !shifted,
            "runtime outer count must be multiplied by the {mult}-byte row length:\n{text}"
        );
        // The loop must have been collapsed: no per-row store loop remains.
        assert!(
            !text.contains("label %inner"),
            "nested fill with runtime outer count should collapse:\n{text}"
        );
    }
}

#[test]
fn m57_scalar_prom_top_tested_global() {
    let body = r#"
@seed = global i64 1, align 8

define void @acc() {
entry:
  br label %hdr
hdr:
  %i = phi i64 [ 0, %entry ], [ %next, %body ]
  %c = icmp slt i64 %i, 16
  br i1 %c, label %body, label %exit
body:
  %v = load i64, ptr @seed, align 8
  %v2 = add i64 %v, %i
  store i64 %v2, ptr @seed, align 8
  %next = add i64 %i, 1
  br label %hdr
exit:
  ret void
}
"#;
    let out = after(
        body,
        Passes {
            scalar_prom_o2: true,
            ..Passes::NONE
        },
    );
    // @seed must be loaded once in preheader and stored once in exit, not in body.
    assert_eq!(out.matches("load i64, ptr @seed").count(), 1, "{out}");
    assert_eq!(out.matches("store i64 ").count(), 1, "{out}");
    let body_block = out
        .split("body:")
        .nth(1)
        .and_then(|s| s.split("exit:").next())
        .unwrap_or("");
    assert!(
        !body_block.contains("@seed"),
        "expected @seed promoted out of loop body:
{out}"
    );
}

#[test]
fn m57_scalar_prom_rejects_zero_trip_loop() {
    let body = r#"
@seed = global i64 1, align 8

define void @acc(i64 %n) {
entry:
  br label %hdr
hdr:
  %i = phi i64 [ 0, %entry ], [ %next, %body ]
  %c = icmp slt i64 %i, %n
  br i1 %c, label %body, label %exit
body:
  %v = load i64, ptr @seed, align 8
  %v2 = add i64 %v, %i
  store i64 %v2, ptr @seed, align 8
  %next = add i64 %i, 1
  br label %hdr
exit:
  ret void
}
"#;
    let out = after(
        body,
        Passes {
            scalar_prom_o2: true,
            ..Passes::NONE
        },
    );
    let body_block = out
        .split("body:")
        .nth(1)
        .and_then(|s| s.split("exit:").next())
        .unwrap_or("");
    assert!(
        body_block.contains("store i64") && body_block.contains("@seed"),
        "0-trip possible loop must NOT promote @seed:
{out}"
    );
}

#[test]
fn m57_scalar_prom_rejects_aliasing_store() {
    let body = r#"
@seed = global i64 1, align 8

define void @acc(ptr %p) {
entry:
  br label %hdr
hdr:
  %i = phi i64 [ 0, %entry ], [ %next, %body ]
  %c = icmp slt i64 %i, 16
  br i1 %c, label %body, label %exit
body:
  %v = load i64, ptr @seed, align 8
  store i64 99, ptr %p, align 8
  %v2 = add i64 %v, %i
  store i64 %v2, ptr @seed, align 8
  %next = add i64 %i, 1
  br label %hdr
exit:
  ret void
}
"#;
    let out = after(
        body,
        Passes {
            scalar_prom_o2: true,
            ..Passes::NONE
        },
    );
    let body_block = out
        .split("body:")
        .nth(1)
        .and_then(|s| s.split("exit:").next())
        .unwrap_or("");
    assert!(
        body_block.contains("load i64, ptr @seed"),
        "loop with aliasing store must NOT promote @seed:
{out}"
    );
}

#[test]
fn m57_scalar_prom_rejects_volatile_and_call() {
    let body_vol = r#"
@seed = global i64 1, align 8
@flag = global i32 0, align 4

define void @acc_vol() {
entry:
  br label %hdr
hdr:
  %i = phi i64 [ 0, %entry ], [ %next, %body ]
  %c = icmp slt i64 %i, 16
  br i1 %c, label %body, label %exit
body:
  %f = load volatile i32, ptr @flag, align 4
  %v = load i64, ptr @seed, align 8
  %v2 = add i64 %v, %i
  store i64 %v2, ptr @seed, align 8
  %next = add i64 %i, 1
  br label %hdr
exit:
  ret void
}
"#;
    let out_vol = after(
        body_vol,
        Passes {
            scalar_prom_o2: true,
            ..Passes::NONE
        },
    );
    assert!(
        out_vol
            .split("body:")
            .nth(1)
            .unwrap_or("")
            .contains("load i64, ptr @seed"),
        "loop with volatile op must NOT promote @seed:
{out_vol}"
    );

    let body_call = r#"
@seed = global i64 1, align 8
declare void @ext()

define void @acc_call() {
entry:
  br label %hdr
hdr:
  %i = phi i64 [ 0, %entry ], [ %next, %body ]
  %c = icmp slt i64 %i, 16
  br i1 %c, label %body, label %exit
body:
  call void @ext()
  %v = load i64, ptr @seed, align 8
  %v2 = add i64 %v, %i
  store i64 %v2, ptr @seed, align 8
  %next = add i64 %i, 1
  br label %hdr
exit:
  ret void
}
"#;
    let out_call = after(
        body_call,
        Passes {
            scalar_prom_o2: true,
            ..Passes::NONE
        },
    );
    assert!(
        out_call
            .split("body:")
            .nth(1)
            .unwrap_or("")
            .contains("load i64, ptr @seed"),
        "loop with call must NOT promote @seed:
{out_call}"
    );
}

#[test]
fn m57_scalar_prom_rejects_partial_exit_store() {
    let body = r#"
@seed = global i64 1, align 8

define void @acc_partial(i32 %cond) {
entry:
  br label %hdr
hdr:
  %i = phi i64 [ 0, %entry ], [ %next, %latch ]
  %c = icmp slt i64 %i, 16
  br i1 %c, label %body, label %exit
body:
  %k = icmp eq i32 %cond, 0
  br i1 %k, label %early, label %do_store
do_store:
  %v = load i64, ptr @seed, align 8
  %v2 = add i64 %v, %i
  store i64 %v2, ptr @seed, align 8
  br label %latch
latch:
  %next = add i64 %i, 1
  br label %hdr
early:
  ret void
exit:
  ret void
}
"#;
    let out = after(
        body,
        Passes {
            scalar_prom_o2: true,
            ..Passes::NONE
        },
    );
    assert!(
        out.contains("do_store:")
            && out
                .split("do_store:")
                .nth(1)
                .unwrap_or("")
                .contains("load i64, ptr @seed"),
        "loop with non-storing early exit must NOT promote @seed:
{out}"
    );
}

#[test]
fn m57_inline_o2_ext_single_site_with_alloca_and_small_nonleaf() {
    let body = r#"
declare void @cold_slow(i64)

define internal i64 @single_with_alloca(i64 %x) {
entry:
  %tmp = alloca i64, align 8
  store i64 %x, ptr %tmp, align 8
  %v = load i64, ptr %tmp, align 8
  %r = add i64 %v, 7
  ret i64 %r
}

define internal i64 @small_fast_path(i64 %x) {
entry:
  %c = icmp eq i64 %x, 0
  br i1 %c, label %slow, label %fast
slow:
  call void @cold_slow(i64 %x)
  ret i64 0
fast:
  %r = add i64 %x, 1
  ret i64 %r
}

define i64 @caller(i64 %a, i64 %b) {
entry:
  %c = icmp eq i64 %a, 0
  br i1 %c, label %cold_branch, label %hot_branch
cold_branch:
  %s = call i64 @single_with_alloca(i64 %b)
  ret i64 %s
hot_branch:
  %f1 = call i64 @small_fast_path(i64 %a)
  %f2 = call i64 @small_fast_path(i64 %b)
  %sum = add i64 %f1, %f2
  ret i64 %sum
}
"#;
    let out = after(
        body,
        Passes {
            inline_o2: true,
            inline_leaf_o2: true,
            inline_o2_ext: true,
            ..Passes::NONE
        },
    );
    assert!(
        !out.contains("call i64 @single_with_alloca"),
        "single-site internal callee with small alloca should be inlined under inline_o2_ext:
{out}"
    );
    assert!(
        !out.contains("call i64 @small_fast_path"),
        "small non-leaf fast-path helper should be inlined under inline_o2_ext:
{out}"
    );
}

#[test]
fn m57_inline_o2_ext_setjmp_still_blocks_nonleaf() {
    let body = r#"
declare i32 @setjmp(ptr)
declare void @may_longjmp(i64)

define internal i64 @small_nonleaf(i64 %x) {
entry:
  call void @may_longjmp(i64 %x)
  ret i64 %x
}

define i64 @caller_setjmp(ptr %env, i64 %x) {
entry:
  %s = call i32 @setjmp(ptr %env)
  %r = call i64 @small_nonleaf(i64 %x)
  ret i64 %r
}
"#;
    let out = after(
        body,
        Passes {
            inline_o2: true,
            inline_leaf_o2: true,
            inline_o2_ext: true,
            ..Passes::NONE
        },
    );
    assert!(
        out.contains("call i64 @small_nonleaf"),
        "setjmp caller must NOT inline non-leaf callee under inline_o2_ext:
{out}"
    );
}

#[test]
fn m57_memfill64_loop_o2_emits_single_large_call() {
    let body = r#"
@buf = global [67 x i64] zeroinitializer, align 16

define void @fill_large() {
entry:
  br label %hdr
hdr:
  %i = phi i64 [ 0, %entry ], [ %next, %body ]
  %c = icmp slt i64 %i, 67
  br i1 %c, label %body, label %exit
body:
  %p = getelementptr [8 x i8], ptr @buf, i64 %i
  store i64 305419896, ptr %p, align 8
  %next = add i64 %i, 1
  br label %hdr
exit:
  ret void
}
"#;
    let out = after(
        body,
        Passes {
            constfold: true,
            simplify: true,
            loop_idiom: true,
            fill_nest_o2: true,
            memfill64_loop_o2: true,
            ..Passes::NONE
        },
    );
    // 67 * 8 = 536 bytes -> single llvm.hcc.memfill64.p0.i64 call with length 536, no BIR vfill loop!
    assert!(
        out.contains("llvm.hcc.memfill64.p0.i64") && out.contains("i64 536"),
        "expected single 536-byte memfill64 call under memfill64_loop_o2:
{out}"
    );
    assert!(
        !out.contains(".vfill"),
        "expected no BIR .vfill loop under memfill64_loop_o2:
{out}"
    );
}

#[test]
fn m58_spec_licm_hoists_expensive_ops_and_feeding_ext_in_hot_branch() {
    let body = r#"
define i64 @guarded(ptr %base, i32 %row, i64 %a, i64 %b, i64 %n, i32 %flag) {
entry:
  br label %hdr
hdr:
  %i = phi i64 [ 0, %entry ], [ %next, %latch ]
  %sum = phi i64 [ 0, %entry ], [ %sum2, %latch ]
  %k = icmp ne i32 %flag, 0
  br i1 %k, label %hot, label %latch
hot:
  %ext = sext i32 %row to i64
  %p = getelementptr [3 x i64], ptr %base, i64 %ext
  %v = load i64, ptr %p, align 8
  %prod = mul i64 %a, %b
  %cheap = add i64 %a, %b
  %t1 = add i64 %v, %prod
  %t2 = add i64 %t1, %cheap
  %s1 = add i64 %sum, %t2
  br label %latch
latch:
  %sum2 = phi i64 [ %sum, %hdr ], [ %s1, %hot ]
  %next = add i64 %i, 1
  %c = icmp slt i64 %next, %n
  br i1 %c, label %hdr, label %exit
exit:
  ret i64 %sum2
}
"#;
    let out_o1 = after(
        body,
        Passes {
            licm: true,
            ..Passes::NONE
        },
    );
    let hot_o1 = out_o1.split("hot:").nth(1).unwrap_or("");
    assert!(
        hot_o1.contains("mul i64"),
        "without spec_licm_o2, mul in guarded block must stay in hot:\n{out_o1}"
    );

    let out_o2 = after(
        body,
        Passes {
            licm: true,
            spec_licm_o2: true,
            ..Passes::NONE
        },
    );
    let pre_o2 = out_o2.split("hdr:").next().unwrap_or("");
    let hot_o2 = out_o2
        .split("hot:")
        .nth(1)
        .unwrap_or("")
        .split("latch:")
        .next()
        .unwrap_or("");
    assert!(
        pre_o2.contains("mul i64"),
        "spec_licm_o2 should hoist mul to preheader:\n{out_o2}"
    );
    assert!(
        pre_o2.contains("sext i32"),
        "spec_licm_o2 should hoist feeding sext to preheader:\n{out_o2}"
    );
    assert!(
        pre_o2.contains("getelementptr"),
        "spec_licm_o2 should hoist scale-24 PtrIndex to preheader:\n{out_o2}"
    );
    assert!(
        hot_o2.contains("add i64 %r2, %r3"),
        "spec_licm_o2 must NOT speculatively hoist cheap add:\n{out_o2}"
    );
}

#[test]
fn m58_spec_licm_skips_cold_nested_branch() {
    let body = r#"
define i64 @cold_guard(i64 %a, i64 %b, i64 %n, i32 %f1, i32 %f2) {
entry:
  br label %hdr
hdr:
  %i = phi i64 [ 0, %entry ], [ %next, %latch ]
  %sum = phi i64 [ 0, %entry ], [ %sum2, %latch ]
  %k1 = icmp ne i32 %f1, 0
  br i1 %k1, label %g2, label %latch
g2:
  %k2 = icmp ne i32 %f2, 0
  br i1 %k2, label %cold, label %latch
cold:
  %prod = mul i64 %a, %b
  %s1 = add i64 %sum, %prod
  br label %latch
latch:
  %sum2 = phi i64 [ %sum, %hdr ], [ %sum, %g2 ], [ %s1, %cold ]
  %next = add i64 %i, 1
  %c = icmp slt i64 %next, %n
  br i1 %c, label %hdr, label %exit
exit:
  ret i64 %sum2
}
"#;
    let out = after(
        body,
        Passes {
            licm: true,
            spec_licm_o2: true,
            ..Passes::NONE
        },
    );
    let cold_blk = out
        .split("cold:")
        .nth(1)
        .unwrap_or("")
        .split("latch:")
        .next()
        .unwrap_or("");
    assert!(
        cold_blk.contains("mul i64"),
        "spec_licm_o2 must NOT hoist from cold block (bf * 2 < hf):\n{out}"
    );
}

#[test]
fn m59_cmov_if_converts_min_max_and_respects_trapping_ops() {
    let ir = "define i32 @max2(i32 %a, i32 %b) {
entry:
  %c = icmp sgt i32 %a, %b
  br i1 %c, label %t, label %f
t:
  br label %m
f:
  br label %m
m:
  %r = phi i32 [ %a, %t ], [ %b, %f ]
  ret i32 %r
}
define i32 @safe_div(i32 %n, i32 %d) {
entry:
  %c = icmp ne i32 %d, 0
  br i1 %c, label %t, label %m
t:
  %q = sdiv i32 %n, %d
  br label %m
m:
  %r = phi i32 [ %q, %t ], [ 0, %entry ]
  ret i32 %r
}
define i32 @safe_load(ptr %p) {
entry:
  %c = icmp ne ptr %p, null
  br i1 %c, label %t, label %m
t:
  %v = load i32, ptr %p, align 4
  br label %m
m:
  %r = phi i32 [ %v, %t ], [ -1, %entry ]
  ret i32 %r
}
";
    let mut m = read_module(ir).expect("read");
    let passes = Passes {
        cmov_o2: true,
        dce: true,
        constfold: true,
        ..Passes::NONE
    };
    super::run(&mut m, passes).expect("opt");
    let out = print_module(&m).expect("print");
    let max2 = out.split("define i32 @safe_div").next().unwrap();
    assert!(
        max2.contains("select i1"),
        "expected select in max2:\n{max2}"
    );
    let safe_div = out
        .split("define i32 @safe_div")
        .nth(1)
        .unwrap()
        .split("define i32 @safe_load")
        .next()
        .unwrap();
    assert!(
        !safe_div.contains("select i1"),
        "must not speculate sdiv:\n{safe_div}"
    );
    let safe_load = out.split("define i32 @safe_load").nth(1).unwrap();
    assert!(
        !safe_load.contains("select i1"),
        "must not speculate load:\n{safe_load}"
    );
}

#[test]
fn m59_cmov_simplifies_multistep_boolean_chains() {
    let ir = "define i64 @not_bool(i16 %x) {
entry:
  %c1 = icmp ne i16 %x, 0
  %z1 = zext i1 %c1 to i8
  %c2 = icmp eq i8 %z1, 0
  %z2 = zext i1 %c2 to i64
  ret i64 %z2
}
";
    let mut m = read_module(ir).expect("read");
    let passes = Passes {
        cmov_o2: true,
        dce: true,
        ..Passes::NONE
    };
    super::run(&mut m, passes).expect("opt");
    let out = print_module(&m).expect("print");
    assert!(
        out.contains("icmp eq i16 %r0, 0"),
        "expected folded icmp eq:\n{out}"
    );
    assert!(
        !out.contains("to i8"),
        "expected redundant zext dropped:\n{out}"
    );
}

#[test]
fn m59_periodic_fill_lowers_alternating_u64_to_memfill128() {
    let ir = "define void @fill(ptr %p) {
entry:
  br label %head
head:
  %i = phi i64 [ 0, %entry ], [ %next, %latch ]
  %c = icmp ult i64 %i, 25
  br i1 %c, label %body, label %exit
body:
  %bit = and i64 %i, 1
  %even = icmp eq i64 %bit, 0
  %val = select i1 %even, i64 111, i64 222
  %elem = getelementptr i64, ptr %p, i64 %i
  store i64 %val, ptr %elem, align 8
  br label %latch
latch:
  %next = add i64 %i, 1
  br label %head
exit:
  ret void
}
";
    let mut m = read_module(ir).expect("read");
    let passes = Passes {
        constfold: true,
        simplify: true,
        periodic_fill_o2: true,
        dce: true,
        ..Passes::NONE
    };
    super::run(&mut m, passes).expect("opt");
    let out = print_module(&m).expect("print");
    assert!(
        out.contains("llvm.hcc.memfill128.p0.i64") && out.contains("i64 192"),
        "expected memfill128(192) + 8-byte tail:\n{out}"
    );
}
