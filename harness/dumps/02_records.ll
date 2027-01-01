source_filename = "02_records.c"
target datalayout = "e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128"
target triple = "x86_64-pc-linux-gnu"

%struct.point = type { i8, i32, i32 }
%struct.flags = type { [ 1 x i32 ] }
%union.word = type { [ 1 x i32 ] }
@.str = private unnamed_addr constant [6 x i8] c"point\00", align 1
@origin = global %struct.point { i8 111, i32 0, i32 0 }, align 4
@where = global ptr @origin, align 8
@table = global [4 x i32] [i32 1, i32 2, i32 0, i32 4], align 16
@third = global ptr getelementptr (i8, ptr @table, i64 8), align 8
@name = global ptr @.str, align 8

define i32 @area(ptr %p0, i32 %p1) {
entry:
  %v1 = alloca ptr, align 8
  %v2 = alloca %struct.flags, align 4
  %v3 = alloca %union.word, align 4
  store ptr %p0, ptr %v1, align 8
  store i32 %p1, ptr %v2, align 4
  store i32 0, ptr %v3, align 4
  %t1 = getelementptr inbounds i8, ptr %v3, i64 1
  %t2 = getelementptr inbounds i8, ptr %v2, i64 1
  %t3 = load i8, ptr %t2, align 1
  store i8 %t3, ptr %t1, align 1
  %t4 = load i32, ptr %v2, align 4
  %t5 = lshr i32 %t4, 1
  %t6 = and i32 %t5, 7
  %t7 = add i32 %t6, 2
  %t8 = load i32, ptr %v2, align 4
  %t9 = and i32 %t7, 7
  %t10 = shl i32 %t9, 1
  %t11 = and i32 %t8, 4294967281
  %t12 = or i32 %t11, %t10
  store i32 %t12, ptr %v2, align 4
  %t13 = load ptr, ptr %v1, align 8
  %t14 = getelementptr inbounds %struct.point, ptr %t13, i32 0, i32 1
  %t15 = load i32, ptr %t14, align 4
  %t16 = load ptr, ptr %v1, align 8
  %t17 = getelementptr inbounds %struct.point, ptr %t16, i32 0, i32 2
  %t18 = load i32, ptr %t17, align 4
  %t19 = mul i32 %t15, %t18
  %t20 = load i32, ptr %v2, align 4
  %t21 = lshr i32 %t20, 1
  %t22 = and i32 %t21, 7
  %t23 = add i32 %t19, %t22
  %t24 = load i32, ptr %v2, align 4
  %t25 = lshr i32 %t24, 4
  %t26 = and i32 %t25, 15
  %t27 = shl i32 %t26, 28
  %t28 = ashr i32 %t27, 28
  %t29 = add i32 %t23, %t28
  %t30 = load i32, ptr %v3, align 4
  %t31 = add i32 %t29, %t30
  ret i32 %t31
}

define i32 @main() {
entry:
  %v1 = alloca %struct.flags, align 4
  %v2 = alloca %struct.point, align 4
  store %struct.flags zeroinitializer, ptr %v1, align 4
  %t1 = load i32, ptr %v1, align 4
  %t2 = and i32 %t1, 4294967294
  %t3 = or i32 %t2, 1
  store i32 %t3, ptr %v1, align 4
  %t4 = load i32, ptr %v1, align 4
  %t5 = and i32 %t4, 4294967281
  %t6 = or i32 %t5, 4
  store i32 %t6, ptr %v1, align 4
  %t7 = load i32, ptr %v1, align 4
  %t8 = and i32 %t7, 4294967055
  %t9 = or i32 %t8, 208
  store i32 %t9, ptr %v1, align 4
  %t10 = getelementptr inbounds i8, ptr %v1, i64 1
  store i8 4, ptr %t10, align 1
  store %struct.point zeroinitializer, ptr %v2, align 4
  %t11 = getelementptr inbounds i8, ptr %v2, i64 4
  store i32 3, ptr %t11, align 4
  %t12 = getelementptr inbounds i8, ptr %v2, i64 8
  store i32 5, ptr %t12, align 4
  %t13 = load i32, ptr %v1, align 4
  %t14 = call i32 @area(ptr %v2, i32 %t13)
  %t15 = sub i32 %t14, 1043
  %t16 = getelementptr inbounds i32, ptr @table, i64 3
  %t17 = load i32, ptr %t16, align 4
  %t18 = add i32 %t15, %t17
  %t19 = load ptr, ptr @third, align 8
  %t20 = load i32, ptr %t19, align 4
  %t21 = sub i32 %t18, %t20
  %t22 = load ptr, ptr @where, align 8
  %t23 = icmp eq ptr %t22, @origin
  %t24 = zext i1 %t23 to i32
  %t25 = sub i32 %t21, %t24
  %t26 = load ptr, ptr @name, align 8
  %t27 = getelementptr inbounds i8, ptr %t26, i64 0
  %t28 = load i8, ptr %t27, align 1
  %t29 = sext i8 %t28 to i32
  %t30 = sub i32 %t29, 112
  %t31 = sub i32 %t25, %t30
  ret i32 %t31
}

!llvm.module.flags = !{!0}
!0 = !{i32 8, !"PIC Level", i32 2}
