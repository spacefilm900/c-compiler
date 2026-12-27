//! Unit tests for liveness and linear scan.

use super::super::bir::*;
use super::super::isel::Reg;
use super::super::reader::read_module;
use std::collections::HashSet;

use super::linear::scan;
use super::liveness::{intervals, Interval};
use super::{allocate, allocate_with, split, Alloc, CALLER, LEAF, POOL, TEMP};

const HEAD: &str = "target datalayout = \"e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128\"\ntarget triple = \"x86_64-pc-linux-gnu\"\n";

fn func(body: &str) -> Function {
    let m = read_module(&format!("{HEAD}{body}")).unwrap_or_else(|e| panic!("{e}"));
    m.funcs
        .into_iter()
        .find(|f| !f.is_declaration())
        .expect("a definition")
}

fn iv(reg: u32, start: u32, end: u32) -> Interval {
    Interval {
        reg: VReg(reg),
        start,
        end,
    }
}

#[test]
fn free_registers_are_reused_after_an_interval_ends() {
    // [0,2] and [3,5] can share; [1,4] overlaps both.
    let a = scan(3, vec![iv(0, 0, 2), iv(1, 1, 4), iv(2, 3, 5)], &POOL[..2]);
    assert_eq!(a.home[0], Some(Reg::Bx));
    assert_eq!(a.home[1], Some(Reg::R12));
    assert_eq!(a.home[2], Some(Reg::Bx));
    assert_eq!(a.used, vec![Reg::Bx, Reg::R12]);
    // Closed intervals: one ending where another starts still conflicts.
    let a = scan(2, vec![iv(0, 0, 3), iv(1, 3, 5)], &POOL[..1]);
    assert_eq!(a.home.iter().flatten().count(), 1);
}

#[test]
fn the_interval_that_ends_last_is_spilled() {
    // With one register: the long interval gives way to the short one.
    let a = scan(2, vec![iv(0, 0, 10), iv(1, 1, 2)], &POOL[..1]);
    assert_eq!(a.home, vec![None, Some(Reg::Bx)]);
    // The current interval is spilled when it ends last.
    let a = scan(2, vec![iv(0, 0, 5), iv(1, 1, 9)], &POOL[..1]);
    assert_eq!(a.home, vec![Some(Reg::Bx), None]);
}

#[test]
fn intervals_cover_loops_and_phi_copies() {
    // %i is a phi in the loop header; its copy on the back edge runs at
    // the end of %body, so its interval reaches that block's end, and %n
    // (a parameter used in the header) is live around the whole loop.
    let f = func(
        "define i32 @f(i32 %n) {\nentry:\n  br label %head\n\
         head:\n  %i = phi i32 [ 0, %entry ], [ %j, %body ]\n  %c = icmp slt i32 %i, %n\n  \
         br i1 %c, label %body, label %done\n\
         body:\n  %j = add i32 %i, 1\n  br label %head\n\
         done:\n  ret i32 %i\n}\n",
    );
    let candidate: Vec<bool> = f.vreg_types.iter().map(super::fits_register).collect();
    let list = intervals(&f, &candidate);
    let get = |r: u32| *list.iter().find(|i| i.reg == VReg(r)).expect("interval");
    // Positions in loop order (M27): param 0; entry top 1, bottom 2;
    // head top 3, icmp 4, bottom 5; body top 6, add 7, bottom 8; done
    // top 9, bottom 10. The loop body is numbered right after its header,
    // before the exit, so the loop is a contiguous range and %n's interval
    // ends at the back edge instead of covering done. The reader numbers
    // registers as it first meets them: %n, then %j (named by the phi),
    // %i, %c.
    let (n, j, i, c) = (get(0), get(1), get(2), get(3));
    assert_eq!((n.start, n.end), (0, 8), "%n is live on the back edge");
    assert_eq!(
        (i.start, i.end),
        (2, 10),
        "%i: from the entry copy to the ret"
    );
    assert_eq!((c.start, c.end), (4, 5));
    assert_eq!((j.start, j.end), (7, 8));
    let a = allocate(&f);
    let homes: Vec<_> = (0..4).map(|r| a.home[r]).collect();
    assert!(homes.iter().all(Option::is_some), "{homes:?}");
    // %i and %j meet only at the back-edge copy, so they share a
    // register and the copy is a no-op.
    assert_eq!(a.home[1], a.home[2], "phi and increment should coalesce");
}

#[test]
fn program_points_follow_reverse_postorder() {
    // Listed as entry, later, mid, but the CFG is entry -> mid -> later.
    let f = func(
        "define i64 @f(i64 %p) {\nentry:\n  br label %mid\n\
         later:\n  ret i64 %p\n\
         mid:\n  %x = add i64 %p, 1\n  br label %later\n}\n",
    );
    let order: Vec<u32> = super::liveness::program_order(&f)
        .into_iter()
        .map(|b| b.0)
        .collect();
    assert_eq!(order, vec![0, 2, 1], "entry, mid, later, not list order");
    let (tops, bottoms) = super::liveness::number_positions(&f);
    // mid (block 2) must be numbered before later (block 1).
    assert!(
        bottoms[2] < tops[1],
        "mid {bottoms:?} should precede later {tops:?}"
    );
}

#[test]
fn a_call_argument_prefers_its_abi_register() {
    // %y is the second argument of the call, so it should live in %rsi
    // and the argument move can be dropped. Without the hint it would
    // take the first free leaf home, %rdi.
    let f = func(
        "declare i32 @g(i32, i32)
         define i32 @f(i32 %x) {
entry:
  %y = add i32 %x, 1
           %r = call i32 @g(i32 0, i32 %y)
  ret i32 %r
}
",
    );
    let a = allocate(&f);
    // %x is vreg 0, %y is vreg 1.
    assert_eq!(a.home[1], Some(Reg::Si), "homes {:?}", a.home);
}

#[test]
fn an_identity_cast_shares_its_sources_register() {
    let f = func(
        "define i64 @f(i64 %x) {
entry:
  %p = inttoptr i64 %x to ptr
           %y = ptrtoint ptr %p to i64
  ret i64 %y
}
",
    );
    let a = allocate(&f);
    assert!(
        a.home[0].is_some() && a.home[1].is_some() && a.home[2].is_some(),
        "{:?}",
        a.home
    );
    assert_eq!(a.home[0], a.home[1], "inttoptr {:?}", a.home);
    assert_eq!(a.home[1], a.home[2], "ptrtoint {:?}", a.home);
}

#[test]
fn rotating_phis_keep_distinct_registers() {
    // x = y; y = z; z = t (= x+y+z) on a back edge: each old value is
    // still needed for another copy, so they must not share a register.
    let f = func(
        "define i32 @f(i32 %n) {\nentry:\n  br label %h\n         h:\n  %x = phi i32 [ 0, %entry ], [ %y, %b ]\n           %y = phi i32 [ 1, %entry ], [ %z, %b ]\n           %z = phi i32 [ 1, %entry ], [ %t, %b ]\n           %c = icmp eq i32 %n, 0\n  br i1 %c, label %d, label %b\n         b:\n  %s = add i32 %x, %y\n  %t = add i32 %s, %z\n  br label %h\n         d:\n  %r = add i32 %x, %y\n  %q = add i32 %r, %z\n  ret i32 %q\n}\n",
    );
    let a = allocate(&f);
    // The three phis are used together in %d, so each has a home and
    // the three homes are different.
    let get = |name: u32| a.home[name as usize];
    let mut phis = Vec::new();
    for block in &f.blocks {
        for inst in &block.insts {
            if matches!(inst.op, Op::Phi { .. }) {
                if let Some(d) = inst.def {
                    phis.push(d.0);
                }
            }
        }
    }
    assert_eq!(phis.len(), 3, "three phis");
    let h0 = get(phis[0]);
    let h1 = get(phis[1]);
    let h2 = get(phis[2]);
    assert!(
        h0.is_some() && h1.is_some() && h2.is_some(),
        "homes {:?}",
        a.home
    );
    assert_ne!(h0, h1, "x and y {:?}", a.home);
    assert_ne!(h1, h2, "y and z {:?}", a.home);
    assert_ne!(h0, h2, "x and z {:?}", a.home);
}

