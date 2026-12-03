//! Unit tests for liveness and linear scan.

use super::super::bir::*;
use super::super::isel::Reg;
use super::super::reader::read_module;
use super::linear::scan;
use super::liveness::{intervals, Interval};
use super::{allocate, POOL};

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
    // Positions: param 0; entry top 1, bottom 2; head top 3, icmp 4,
    // bottom 5; body top 6, add 7, bottom 8; done top 9, bottom 10.
    // The reader numbers registers as it first meets them: %n, then %j
    // (named by the phi), %i, %c.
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
    // %i and %j overlap at the end of %body (the edge copy), so they
    // have different registers.
    assert_ne!(a.home[1], a.home[2]);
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
