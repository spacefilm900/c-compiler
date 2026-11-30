//! Unit tests for milestone M1 code generation and its driver options.
//! The programs that are assembled and run are in
//! `tests/backend_programs.rs`.

use super::compile;

const HEAD: &str = "target datalayout = \"e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128\"\ntarget triple = \"x86_64-pc-linux-gnu\"\n";

fn asm(body: &str) -> String {
    compile(&format!("{HEAD}{body}")).unwrap_or_else(|e| panic!("{e}"))
}

fn error(body: &str) -> String {
    compile(&format!("{HEAD}{body}")).expect_err("should be rejected")
}

#[test]
fn a_function_has_its_directives_frame_and_return() {
    let text = asm("define i32 @main() {\nentry:\n  ret i32 42\n}\n");
    for want in [
        "\t.globl\tmain\n",
        "\t.p2align\t4\n",
        "\t.type\tmain, @function\nmain:\n",
        "\tpushq %rbp\n\tmovq %rsp, %rbp\n",
        "\tmovq $42, %rax\n\tleave\n\tret\n",
        "\t.size\tmain, .-main\n",
        ".section\t.note.GNU-stack,\"\",@progbits",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn frames_are_16_byte_multiples_and_allocas_aligned() {
    let text = asm(
        "define i32 @f(i32 %a) {\nentry:\n  %p = alloca [3 x i8], align 1\n  %q = alloca i64, align 8\n  \
         %r = alloca [2 x i64], align 16\n  ret i32 %a\n}\n",
    );
    // Slots: a, p, q, r (8 bytes each) = 32, then 3 bytes, 8 aligned to
    // 8 (at 48), 16 aligned to 16 (at 64).
    assert!(text.contains("subq $64, %rsp"), "{text}");
    assert!(text.contains("leaq -64(%rbp), %rax"), "{text}");
    assert!(text.contains("movl %edi, -8(%rbp)"), "{text}");
}

#[test]
fn internal_and_external_symbols() {
    let text = asm(
        "declare i32 @ext(i32)\n\
         define internal i32 @g(i32 %x) {\nentry:\n  ret i32 %x\n}\n\
         define ptr @h() {\nentry:\n  %a = call i32 @g(i32 1)\n  %b = call i32 @ext(i32 %a)\n  ret ptr @ext\n}\n",
    );
    assert!(!text.contains(".globl\tg\n"), "{text}");
    assert!(text.contains("\tcall g\n"), "{text}");
    assert!(text.contains("\tcall ext@PLT\n"), "{text}");
    assert!(text.contains("movq ext@GOTPCREL(%rip), %rax"), "{text}");
}

#[test]
fn variadic_calls_set_al_and_extensions_are_explicit() {
    let text = asm(
        "declare i32 @printf(ptr, ...)\ndeclare void @take(i8 signext, i16 zeroext)\n\
         define void @f(ptr %p, i8 %c) {\nentry:\n  %r = call i32 (ptr, ...) @printf(ptr %p, i32 1)\n  \
         call void @take(i8 signext %c, i16 zeroext 7)\n  ret void\n}\n",
    );
    assert!(
        text.contains("\txorl %eax, %eax\n\tcall printf@PLT"),
        "{text}"
    );
    assert!(text.contains("movsbl %dil, %edi"), "{text}");
    assert!(text.contains("movzwl %si, %esi"), "{text}");
}

#[test]
fn division_widens_bytes_and_picks_the_remainder() {
    let text = asm(
        "define i8 @f(i8 %a, i8 %b) {\nentry:\n  %r = srem i8 %a, %b\n  ret i8 %r\n}\n\
         define i64 @g(i64 %a, i64 %b) {\nentry:\n  %r = udiv i64 %a, %b\n  ret i64 %r\n}\n",
    );
    assert!(
        text.contains("movsbl %al, %eax\n\tmovsbl %cl, %ecx\n\tcltd\n\tidivl %ecx\n\tmovb %dl,"),
        "{text}"
    );
    assert!(
        text.contains("xorl %edx, %edx\n\tdivq %rcx\n\tmovq %rax,"),
        "{text}"
    );
}

#[test]
fn wide_constants_use_movabs() {
    let text = asm("define i64 @f() {\nentry:\n  ret i64 81985529216486895\n}\n");
    assert!(text.contains("movabsq $81985529216486895, %rax"), "{text}");
    let text = asm("define i32 @f() {\nentry:\n  ret i32 -1\n}\n");
    assert!(text.contains("movq $-1, %rax"), "{text}");
}

#[test]
fn unsupported_constructs_name_their_milestone() {
    for (body, want) in [
        ("@g = thread_local global i32 1, align 4\n", "thread-local variables (@g) are not supported yet (milestone M5)"),
        ("@g = global i32 1, section \"s\", align 4\n", "globals in a named section (@g) are not supported yet (milestone M5)"),
        ("@g = global i32 ptrtoint (ptr @g to i32), align 4\n", "an address stored in 4 bytes is not supported yet (milestone M5)"),
        ("define double @f(double %x) {\nentry:\n  ret double %x\n}\n", "floating point is not supported yet (milestone M4)"),
        ("define i128 @f(i128 %x) {\nentry:\n  ret i128 %x\n}\n", "128-bit integers are not supported yet"),
        ("define i32 @f(i32 %a, ...) {\nentry:\n  ret i32 %a\n}\n", "variadic function definitions"),
        ("define void @f(i32 %a, i32 %b, i32 %c, i32 %d, i32 %e, i32 %f, i32 %g) {\nentry:\n  ret void\n}\n", "more than six parameters"),
        ("define void @f() {\nentry:\n  call void asm sideeffect \"nop\", \"~{memory}\"()\n  ret void\n}\n", "inline asm"),
        ("define void @f(i64 %n) {\nentry:\n  %p = alloca i8, i64 %n, align 1\n  ret void\n}\n", "dynamic alloca"),
        ("define void @f() {\nentry:\n  fence seq_cst\n  ret void\n}\n", "atomic operations"),
    ] {
        let err = error(body);
        assert!(err.contains(want), "{err}");
    }
    let err = error("define void @f() {\nentry:\n  fence seq_cst\n  ret void\n}\n");
    assert!(err.starts_with("@f: "), "{err}");
}

#[test]
fn review_fixes_for_i1_intrinsics_and_symbols() {
    // An i1 parameter is masked before it is stored; a signed i1
    // comparison sees 0 and -1.
    let text =
        asm("define i1 @f(i1 %a, i1 %b) {\nentry:\n  %c = icmp slt i1 %a, %b\n  ret i1 %c\n}\n");
    assert!(text.contains("andb $1, %dil\n\tmovb %dil,"), "{text}");
    assert!(
        text.contains("negb %al\n\tnegb %cl\n\tcmpb %cl, %al\n\tsetl %al"),
        "{text}"
    );
    // An i32 length is zero-extended to size_t.
    let text = asm("declare void @llvm.memcpy.p0.p0.i32(ptr, ptr, i32, i1)\n\
         define void @f(ptr %d, ptr %s, i32 %n) {\nentry:\n  \
         call void @llvm.memcpy.p0.p0.i32(ptr %d, ptr %s, i32 %n, i1 false)\n  ret void\n}\n");
    assert!(
        text.contains("movl %edx, %edx\n\tcall memcpy@PLT"),
        "{text}"
    );
    // An external definition may be preempted: called through the PLT.
    let text = asm("define i32 @g() {\nentry:\n  ret i32 1\n}\n\
         define i32 @h() {\nentry:\n  %r = call i32 @g()\n  ret i32 %r\n}\n");
    assert!(text.contains("call g@PLT"), "{text}");
    for (body, want) in [
        (
            "declare void @llvm.memset.p0.i64(ptr, i8, i64, i1)\n\
             define void @f(ptr %p) {\nentry:\n  call void @llvm.memset.p0.i64(ptr %p, i8 0, i64 4, i1 true)\n  ret void\n}\n",
            "a volatile llvm.memset.p0.i64",
        ),
        (
            "declare void @llvm.memcpy.inline.p0.p0.i64(ptr, ptr, i64, i1)\n\
             define void @f(ptr %p) {\nentry:\n  call void @llvm.memcpy.inline.p0.p0.i64(ptr %p, ptr %p, i64 4, i1 false)\n  ret void\n}\n",
            "the intrinsic llvm.memcpy.inline.p0.p0.i64 is not supported yet",
        ),
        (
            "define void @f() {\nentry:\n  br label %l\nl:\n  %p = alloca i8, align 1\n  br label %l\n}\n",
            "an alloca outside the entry block",
        ),
        (
            "define void @f() {\nentry:\n  %p = alloca [2147483632 x i8], align 1\n  ret void\n}\n",
            "a stack frame of 2 GiB or more",
        ),
        (
            "define void @.LBB0_0() {\nentry:\n  ret void\n}\n",
            "the symbol name '.LBB0_0' is not supported yet",
        ),
    ] {
        let err = error(body);
        assert!(err.contains(want), "{err}");
    }
}

#[test]
fn globals_go_to_their_sections_with_relocations() {
    let text = asm(
        "@.str = private unnamed_addr constant [3 x i8] c\"hi\\00\", align 1\n\
         @rodata = constant [2 x i32] [i32 1, i32 2], align 4\n\
         @relro = constant ptr getelementptr (i8, ptr @.str, i64 1), align 8\n\
         @data = global [2 x ptr] [ptr @ext, ptr getelementptr (i8, ptr @rodata, i64 -4)], align 16\n\
         @zero = internal global [100 x i64] zeroinitializer, align 16\n\
         @mostly = weak global [40 x i8] c\"\\01\\02\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\03\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\", align 1\n\
         @ext = external global i32\n\
         @wk = extern_weak global i32\n\
         define ptr @f() {\nentry:\n  %a = load i64, ptr @zero, align 8\n  ret ptr @.str\n}\n",
    );
    for want in [
        "\t.section\t.rodata\n\t.type\t.str, @object\n\t.size\t.str, 3\n.str:\n\t.byte\t104,105,0\n",
        "\t.section\t.rodata\n\t.globl\trodata\n\t.p2align\t2\n",
        "\t.section\t.data.rel.ro,\"aw\",@progbits\n\t.globl\trelro\n\t.p2align\t3\n\t.type\trelro, @object\n\t.size\trelro, 8\nrelro:\n\t.quad\t.str+1\n",
        "\t.data\n\t.globl\tdata\n\t.p2align\t4\n\t.type\tdata, @object\n\t.size\tdata, 16\ndata:\n\t.quad\text\n\t.quad\trodata-4\n",
        "\t.bss\n\t.p2align\t4\n\t.type\tzero, @object\n\t.size\tzero, 800\nzero:\n\t.zero\t800\n",
        "\t.weak\tmostly\n",
        "mostly:\n\t.byte\t1,2\n\t.zero\t18\n\t.byte\t3\n\t.zero\t19\n",
        "\t.weak\twk\n",
        // Internal and private data is addressed directly; external data
        // through the GOT.
        "leaq zero(%rip), %rcx",
        "leaq .str(%rip), %rax",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
    assert!(!text.contains(".globl\tzero"), "{text}");
    assert!(!text.contains(".globl\t.str"), "{text}");
    let text = asm("@ext = external global i32\ndefine ptr @f() {\nentry:\n  ret ptr @ext\n}\n");
    assert!(text.contains("movq ext@GOTPCREL(%rip), %rax"), "{text}");
}

#[test]
fn unusual_symbol_names_are_quoted() {
    let text = asm("@\"compte_\\C3\\A9tranger\" = global i32 1, align 4\n\
         define ptr @f() {\nentry:\n  ret ptr @\"compte_\\C3\\A9tranger\"\n}\n");
    assert!(
        text.contains("\t.globl\t\"compte_\u{e9}tranger\"\n"),
        "{text}"
    );
    assert!(
        text.contains("movq \"compte_\u{e9}tranger\"@GOTPCREL(%rip), %rax"),
        "{text}"
    );
    let err = error("@\"a\\22b\" = global i32 1, align 4\n");
    assert!(err.contains("is not supported yet"), "{err}");
}

mod driver {
    use crate::driver::parse_args;

    fn err(args: &[&str]) -> String {
        let mut argv = vec!["hcc".to_string()];
        argv.extend(args.iter().map(|a| a.to_string()));
        match parse_args(&argv) {
            Ok(_) => panic!("{args:?} should be rejected"),
            Err(e) => e,
        }
    }

    fn ok(args: &[&str]) {
        let mut argv = vec!["hcc".to_string()];
        argv.extend(args.iter().map(|a| a.to_string()));
        parse_args(&argv).unwrap_or_else(|e| panic!("{args:?}: {e}"));
    }

    #[test]
    fn own_backend_options() {
        ok(&["--backend=own", "-S", "a.c", "-o", "a.s"]);
        ok(&["--backend=own", "-c", "a.c", "-o", "a.o"]);
        ok(&[
            "--backend=own",
            "--link",
            "a.c",
            "b.s",
            "c.o",
            "-lm",
            "-o",
            "prog",
        ]);
        ok(&["--backend=own", "--dump-ir", "a.c"]);
        assert!(err(&["-S", "a.c", "-o", "a.s"]).contains("need --backend=own"));
        assert!(err(&["--backend=own", "a.c", "-o", "a.s"]).contains("needs -S"));
        assert!(
            err(&["--backend=own", "-S", "-c", "a.c", "-o", "a"]).contains("cannot be combined")
        );
        assert!(err(&["--backend=own", "--link", "-S", "a.c", "-o", "a"])
            .contains("cannot be combined"));
        assert!(err(&["--backend=own", "-c", "a.c", "-o", "-"]).contains("standard output"));
        assert!(
            err(&["--backend=own", "--roundtrip-ir", "-S", "a.c", "-o", "a"])
                .contains("--roundtrip-ir")
        );
        assert!(err(&[
            "--backend=own",
            "-S",
            "--target=aarch64-linux-gnu",
            "a.c",
            "-o",
            "a"
        ])
        .contains("only the x86_64-linux-gnu target"));
        assert!(
            err(&["--backend=own", "-c", "--dump-ir", "a.c", "-o", "a.o"])
                .contains("-E or a --dump")
        );
        assert!(err(&["--backend=own", "-S", "-E", "a.c"]).contains("-E or a --dump"));
        assert!(err(&["--backend=fast", "a.c"]).contains("unknown back end"));
    }
}