#[test]
fn what_stays_in_memory() {
    // Fixed allocas are addressed directly, wide and aggregate values
    // keep slots, and a function calling setjmp gets no registers.
    let f = func(
        "define i128 @f(i128 %w, i64 %x) {\nentry:\n  %a = alloca i32, align 4\n  \
         %e = zext i64 %x to i128\n  %s = add i128 %w, %e\n  ret i128 %s\n}\n",
    );
    let a = allocate(&f);
    assert_eq!(a.home[0], None, "i128");
    assert!(a.home[1].is_some(), "i64");
    assert_eq!(a.home[2], None, "a fixed alloca");
    let f = func(
        "declare i32 @setjmp(ptr)\ndefine i32 @g(ptr %b, i32 %x) {\nentry:\n  \
         %r = call i32 @setjmp(ptr %b)\n  %s = add i32 %r, %x\n  ret i32 %s\n}\n",
    );
    assert!(allocate(&f).home.iter().all(Option::is_none));
}

#[test]
fn an_sret_pointer_stays_live_through_ret_void() {
    // Gen::ret reads the sret parameter to put its address in %rax, even
    // though the IR is `ret void`. After the last IR use (the call), a
    // later value must not reuse the pointer's register.
    let f = func(
        "@g = global i64 7\n\
         declare void @fill(ptr)\n\
         define void @f(ptr sret([16 x i8]) %out) {\nentry:\n  \
         call void @fill(ptr %out)\n  %v = load volatile i64, ptr @g\n  ret void\n}\n",
    );
    let candidate: Vec<bool> = f.vreg_types.iter().map(super::fits_register).collect();
    let list = intervals(&f, &candidate);
    let get = |r: u32| *list.iter().find(|i| i.reg == VReg(r)).expect("interval");
    // Positions: param 0; entry top 1, call 2, load 3, ret 4.
    // %out is vreg 0; %v is vreg 1.
    let out = get(0);
    let v = get(1);
    assert_eq!(
        (out.start, out.end),
        (0, 4),
        "%out must stay live through ret void"
    );
    assert_eq!((v.start, v.end), (3, 3));
    let a = allocate(&f);
    assert_ne!(
        a.home[0], a.home[1],
        "the load must not reuse the sret pointer's register"
    );
    assert!(a.home[0].is_some() && a.home[1].is_some(), "{:?}", a.home);
}

#[test]
fn values_not_live_across_a_call_use_caller_saved_homes() {
    let f =
        func("define i32 @f(i32 %a, i32 %b) {\nentry:\n  %s = add i32 %a, %b\n  ret i32 %s\n}\n");
    let a = allocate(&f);
    assert!(a.home.iter().all(Option::is_some), "{:?}", a.home);
    assert!(a.used.is_empty(), "no callee-saved prologue save: {a:?}");
    assert!(
        a.home.iter().flatten().all(|r| LEAF.contains(r)),
        "homes {:?}",
        a.home
    );
}

#[test]
fn a_value_live_across_a_call_stays_in_a_callee_saved_register() {
    let f = func(
        "declare i32 @h(i32)\n         define i32 @g(i32 %a) {\nentry:\n  %x = add i32 %a, 1\n           %r = call i32 @h(i32 %x)\n  %y = add i32 %r, %a\n  ret i32 %y\n}\n",
    );
    let a = allocate(&f);
    // %a is the first parameter, live through the call to the last add.
    assert!(a.home[0].is_some(), "{:?}", a.home);
    assert!(
        POOL.contains(&a.home[0].unwrap()),
        "%a got {:?}, wanted a callee-saved home",
        a.home[0]
    );
    assert!(a.used.contains(&a.home[0].unwrap()));
}

#[test]
fn six_arguments_do_not_steal_each_others_incoming_registers() {
    // The six integer arguments arrive in %rdi, %rsi, %rdx, %rcx, %r8,
    // %r9. A home of one must not be another's incoming register, or
    // the copy at entry overwrites a parameter still sitting there.
    let f = func(
        "define i64 @six(i8 %a, i16 %b, i32 %c, i64 %d, i8 %e, i16 %f) {\nentry:\n  \
         %a64 = sext i8 %a to i64\n  %b64 = sext i16 %b to i64\n  %c64 = sext i32 %c to i64\n  \
         %e64 = zext i8 %e to i64\n  %f64 = zext i16 %f to i64\n  \
         %t1 = mul i64 %a64, 100000\n  %t2 = mul i64 %b64, 1000\n  %t3 = mul i64 %c64, 100\n  \
         %t4 = mul i64 %d, 10\n  %s1 = add i64 %t1, %t2\n  %s2 = add i64 %t3, %t4\n  \
         %s3 = add i64 %e64, %f64\n  %s4 = add i64 %s1, %s2\n  %r = add i64 %s4, %s3\n  ret i64 %r\n}\n",
    );
    let a = allocate(&f);
    // %a and %e are vregs 0 and 4, incoming %rdi and %r8; %b and %f are
    // 1 and 5, incoming %rsi and %r9. Neither pair may share a home with
    // the other's incoming register if both are live at entry.
    let incoming = [Reg::Di, Reg::Si, Reg::Dx, Reg::Cx, Reg::R8, Reg::R9];
    for (i, home) in a.home.iter().take(6).copied().enumerate() {
        if let Some(home) = home {
            if let Some(j) = incoming.iter().position(|&r| r == home) {
                if i != j {
                    panic!(
                        "param {i} home {home:?} is param {j}'s incoming {:?}",
                        incoming[j]
                    );
                }
            }
        }
    }
}

#[test]
fn values_live_across_a_call_may_use_leaf_homes_once_csrs_are_full() {
    // Eight values defined before a call and used after it: five fill the
    // callee-saved set, the rest may live in a leaf home and be saved
    // around the call.
    let f = func(
        "declare i64 @id(i64)\n         define i64 @f(i64 %n) {\nentry:\n           %a = add i64 %n, 1\n  %b = add i64 %n, 2\n  %c = add i64 %n, 3\n           %d = add i64 %n, 4\n  %e = add i64 %n, 5\n  %f = add i64 %n, 6\n           %g = add i64 %n, 7\n  %h = add i64 %n, 8\n           %t = call i64 @id(i64 %a)\n           %s1 = add i64 %a, %b\n  %s2 = add i64 %c, %d\n  %s3 = add i64 %e, %f\n           %s4 = add i64 %g, %h\n  %s5 = add i64 %s1, %s2\n  %s6 = add i64 %s3, %s4\n           %r = add i64 %s5, %s6\n  %out = add i64 %r, %t\n  ret i64 %out\n}\n",
    );
    let a = allocate(&f);
    // %n is vreg 0; %a..%h are 1..8.
    let crossing: Vec<_> = (1..=8).filter_map(|i| a.home[i]).collect();
    assert_eq!(
        crossing.len(),
        8,
        "all eight should have a home: {:?}",
        a.home
    );
    assert_eq!(
        a.used.len(),
        5,
        "all five callee-saved in use: {:?}",
        a.used
    );
    let leaf: Vec<_> = crossing
        .iter()
        .copied()
        .filter(|r| LEAF.contains(r))
        .collect();
    assert!(
        !leaf.is_empty(),
        "some crossing value should have a leaf home: {crossing:?}"
    );
    for r in &leaf {
        assert!(
            a.leaf_saved.contains(r),
            "{r:?} should have a save slot, leaf_saved={:?}",
            a.leaf_saved
        );
    }
    assert_eq!(a.call_saves.len(), 1);
    for r in &leaf {
        assert!(
            a.call_saves[0].contains(r),
            "call should save {r:?}: {:?}",
            a.call_saves
        );
    }
}

#[test]
fn many_leaf_values_may_use_rax_rcx_or_rdx() {
    // More live values than the five callee-saved and four leaf
    // registers, and no call or branch in the way, so extras may live
    // in %rax, %rcx or %rdx.
    let mut body = String::from("define i64 @f(i64 %s) {\nentry:\n");
    let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"];
    for (i, n) in names.iter().enumerate() {
        body.push_str(&format!("  %{n} = add i64 %s, {}\n", i + 1));
    }
    body.push_str("  %t0 = add i64 %a, %b\n  %t1 = add i64 %c, %d\n  %t2 = add i64 %e, %f\n");
    body.push_str("  %t3 = add i64 %g, %h\n  %t4 = add i64 %i, %j\n  %t5 = add i64 %k, %l\n");
    body.push_str("  %u0 = add i64 %t0, %t1\n  %u1 = add i64 %t2, %t3\n  %u2 = add i64 %t4, %t5\n");
    body.push_str("  %u3 = add i64 %u0, %u1\n  %r = add i64 %u2, %u3\n  ret i64 %r\n}\n");
    let a = allocate(&func(&body));
    let temps: Vec<_> = a
        .home
        .iter()
        .flatten()
        .copied()
        .filter(|r| TEMP.contains(r))
        .collect();
    assert!(
        !temps.is_empty(),
        "expected a home in %rax/%rcx/%rdx, homes={:?}",
        a.home
    );
}

#[test]
fn a_spilled_interval_may_get_a_register_once_one_is_free() {
    // After colouring and coalescing, a spilled interval whose range now
    // has a free allowed register is given that register (second chance).
    let mut body = String::from("define i64 @f(i64 %s) {\nentry:\n  %long = add i64 %s, 1\n");
    let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"];
    for (i, n) in names.iter().enumerate() {
        body.push_str(&format!("  %{n} = add i64 %s, {}\n", i + 2));
    }
    body.push_str("  %t0 = add i64 %a, %b\n  %t1 = add i64 %c, %d\n  %t2 = add i64 %e, %f\n");
    body.push_str("  %t3 = add i64 %g, %h\n  %t4 = add i64 %i, %j\n  %t5 = add i64 %k, %l\n");
    body.push_str("  %u0 = add i64 %t0, %t1\n  %u1 = add i64 %t2, %t3\n  %u2 = add i64 %t4, %t5\n");
    body.push_str("  %u3 = add i64 %u0, %u1\n  %u4 = add i64 %u2, %u3\n");
    body.push_str("  %r = add i64 %u4, %long\n  ret i64 %r\n}\n");
    let a = allocate(&func(&body));
    assert_eq!(a.home.len(), func(&body).vreg_types.len());
    assert!(
        a.holes.is_empty(),
        "holes are not yet enabled: {:?}",
        a.holes
    );
    assert!(a.home.iter().flatten().count() >= 8, "homes {:?}", a.home);
}

#[test]
fn split_gives_a_spilled_interval_a_register_free_for_its_range() {
    // The first colouring left vreg 1 spilled; %rbx is free for its
    // whole range. If the pass were a no-op, this would stay spilled.
    let mut a = Alloc {
        home: vec![Some(Reg::R12), None],
        used: vec![Reg::R12],
        ..Alloc::default()
    };
    let intervals = vec![iv(0, 1, 4), iv(1, 2, 5)];
    let allow_of = vec![vec![Reg::R12], vec![Reg::Bx, Reg::R12]];
    split::split(&mut a, &intervals, &[], &[1, 4, 5], &allow_of);
    assert_eq!(a.home[1], Some(Reg::Bx), "homes {:?}", a.home);
    assert!(a.used.contains(&Reg::Bx), "used {:?}", a.used);
}

#[test]
fn a_tls_phi_on_one_edge_clobbers_caller_saved_homes_at_the_terminator() {
    // Instruction selection looks up @t at entry's terminator, even on
    // the branch that does not take the phi, so %b must not live in a
    // caller-saved home there.
    let f = func(
        "@t = thread_local global i32 1
         define i32 @f(i32 %a, i32 %b) {
entry:
           %c = icmp eq i32 %a, 0
  br i1 %c, label %yes, label %no
         yes:
  ret i32 %b
         no:
  %p = phi ptr [ @t, %entry ]
  %v = load i32, ptr %p
  ret i32 %v
}
",
    );
    let mut tls = HashSet::new();
    tls.insert("t".into());
    let a = allocate_with(&f, &tls, false);
    // %b is vreg 1, live at entry's terminator.
    if let Some(home) = a.home[1] {
        assert!(
            !CALLER.contains(&home),
            "%b in {home:?} would be overwritten by __tls_get_addr, homes={:?}",
            a.home
        );
    }
}

#[test]
fn an_fp80_select_does_not_clobber_a_live_flag() {
    // The false arm of an x86_fp80 select is loaded into %r8:%r9 before
    // the condition is read. %a and %b stay live through the select (they
    // are used afterwards), so the flag is under enough pressure that it
    // could take %r8 or %r9 if those were allowed. It must not.
    let f = func(
        "define x86_fp80 @f(x86_fp80 %x, x86_fp80 %y, i32 %a, i32 %b) {
entry:
           %c = icmp eq i32 %a, 0
  %s = select i1 %c, x86_fp80 %x, x86_fp80 %y
           %e = zext i1 %c to i32
  %k = add i32 %e, %a
           %m = add i32 %k, %b
  %t = sitofp i32 %m to x86_fp80
           %r = fadd x86_fp80 %s, %t
  ret x86_fp80 %r
}
",
    );
    let a = allocate(&f);
    let mut flags = Vec::new();
    for block in &f.blocks {
        for inst in &block.insts {
            if matches!(inst.op, Op::ICmp { .. }) {
                if let Some(d) = inst.def {
                    flags.push(d.0 as usize);
                }
            }
        }
    }
    assert_eq!(flags.len(), 1, "one icmp");
    if let Some(home) = a.home[flags[0]] {
        assert!(
            home != Reg::R8 && home != Reg::R9,
            "flag in {home:?} would be overwritten by the fp80 select, homes={:?}",
            a.home
        );
    }
}

#[test]
fn an_i128_float_conversion_clobbers_caller_saved_homes() {
    // sitofp i128 calls __floattidf after loading the integer into
    // %rdi:%rsi. %k is live across that helper and must not keep a
    // caller-saved home.
    let f = func(
        "define double @f(i64 %k, i128 %n) {
entry:
           %d = sitofp i128 %n to double
  %t = add i64 %k, 1
           %e = sitofp i64 %t to double
  %r = fadd double %d, %e
  ret double %r
}
",
    );
    let a = allocate(&f);
    // %k is vreg 0.
    if let Some(home) = a.home[0] {
        assert!(
            !CALLER.contains(&home),
            "%k in {home:?} would be overwritten by __floattidf, homes={:?}",
            a.home
        );
    }
}

#[test]
fn i128_icmp_does_not_clobber_a_live_flag() {
    // wcmp writes %r8 and %r9. An i1 defined before an i128 icmp and
    // used after it must not live in either, or the flag is lost
    // (tests/gnu/both/04_builtins_overflow.c, 0 * LONG_MIN).
    let f = func(
        "define i32 @f(i128 %a, i128 %b, i128 %c) {\nentry:\n           %z = icmp eq i128 %a, 0\n  %t = icmp ugt i128 %b, %c\n           %r = and i1 %z, %t\n  %e = zext i1 %r to i32\n  ret i32 %e\n}\n",
    );
    let a = allocate(&f);
    let mut flags = Vec::new();
    for block in &f.blocks {
        for inst in &block.insts {
            if matches!(inst.op, Op::ICmp { .. }) {
                if let Some(d) = inst.def {
                    flags.push(d.0 as usize);
                }
            }
        }
    }
    assert_eq!(flags.len(), 2, "two icmps");
    // The first flag is live across the second icmp.
    if let Some(home) = a.home[flags[0]] {
        assert!(
            home != Reg::R8 && home != Reg::R9,
            "flag in {home:?} would be overwritten by the i128 icmp, homes={:?}",
            a.home
        );
    }
}

#[test]
fn byval_does_not_steal_a_later_incoming_register() {
    // `%e` is byval (no register); `%k` arrives in %rdi. A home for the
    // byval pointer must not be %rdi, or the prologue overwrites %k.
    let f = func(
        "%E = type { [0 x i8] }\n\
         define i32 @take(ptr byval(%E) %e, i32 %k) {\nentry:\n  \
         %p = getelementptr [0 x i8], ptr %e, i64 0\n  %ignored = ptrtoint ptr %p to i64\n  \
         ret i32 %k\n}\n",
    );
    let a = allocate(&f);
    // %e is vreg 0, %k is vreg 1 (then %p, %ignored).
    assert_ne!(
        a.home[0],
        Some(Reg::Di),
        "%e must not sit in %k's incoming %rdi, homes={:?}",
        a.home
    );
}

#[test]
fn a_call_result_does_not_share_a_register_with_a_value_live_across_the_call() {
    // %v is a phi of an incoming argument, so coalescing wants to give
    // it %n's %rdi; %u is an unused call result that also prefers a
    // leaf home. They overlap at the call and must not share a register,
    // or the restore after the call would be skipped (keep == %rdi) and
    // `ret %v` would return %u (hosted/08_threads.c, worker).
    let f = func(
        "declare i32 @g()\n\
         define i32 @f(i32 %n) {\nentry:\n  %c = icmp ne i32 %n, 0\n  \
         br i1 %c, label %nz, label %z\n\
         z:\n  br label %join\n\
         nz:\n  br label %join\n\
         join:\n  %v = phi i32 [ 0, %z ], [ %n, %nz ]\n  %u = call i32 @g()\n  ret i32 %v\n}\n",
    );
    let a = allocate(&f);
    let candidate: Vec<bool> = f.vreg_types.iter().map(super::fits_register).collect();
    let list = intervals(&f, &candidate);
    let calls = super::liveness::call_positions(&f);
    assert_eq!(calls.len(), 1);
    let pos = calls[0];
    let at_call: Vec<Reg> = list
        .iter()
        .filter(|iv| iv.start <= pos && iv.end >= pos)
        .filter_map(|iv| a.home(iv.reg))
        .collect();
    for (i, r) in at_call.iter().enumerate() {
        assert!(
            !at_call[i + 1..].contains(r),
            "a value live across the call shares a home with the result, homes={at_call:?}"
        );
    }
}

#[test]
fn a_float_add_gets_an_xmm_home() {
    let f = func(
        "define float @add(float %a, float %b) {
entry:
  %s = fadd float %a, %b
  ret float %s
}
",
    );
    let a = allocate(&f);
    assert!(
        a.home.iter().all(|h| h.is_none()),
        "floats must not take a general-purpose home, homes={:?}",
        a.home
    );
    for i in 0..3 {
        assert!(
            a.xmm_home[i].is_some(),
            "%{i} should have an SSE home, xmm_home={:?}",
            a.xmm_home
        );
        let x = a.xmm_home[i].unwrap();
        assert!(
            (2..=15).contains(&x.0),
            "%{i} home %xmm{} is not in the pool",
            x.0
        );
    }
}

#[test]
fn a_float_live_across_a_call_is_saved() {
    let f = func(
        "declare float @g(float)
         define float @cross(float %a) {
entry:
  %x = fadd float %a, 1.0
  %y = call float @g(float %x)
  %z = fadd float %x, %y
  ret float %z
}
",
    );
    let a = allocate(&f);
    // %x is vreg 1 (after %a).
    assert!(
        a.xmm_home[1].is_some(),
        "%x should have an SSE home, xmm_home={:?}",
        a.xmm_home
    );
    let home = a.xmm_home[1].unwrap();
    assert_eq!(a.xmm_call_saves.len(), 1, "one ABI call");
    assert!(
        a.xmm_call_saves[0].contains(&home),
        "%x in {home:?} should be saved around the call, saves={:?}, xmm_home={:?}",
        a.xmm_call_saves,
        a.xmm_home
    );
    assert!(
        a.xmm_saved.contains(&home),
        "{home:?} should have a frame slot, xmm_saved={:?}",
        a.xmm_saved
    );
}

#[test]
fn a_vector_of_two_floats_gets_an_xmm_home() {
    let f = func(
        "define <2 x float> @add(<2 x float> %a, <2 x float> %b) {
entry:
  %s = fadd <2 x float> %a, %b
  ret <2 x float> %s
}
",
    );
    let a = allocate(&f);
    for i in 0..3 {
        assert!(
            a.xmm_home[i].is_some(),
            "%{i} should have an SSE home, xmm_home={:?}",
            a.xmm_home
        );
    }
}

#[test]
fn x86_fp80_stays_in_memory() {
    let f = func(
        "define x86_fp80 @add(x86_fp80 %a, x86_fp80 %b) {
entry:
  %s = fadd x86_fp80 %a, %b
  ret x86_fp80 %s
}
",
    );
    let a = allocate(&f);
    assert!(
        a.xmm_home.iter().all(|h| h.is_none()),
        "x86_fp80 must stay in memory, xmm_home={:?}",
        a.xmm_home
    );
    assert!(a.home.iter().all(|h| h.is_none()), "homes={:?}", a.home);
}

#[test]
fn m21_the_cheapest_interval_is_spilled() {
    use super::linear::scan_in;
    let pool = &POOL[..1];
    let work = |ivs: Vec<Interval>| ivs.into_iter().map(|i| (i, pool.to_vec())).collect();
    // %0 is long but used often (a loop value); %1 is short and cheap.
    // Poletto and Sarkar would spill %0; the cost rule spills %1.
    let a = scan_in(2, work(vec![iv(0, 0, 10), iv(1, 1, 2)]), pool, &[800, 3]);
    assert_eq!(a.home, vec![Some(Reg::Bx), None]);
    // The current interval is spilled when it is the cheaper one ...
    let a = scan_in(2, work(vec![iv(0, 0, 5), iv(1, 1, 9)]), pool, &[2, 1]);
    assert_eq!(a.home, vec![Some(Reg::Bx), None]);
    // ... and evicts the active one when that is cheaper.
    let a = scan_in(2, work(vec![iv(0, 0, 5), iv(1, 1, 9)]), pool, &[1, 2]);
    assert_eq!(a.home, vec![None, Some(Reg::Bx)]);
    // Equal costs fall back to "ends last".
    let a = scan_in(2, work(vec![iv(0, 0, 10), iv(1, 1, 2)]), pool, &[5, 5]);
    assert_eq!(a.home, vec![None, Some(Reg::Bx)]);
}

const M21_LOOP: &str = "declare void @g()\n\
    define i32 @f(i32 %n, i32 %k) {\nentry:\n  br label %head\n\
    head:\n  %i = phi i32 [ 0, %entry ], [ %j, %body ]\n  %c = icmp slt i32 %i, %n\n  \
    br i1 %c, label %body, label %done\n\
    body:\n  call void @g()\n  %j = add i32 %i, 1\n  br label %head\n\
    done:\n  %r = add i32 %i, %k\n  ret i32 %r\n}\n";

#[test]
fn m21_block_frequencies_weight_loops() {
    use super::cost::{block_freqs, loop_depths, ENTRY_FREQ, LOOP_WEIGHT};
    let f = func(M21_LOOP);
    let names: Vec<&str> = f.blocks.iter().map(|b| b.name.as_str()).collect();
    let at = |n: &str| names.iter().position(|&b| b == n).expect("block");
    let depth = loop_depths(&f);
    assert_eq!(depth[at("entry")], 0);
    assert_eq!(depth[at("head")], 1);
    assert_eq!(depth[at("body")], 1);
    assert_eq!(depth[at("done")], 0);
    let freq = block_freqs(&f, &depth);
    assert_eq!(freq[at("entry")], ENTRY_FREQ);
    assert_eq!(freq[at("head")], ENTRY_FREQ * LOOP_WEIGHT);
    assert!(freq[at("body")] > freq[at("entry")], "freq={freq:?}");
    assert!(freq[at("done")] < freq[at("head")], "freq={freq:?}");
}

#[test]
fn m21_loop_values_cost_more_and_avoid_caller_saved_homes() {
    use super::cost::costs;
    let f = func(M21_LOOP);
    let c = costs(&f);
    // Registers: %n 0, %k 1, then %j (named by the phi), %i, %c, %r.
    let (n, k, i) = (0usize, 1usize, 3usize);
    assert!(c.spill[i] > c.spill[n], "spill={:?}", c.spill);
    assert!(c.spill[n] > c.spill[k], "spill={:?}", c.spill);
    // %k is live around the loop and its call but used once after it:
    // saving a caller-saved home around every call costs more than
    // spilling it.
    let candidate: Vec<bool> = f.vreg_types.iter().map(super::fits_register).collect();
    let list = intervals(&f, &candidate);
    let get = |r: usize| {
        *list
            .iter()
            .find(|x| x.reg == VReg(r as u32))
            .expect("interval")
    };
    let kv = get(k);
    assert!(c.calls_inside(kv.start, kv.end) > 0);
    assert!(c.caller_saved_loses(VReg(k as u32), kv.start, kv.end));
    // The induction variable is used in the loop as often as the call
    // runs, so it does not lose its caller-saved choices.
    let iv_ = get(i);
    assert!(!c.caller_saved_loses(VReg(i as u32), iv_.start, iv_.end));
}

#[test]
fn m21_block_frequencies_count_every_switch_edge() {
    use super::cost::{block_freqs, loop_depths, ENTRY_FREQ, LOOP_WEIGHT};
    // Three of four switch edges reach %a, one reaches %b.
    let f = func(
        "define i32 @f(i32 %x) {\nentry:\n  switch i32 %x, label %a [ i32 1, label %a\n i32 2, label %a\n i32 3, label %b ]\n\
         a:\n  ret i32 1\nb:\n  ret i32 2\n}\n",
    );
    let at = |n: &str| f.blocks.iter().position(|b| b.name == n).expect("block");
    let freq = block_freqs(&f, &loop_depths(&f));
    assert_eq!(freq[at("a")], ENTRY_FREQ * 3 / 4, "freq={freq:?}");
    assert_eq!(freq[at("b")], ENTRY_FREQ / 4, "freq={freq:?}");
    // Six self-loops one after another: each is one level deep.
    let mut body = String::from("define void @g(i1 %c) {\nentry:\n  br label %l1\n");
    for k in 1..=6 {
        let next = if k == 6 {
            "done".to_string()
        } else {
            format!("l{}", k + 1)
        };
        body.push_str(&format!("l{k}:\n  br i1 %c, label %l{k}, label %{next}\n"));
    }
    body.push_str("done:\n  ret void\n}\n");
    let g = func(&body);
    let at = |n: &str| g.blocks.iter().position(|b| b.name == n).expect("block");
    let depth = loop_depths(&g);
    let freq = block_freqs(&g, &depth);
    assert!(depth.iter().all(|&d| d <= 1), "depth={depth:?}");
    assert_eq!(freq[at("l1")], ENTRY_FREQ * LOOP_WEIGHT);
    assert!(freq[at("done")] <= freq[at("l1")], "freq={freq:?}");
}

#[test]
fn m21_block_frequency_weight_stops_at_the_depth_cap() {
    use super::cost::{block_freqs, loop_depths, DEPTH_MAX};
    // Six properly nested loops h1 > h2 > ... > h6, each with a latch.
    let n = 6;
    let mut body = String::from("define void @g(i1 %c) {\nentry:\n  br label %h1\n");
    for k in 1..=n {
        let inner = if k == n {
            format!("x{k}")
        } else {
            format!("h{}", k + 1)
        };
        body.push_str(&format!("h{k}:\n  br i1 %c, label %{inner}, label %e{k}\n"));
    }
    body.push_str(&format!("x{n}:\n  br label %h{n}\n"));
    for k in (1..=n).rev() {
        let back = if k == 1 {
            "done".to_string()
        } else {
            format!("h{}", k - 1)
        };
        // Leaving loop k returns to the latch of the loop around it.
        body.push_str(&format!("e{k}:\n  br label %{back}\n"));
    }
    body.push_str("done:\n  ret void\n}\n");
    let g = func(&body);
    let at = |n: &str| g.blocks.iter().position(|b| b.name == n).expect("block");
    let depth = loop_depths(&g);
    assert_eq!(depth[at("h1")], 1, "depth={depth:?}");
    assert_eq!(depth[at("h6")], DEPTH_MAX, "depth={depth:?}");
    let freq = block_freqs(&g, &depth);
    // h5 and h6 are both at the cap: entering h6 adds no weight, so it
    // gets half of h5 (one of h5's two edges).
    assert_eq!(depth[at("h5")], DEPTH_MAX);
    assert_eq!(freq[at("h6")], freq[at("h5")] / 2, "freq={freq:?}");
}

#[test]
fn m21_indirectbr_phis_stay_in_memory() {
    // A computed-goto loop: %i is a phi in a block an `indirectbr`
    // reaches. Its copy is made before the jump whichever destination
    // the jump takes, so it keeps a stack slot, as before M21.
    let f = func(
        "define i64 @f(i64 %n) {\nentry:\n  br label %top\n\
         top:\n  %i = phi i64 [ 0, %entry ], [ %j, %top ]\n  %j = add i64 %i, 1\n  \
         %c = icmp slt i64 %j, %n\n  %t = select i1 %c, ptr blockaddress(@f, %top), ptr blockaddress(@f, %out)\n  \
         indirectbr ptr %t, [label %top, label %out]\n\
         out:\n  ret i64 %j\n}\n",
    );
    let a = allocate(&f);
    let i = f
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .find_map(|x| match x.op {
            Op::Phi { .. } => x.def,
            _ => None,
        })
        .expect("phi");
    assert!(a.home(i).is_none(), "homes={:?}", a.home);
}

#[test]
fn m21_loop_depths_find_every_latch_of_a_header() {
    use super::cost::loop_depths;
    // One header with three back edges (two `continue`s and the loop's
    // end), and a block after the loop.
    let f = func(
        "define void @f(i1 %a, i1 %b) {\nentry:\n  br label %head\n\
         head:\n  br i1 %a, label %s1, label %done\n\
         s1:\n  br i1 %b, label %head, label %s2\n\
         s2:\n  br i1 %a, label %head, label %s3\n\
         s3:\n  br label %head\n\
         done:\n  ret void\n}\n",
    );
    let at = |n: &str| f.blocks.iter().position(|b| b.name == n).expect("block");
    let depth = loop_depths(&f);
    for n in ["head", "s1", "s2", "s3"] {
        assert_eq!(depth[at(n)], 1, "{n}: depth={depth:?}");
    }
    assert_eq!(depth[at("entry")], 0);
    assert_eq!(depth[at("done")], 0);
}

#[test]
fn a_leaf_home_crossing_calls_is_stored_once_at_its_definition() {
    // M25: %a..%h are defined before two calls and used four times
    // after them; those in caller-saved homes are stored to their save
    // slot right after their definition, and the stores before the calls
    // go.
    let f = func(
        "declare void @g(i64)\ndefine i64 @f(i64 %n) {\nentry:\n  %a = add i64 %n, 1\n  %b = add i64 %n, 2\n  %c = add i64 %n, 3\n  %d = add i64 %n, 4\n  %e = add i64 %n, 5\n  %f = add i64 %n, 6\n  %g = add i64 %n, 7\n  %h = add i64 %n, 8\n  call void @g(i64 %n)\n  call void @g(i64 %n)\n  %x1 = add i64 %n, %a\n  %x2 = add i64 %x1, %b\n  %x3 = add i64 %x2, %c\n  %x4 = add i64 %x3, %d\n  %x5 = add i64 %x4, %e\n  %x6 = add i64 %x5, %f\n  %x7 = add i64 %x6, %g\n  %x8 = add i64 %x7, %h\n  %x9 = add i64 %x8, %a\n  %x10 = add i64 %x9, %b\n  %x11 = add i64 %x10, %c\n  %x12 = add i64 %x11, %d\n  %x13 = add i64 %x12, %e\n  %x14 = add i64 %x13, %f\n  %x15 = add i64 %x14, %g\n  %x16 = add i64 %x15, %h\n  %x17 = add i64 %x16, %a\n  %x18 = add i64 %x17, %b\n  %x19 = add i64 %x18, %c\n  %x20 = add i64 %x19, %d\n  %x21 = add i64 %x20, %e\n  %x22 = add i64 %x21, %f\n  %x23 = add i64 %x22, %g\n  %x24 = add i64 %x23, %h\n  %x25 = add i64 %x24, %a\n  %x26 = add i64 %x25, %b\n  %x27 = add i64 %x26, %c\n  %x28 = add i64 %x27, %d\n  %x29 = add i64 %x28, %e\n  %x30 = add i64 %x29, %f\n  %x31 = add i64 %x30, %g\n  %x32 = add i64 %x31, %h\n  ret i64 %x32\n}\n",
    );
    let a = allocate(&f);
    assert_eq!(a.call_saves.len(), 2);
    let leaf: Vec<(usize, Reg)> = (1..=8)
        .filter_map(|i| a.home[i].map(|r| (i, r)))
        .filter(|(_, r)| super::CALLER.contains(r))
        .collect();
    assert!(
        !leaf.is_empty(),
        "some value should have a leaf home: {:?}",
        a.home
    );
    for (i, r) in &leaf {
        assert!(
            a.def_saves.iter().any(|(_, v)| v.0 as usize == *i),
            "%{i} in {r:?} should be stored at its definition: {:?}",
            a.def_saves
        );
        for c in 0..2 {
            assert!(a.call_saves[c].contains(r) && a.call_stored[c].contains(r));
        }
    }
    for c in 0..2 {
        for r in &a.call_stored[c] {
            assert!(
                a.call_saves[c].contains(r),
                "only saved registers are skipped"
            );
        }
    }
}

#[test]
fn a_leaf_home_crossing_one_call_in_its_block_keeps_the_store_before_it() {
    // M25: storing at the definition would cost as much as the store
    // before the call, so nothing moves.
    let f = func(
        "declare i64 @id(i64)\n         define i64 @f(i64 %n) {\nentry:\n           %a = add i64 %n, 1\n  %b = add i64 %n, 2\n  %c = add i64 %n, 3\n           %d = add i64 %n, 4\n  %e = add i64 %n, 5\n  %f = add i64 %n, 6\n           %g = add i64 %n, 7\n  %h = add i64 %n, 8\n           %t = call i64 @id(i64 %a)\n           %s1 = add i64 %a, %b\n  %s2 = add i64 %c, %d\n  %s3 = add i64 %e, %f\n           %s4 = add i64 %g, %h\n  %s5 = add i64 %s1, %s2\n  %s6 = add i64 %s3, %s4\n           %r = add i64 %s5, %s6\n  %out = add i64 %r, %t\n  ret i64 %out\n}\n",
    );
    let a = allocate(&f);
    assert!(a.def_saves.is_empty(), "{:?}", a.def_saves);
    assert!(a.call_stored.iter().all(|c| c.is_empty()));
}

/// Two loops in sequence: invariants defined at entry are used only in
/// the second loop; the first carries ten accumulators.
fn m27_two_phases() -> Function {
    let mut s = String::from("define i64 @f(i64 %n, ptr %p) {\nentry:\n");
    for k in 0..8 {
        s.push_str(&format!(
            "  %q{k} = getelementptr i64, ptr %p, i64 {k}\n  %a{k} = load i64, ptr %q{k}\n"
        ));
    }
    s.push_str("  br label %h1\nh1:\n  %i = phi i64 [ 0, %entry ], [ %i2, %b1 ]\n");
    for k in 0..10 {
        s.push_str(&format!(
            "  %s{k} = phi i64 [ {k}, %entry ], [ %t{k}, %b1 ]\n"
        ));
    }
    s.push_str("  %c1 = icmp slt i64 %i, %n\n  br i1 %c1, label %b1, label %x1\nb1:\n");
    for k in 0..10 {
        s.push_str(&format!("  %t{k} = mul i64 %s{k}, %s{}\n", (k + 1) % 10));
    }
    s.push_str(
        "  %i2 = add i64 %i, 1\n  br label %h1\nx1:\n  %z = add i64 %s0, %s9\n  br label %h2\n",
    );
    s.push_str("h2:\n  %j = phi i64 [ 0, %x1 ], [ %j2, %b2 ]\n  %acc = phi i64 [ %z, %x1 ], [ %u7, %b2 ]\n");
    s.push_str("  %c2 = icmp slt i64 %j, %n\n  br i1 %c2, label %b2, label %x2\nb2:\n");
    s.push_str("  %u0 = add i64 %acc, %a0\n");
    for k in 1..8 {
        s.push_str(&format!("  %u{k} = xor i64 %u{}, %a{k}\n", k - 1));
    }
    s.push_str("  %j2 = add i64 %j, 1\n  br label %h2\nx2:\n  ret i64 %acc\n}\n");
    func(&s)
}

#[test]
fn m27_loop_bodies_follow_their_headers() {
    // Block indices: entry 0, h1 1, b1 2, x1 3, h2 4, b2 5, x2 6. In
    // reverse postorder with successors in order, b1 would come last.
    let f = m27_two_phases();
    let order: Vec<u32> = super::liveness::program_order(&f)
        .iter()
        .map(|b| b.0)
        .collect();
    assert_eq!(
        order,
        vec![0, 1, 2, 3, 4, 5, 6],
        "loop bodies follow their headers"
    );
    let plain: Vec<u32> = super::liveness::plain_order(&f)
        .iter()
        .map(|b| b.0)
        .collect();
    assert_ne!(
        plain, order,
        "the plain order puts a loop body after the code after the loop"
    );
    let (tops, bottoms) = super::liveness::number_positions(&f);
    assert!(bottoms[1] < tops[2] && bottoms[2] < tops[3]);
}

#[test]
fn m27_invariants_of_a_later_loop_live_there_in_registers() {
    let f = m27_two_phases();
    let a = allocate(&f);
    assert!(!a.regions.is_empty(), "no loop split: homes {:?}", a.home);
    let (tops, bottoms) = super::liveness::number_positions(&f);
    for g in &a.regions {
        assert!(
            a.home(g.reg).is_none(),
            "a split value has no whole-life home"
        );
        assert!(!g.reloads.is_empty(), "{g:?}");
        for &rel in &g.reloads {
            match rel {
                super::region::SplitReload::BlockEnd(pre) => {
                    assert!(matches!(f.blocks[pre].term, Term::Br(_)), "{g:?}");
                    assert!(g
                        .ranges
                        .iter()
                        .any(|&(s, e)| s <= bottoms[pre] && bottoms[pre] <= e));
                }
                super::region::SplitReload::BeforePos(pos) => {
                    assert!(g.ranges.iter().any(|&(s, e)| s <= pos && pos <= e));
                }
            }
        }
        // Nothing else lives in the register where the split value does.
        for iv in &a.intervals {
            if iv.reg != g.reg && a.home(iv.reg) == Some(g.home) {
                assert!(
                    g.ranges.iter().all(|&(s, e)| iv.end < s || e < iv.start),
                    "{iv:?} shares {:?} with {g:?}",
                    g.home
                );
            }
        }
        for h in &a.regions {
            if h != g && h.home == g.home {
                assert!(h
                    .ranges
                    .iter()
                    .all(|&(s, e)| g.ranges.iter().all(|&(t, u)| e < t || u < s)));
            }
        }
        // Inside its ranges the value's home is the region's register.
        let (s, _) = g.ranges[0];
        assert_eq!(a.home_at(g.reg, s), Some(g.home));
        assert_eq!(
            a.home_at(g.reg, tops[0]),
            None,
            "the entry block reads the slot"
        );
    }
    // Callee-saved registers a split uses are saved by the prologue.
    for g in &a.regions {
        if POOL.contains(&g.home) {
            assert!(a.used.contains(&g.home), "{:?} not in {:?}", g.home, a.used);
        }
    }
}

#[test]
fn m27_region_home_lookup() {
    let a = Alloc {
        home: vec![None, None, Some(Reg::Bx)],
        regions: vec![
            super::region::Region {
                reg: VReg(0),
                home: Reg::R12,
                reloads: vec![super::region::SplitReload::BlockEnd(0)],
                ranges: vec![(5, 9), (20, 30)],
            },
            super::region::Region {
                reg: VReg(0),
                home: Reg::R13,
                reloads: vec![super::region::SplitReload::BlockEnd(1)],
                ranges: vec![(40, 41)],
            },
            super::region::Region {
                reg: VReg(1),
                home: Reg::Di,
                reloads: vec![super::region::SplitReload::BeforePos(5)],
                ranges: vec![(5, 6)],
            },
        ],
        ..Alloc::default()
    };
    let at = |v: u32, p: u32| a.home_at(VReg(v), p);
    assert_eq!(at(0, 4), None);
    assert_eq!(at(0, 5), Some(Reg::R12));
    assert_eq!(at(0, 9), Some(Reg::R12));
    assert_eq!(at(0, 10), None);
    assert_eq!(at(0, 25), Some(Reg::R12));
    assert_eq!(at(0, 41), Some(Reg::R13));
    assert_eq!(at(1, 6), Some(Reg::Di));
    assert_eq!(at(1, 7), None);
    assert_eq!(at(2, 7), Some(Reg::Bx));
}

#[test]
fn a_phi_shares_its_register_with_the_value_of_its_most_frequent_edge() {
    // M37: %x and %y are live together, so %p can share a register with
    // only one of them. The branch weights decide which edge into %join
    // is frequent; %p takes the register of the value that edge carries,
    // and the copy lands on the rare edge, whichever incoming value is
    // listed first.
    for x_hot in [true, false] {
        let (wt, wf) = if x_hot { (2000, 1) } else { (1, 2000) };
        let f = func(&format!(
            "define i64 @f(i64 %a, i64 %b, i1 %c) {{
entry:
  %x = add i64 %a, 1
  %y = add i64 %b, 2
  br i1 %c, label %l, label %r, !prof !{{!\"branch_weights\", i32 {wt}, i32 {wf}}}
l:
  br label %join
r:
  br label %join
join:
  %p = phi i64 [ %x, %l ], [ %y, %r ]
  ret i64 %p
}}
"
        ));
        let def = |b: usize, i: usize| f.blocks[b].insts[i].def.expect("a definition").0 as usize;
        let (x, y, p) = (def(0, 0), def(0, 1), def(3, 0));
        let a = allocate(&f);
        assert!(a.home[p].is_some(), "{:?}", a.home);
        assert_ne!(a.home[x], a.home[y], "{:?}", a.home);
        let hot = if x_hot { x } else { y };
        assert_eq!(a.home[p], a.home[hot], "x_hot={x_hot}: {:?}", a.home);
    }
}

#[test]
fn a_phi_takes_the_register_that_saves_the_most_copies_over_all_its_edges() {
    // M38: %x is live with both %y and %z (stored after each is
    // defined), so %p can share a register with %x or with %y and %z,
    // which sit in one register (live on different arms). The edge from
    // %ea carries 40% of the flow, the edges from %eb and %ec 30% each.
    // Joined pair by pair, the hottest pair (%p, %x) wins and both 30%
    // edges keep a copy; weighed together, %y's register saves 60%.
    let f = func(
        "define i64 @f(i64 %a, i64 %b, i1 %c, i1 %d, ptr %m) {
entry:
  %x = add i64 %a, 1
  br i1 %c, label %ea, label %rest, !prof !{!\"branch_weights\", i32 400, i32 600}
rest:
  br i1 %d, label %eb, label %ec, !prof !{!\"branch_weights\", i32 300, i32 300}
ea:
  br label %join
eb:
  %y = add i64 %b, 2
  store i64 %x, ptr %m
  br label %join
ec:
  %z = add i64 %b, 3
  store i64 %x, ptr %m
  br label %join
join:
  %p = phi i64 [ %x, %ea ], [ %y, %eb ], [ %z, %ec ]
  ret i64 %p
}
",
    );
    let def = |b: usize, i: usize| f.blocks[b].insts[i].def.expect("a definition").0 as usize;
    let (x, y, z, p) = (def(0, 0), def(3, 0), def(4, 0), def(5, 0));
    let a = allocate(&f);
    assert!(a.home[p].is_some(), "{:?}", a.home);
    assert_ne!(a.home[x], a.home[y], "{:?}", a.home);
    assert_eq!(a.home[y], a.home[z], "{:?}", a.home);
    assert_eq!(a.home[p], a.home[y], "{:?}", a.home);
}

#[test]
fn a_phi_and_its_incoming_value_move_together_into_a_third_register() {
    // M38: from a colouring where %p (in %rsi) cannot move to %v's %rdi
    // (%x, live beside %p, is there) and %v cannot move to %rsi (%y,
    // live beside %v, is there), coalescing moves both into %r8, which
    // neither had. One pair by one, they stayed apart (M37).
    let f = func(
        "define i64 @f(i64 %a, i64 %b) {
entry:
  %v = add i64 %a, 1
  %y = add i64 %b, 4
  %y2 = add i64 %y, %v
  store i64 %y2, ptr null
  br label %join
join:
  %p = phi i64 [ %v, %entry ]
  %x = add i64 %b, 3
  %u = add i64 %p, %x
  ret i64 %u
}
",
    );
    let def = |b: usize, i: usize| f.blocks[b].insts[i].def.expect("a definition").0 as usize;
    let (v, y, y2, p, x, u) = (
        def(0, 0),
        def(0, 1),
        def(0, 2),
        def(1, 0),
        def(1, 1),
        def(1, 2),
    );
    let n = f.vreg_types.len();
    let live = super::coalesce::live_for_coalesce(&f, n);
    let mut a = Alloc {
        home: vec![None; n],
        ..Alloc::default()
    };
    let b = f.params[1].reg.0 as usize;
    a.home[b] = Some(Reg::R9);
    a.home[v] = Some(Reg::Di);
    a.home[y] = Some(Reg::Si);
    a.home[p] = Some(Reg::Si);
    a.home[x] = Some(Reg::Di);
    let _ = (y2, u);
    let allow = vec![vec![Reg::Di, Reg::Si, Reg::R8, Reg::R9]; n];
    super::coalesce::coalesce(&f, &mut a, &allow, &live, None);
    assert_eq!(a.home[p], Some(Reg::R8), "{:?}", a.home);
    assert_eq!(a.home[v], Some(Reg::R8), "{:?}", a.home);
}

#[test]
fn m47_call_boundary_split_gives_spilled_value_register_in_hot_stretch() {
    // Seven values live across a call in entry fill the 5 callee-saved regs
    // (with fp) and spill the cheapest ones; a spilled value used several
    // times in a call-free stretch after the call gets a BeforePos Region.
    let mut body = String::from(
        "declare i64 @ext(i64)
         define i64 @f(i64 %a, i64 %b, i64 %c, i64 %d, i64 %e, i64 %g, ptr %p) {
         entry:
           %v0 = add i64 %a, 1
           %v1 = add i64 %b, 2
           %v2 = add i64 %c, 3
           %v3 = add i64 %d, 4
           %v4 = add i64 %e, 5
           %v5 = add i64 %g, 6
           %v6 = load i64, ptr %p, align 8
           %c0 = call i64 @ext(i64 %v0)
           %c1 = call i64 @ext(i64 %c0)
           %c2 = call i64 @ext(i64 %c1)
           %c3 = call i64 @ext(i64 %c2)
           %c4 = call i64 @ext(i64 %c3)
",
    );
    // Keep %v0..%v5 hotter than %v6 so %v6 is spilled, then use %v6 four
    // times in a call-free stretch.
    for i in 0..6 {
        body.push_str(&format!(
            "  %h{i}_0 = add i64 %v0, %v1
               %h{i}_1 = add i64 %v2, %v3
               %h{i}_2 = add i64 %v4, %v5
               %h{i}_3 = add i64 %h{i}_0, %h{i}_1
               %h{i}_4 = add i64 %h{i}_3, %h{i}_2
"
        ));
    }
    body.push_str(
        "  %u0 = add i64 %v6, %h5_4
           %u1 = xor i64 %u0, %v6
           %u2 = add i64 %u1, %v6
           %u3 = sub i64 %u2, %v6
           %r = add i64 %u3, %c4
           ret i64 %r
         }
",
    );
    let m = super::super::reader::read_module(&body).expect("parse");
    let f = &m.funcs[1];
    let a = allocate(f);
    let has_stretch = a.regions.iter().any(|g| {
        g.reloads
            .iter()
            .any(|r| matches!(r, super::region::SplitReload::BeforePos(_)))
    });
    assert!(
        has_stretch,
        "expected BeforePos call-boundary split region; homes={:?}, regions={:?}",
        a.home, a.regions
    );
    // Verify no LEAF region spans any ABI call and no region overlaps a homed interval.
    for g in &a.regions {
        assert!(a.home(g.reg).is_none());
        if LEAF.contains(&g.home) {
            for &(s, e) in &g.ranges {
                assert!(
                    !a.calls.iter().any(|&c| s <= c && c <= e),
                    "LEAF region {g:?} spans call in {:?}",
                    a.calls
                );
            }
        }
        for iv in &a.intervals {
            if iv.reg != g.reg && a.home(iv.reg) == Some(g.home) {
                assert!(
                    g.ranges.iter().all(|&(s, e)| iv.end < s || e < iv.start),
                    "{iv:?} overlaps {g:?}"
                );
            }
        }
    }
}

#[test]
fn m47_multi_preheader_loop_splits_invariant_into_register() {
    // Phase 1 has a hotter loop occupying all 5 callee-saved regs so %inv
    // (used in phase 2's loop) is spilled by linear scan. Phase 2 is a loop
    // entered from two outside unconditional-branch blocks (no single
    // preheader) and must split %inv into a callee-saved register with
    // BlockEnd reloads in both entry blocks.
    let body = "declare i64 @ext(i64)
define i64 @f(i1 %cond, i64 %inv, i64 %a, i64 %b, i64 %c, i64 %d, i64 %e, i64 %g, i64 %h) {
entry:
  br label %l1
l1:
  %i1 = phi i64 [ 0, %entry ], [ %ni1, %l1 ]
  %s0 = phi i64 [ %a, %entry ], [ %ns0, %l1 ]
  %s1 = phi i64 [ %b, %entry ], [ %ns1, %l1 ]
  %s2 = phi i64 [ %c, %entry ], [ %ns2, %l1 ]
  %s3 = phi i64 [ %d, %entry ], [ %ns3, %l1 ]
  %s4 = phi i64 [ %e, %entry ], [ %ns4, %l1 ]
  %s5 = phi i64 [ %g, %entry ], [ %ns5, %l1 ]
  %s6 = phi i64 [ %h, %entry ], [ %ns6, %l1 ]
  %k0 = call i64 @ext(i64 %i1)
  %k1 = call i64 @ext(i64 %k0)
  %k2 = call i64 @ext(i64 %k1)
  %x0 = add i64 %s0, %k2
  %x1 = add i64 %s1, %s0
  %x2 = add i64 %s2, %s1
  %x3 = add i64 %s3, %s2
  %x4 = add i64 %s4, %s3
  %x5 = add i64 %s5, %s4
  %x6 = add i64 %s6, %s5
  %ns0 = xor i64 %x0, %s0
  %ns1 = xor i64 %x1, %s1
  %ns2 = xor i64 %x2, %s2
  %ns3 = xor i64 %x3, %s3
  %ns4 = xor i64 %x4, %s4
  %ns5 = xor i64 %x5, %s5
  %ns6 = xor i64 %x6, %s6
  %ni1 = add i64 %i1, 1
  %c1 = icmp slt i64 %ni1, 100
  br i1 %c1, label %l1, label %mid
mid:
  %m0 = add i64 %ns0, %ns1
  %m1 = add i64 %ns2, %ns3
  %m2 = add i64 %ns4, %ns5
  %m3 = add i64 %m0, %m1
  %m4 = add i64 %m2, %ns6
  %m5 = add i64 %m3, %m4
  br i1 %cond, label %pre1, label %pre2
pre1:
  %p1 = add i64 %m5, 1
  br label %l2
pre2:
  %p2 = sub i64 %m5, 1
  br label %l2
l2:
  %i2 = phi i64 [ 0, %pre1 ], [ 1, %pre2 ], [ %ni2, %l2 ]
  %acc = phi i64 [ %p1, %pre1 ], [ %p2, %pre2 ], [ %nacc, %l2 ]
  %t0 = add i64 %acc, %inv
  %t1 = xor i64 %t0, %inv
  %t2 = add i64 %t1, %inv
  %nacc = call i64 @ext(i64 %t2)
  %ni2 = add i64 %i2, 1
  %c2 = icmp slt i64 %ni2, 100
  br i1 %c2, label %l2, label %exit
exit:
  ret i64 %nacc
}
";
    let m = super::super::reader::read_module(body).expect("parse");
    let f = &m.funcs[1];
    let a = allocate(f);
    // Review: check the reload list of the invariant's own region, and
    // require the two distinct entry blocks `pre1` and `pre2` (block
    // numbers 3 and 4), so two reloads for one block cannot pass.
    // `%inv` is the second parameter.
    let inv = f.params[1].reg.0 as usize;
    let mut ends: Vec<usize> = a
        .regions
        .iter()
        .filter(|g| g.reg.0 as usize == inv)
        .flat_map(|g| g.reloads.iter())
        .filter_map(|r| match r {
            super::region::SplitReload::BlockEnd(b) => Some(*b),
            _ => None,
        })
        .collect();
    ends.sort_unstable();
    ends.dedup();
    let multi = ends == [3, 4];
    assert!(
        multi,
        "expected a multi-preheader BlockEnd split region; homes={:?}, regions={:?}",
        a.home, a.regions
    );
}

#[test]
fn m47_review_stretch_clobber_check_reaches_terminator_after_last_instruction() {
    // Block 0: top 1, last instruction 3, terminator 4.
    // Block 1: top 5 (phis), last instruction 6, terminator 7.
    let tops = [1, 5];
    let bottoms = [4, 7];
    // Last use is the block's last instruction: include the terminator.
    assert_eq!(super::region::stretch_clobber_end(3, &tops, &bottoms), 4);
    assert_eq!(super::region::stretch_clobber_end(6, &tops, &bottoms), 7);
    // Review: a load folded into a later compare is read at the compare,
    // so uses two or three positions before the terminator reach it too.
    // Block 2: top 8, instructions 9..=12, terminator 13.
    let tops3 = [1, 5, 8];
    let bottoms3 = [4, 7, 13];
    assert_eq!(
        super::region::stretch_clobber_end(11, &tops3, &bottoms3),
        13
    );
    assert_eq!(
        super::region::stretch_clobber_end(10, &tops3, &bottoms3),
        13
    );
    // Earlier uses and terminator uses are unchanged.
    assert_eq!(super::region::stretch_clobber_end(9, &tops3, &bottoms3), 9);
    assert_eq!(super::region::stretch_clobber_end(2, &tops, &bottoms), 4);
    assert_eq!(super::region::stretch_clobber_end(4, &tops, &bottoms), 4);
    assert_eq!(super::region::stretch_clobber_end(7, &tops, &bottoms), 7);
}

#[test]
fn m47_review_pos_reload_writes_reports_reload_register() {
    use super::region::{Region, SplitReload};
    let a = Alloc {
        regions: vec![Region {
            reg: super::super::bir::VReg(0),
            home: Reg::Bx,
            reloads: vec![SplitReload::BeforePos(12)],
            ranges: vec![(12, 14)],
        }],
        ..Alloc::default()
    };
    assert!(a.pos_reload_writes(12, 12, "%rbx"));
    assert!(a.pos_reload_writes(11, 13, "%rbx"));
    assert!(!a.pos_reload_writes(13, 14, "%rbx"));
    assert!(!a.pos_reload_writes(12, 12, "%r12"));
}

#[test]
fn m58_use_def_slots_2x_separates_dying_operand_from_def() {
    let ir = r#"
define i64 @chain(i64 %x, i64 %keep) {
entry:
  %a = add i64 %x, 1
  %b = add i64 %a, %keep
  %c = add i64 %b, %keep
  ret i64 %c
}
"#;
    let f = func(ir);
    let n = f.vreg_types.len();
    let live1 = super::coalesce::live_for_coalesce(&f, n);
    let live2 = super::coalesce::live_for_coalesce_2x(&f, n);
    let overlaps = |a: &[(u32, u32)], b: &[(u32, u32)]| -> bool {
        a.iter()
            .any(|&(al, ah)| b.iter().any(|&(bl, bh)| al <= bh && bl <= ah))
    };
    // %x=0, %keep=1, %a=2, %b=3, %c=4.
    assert!(
        overlaps(live1[2].runs(), live1[3].runs()),
        "1x liveness should overlap dying %a and def %b"
    );
    assert!(
        !overlaps(live2[2].runs(), live2[3].runs()),
        "2x liveness must separate dying %a (read) from def %b (write)"
    );
    assert!(
        overlaps(live2[1].runs(), live2[2].runs()) && overlaps(live2[1].runs(), live2[3].runs()),
        "live-through %keep must still interfere with both %a and %b in 2x liveness"
    );
}

#[test]
fn m58_use_def_slots_o2_reuses_dying_register_on_ptroff_cast_chain() {
    let ir = r#"
define i64 @reuse(ptr %p) {
entry:
  %q = getelementptr i8, ptr %p, i64 8
  %v = load i32, ptr %q, align 4
  %e = zext i32 %v to i64
  %r = add i64 %e, 3
  ret i64 %r
}
"#;
    let f = func(ir);
    let tls = std::collections::HashSet::new();
    let nr = std::collections::HashSet::new();
    let est = super::super::blockorder::Estimate::new(
        &f,
        &nr,
        super::super::blockorder::Knobs::from_env(),
    );
    let a = super::o2::allocate_with(
        &f,
        &tls,
        false,
        Some(&est),
        false,
        false,
        false,
        false,
        false,
        true,
    );
    assert!(
        a.home[2].is_some() && a.home[3].is_some(),
        "homes: {:?}",
        a.home
    );
    assert_eq!(
        a.home[2], a.home[3],
        "expected dying %v and zext %e to share a register under use_def_slots_o2: {:?}",
        a.home
    );
}
