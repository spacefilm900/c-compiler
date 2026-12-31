//! Expressions (C11 6.5): precedence climbing, unary and postfix operators,
//! initializers, `_Generic`, builtins folded at parse time and primary
//! expressions.

use super::*;

impl Parser<'_> {
    /// Comma operator. Argument lists and declarators call
    /// [`Self::parse_assignment`] instead, so those commas stay separators.
    pub(super) fn parse_expression(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_assignment()?;
        while self.current().kind == TokenKind::Comma {
            let op = self.advance();
            let right = self.parse_assignment()?;
            left = self.mark_expr(
                Expr::comma(left, right, op.line, op.column),
                self.token_is_system(&op),
            );
        }
        Ok(left)
    }

    pub(super) fn parse_assignment(&mut self) -> Result<Expr, Diagnostic> {
        let left = self.parse_conditional()?;
        let Some(kind) = assign_kind(self.current().kind) else {
            return Ok(left);
        };
        // The assignment is judged by where its operator was written, not by
        // the left operand, which may come from a header macro.
        let op = self.advance();
        let line = left.line();
        let column = left.column();
        let value = self.parse_assignment()?;
        let system = self.token_is_system(&op);
        Ok(match kind {
            AssignKind::Plain => self.mark_expr(Expr::assign(left, value, line, column), system),
            AssignKind::Compound(binop) => {
                self.mark_expr(Expr::compound(binop, left, value, line, column), system)
            }
        })
    }

    /// `?:` is right associative. The middle operand is a full expression,
    /// so it may contain a comma; the third operand may not.
    pub(super) fn parse_conditional(&mut self) -> Result<Expr, Diagnostic> {
        let cond = self.parse_logical_or()?;
        if self.current().kind != TokenKind::Question {
            return Ok(cond);
        }
        // The conditional is judged by where its `?` was written.
        let question = self.advance();
        let line = cond.line();
        let column = cond.column();
        if self.current().kind == TokenKind::Colon {
            // `x ?: y` (GCC manual, "Conditionals with Omitted Operands"):
            // `x` is evaluated once and is the value when it is nonzero.
            let colon = self.advance();
            if !self.gnu_at_token(&colon) {
                return Err(self.error_at(
                    colon.line,
                    colon.column,
                    "a conditional with an omitted middle operand is a GNU extension; use -std=gnu11",
                ));
            }
            let else_expr = self.parse_conditional()?;
            let system = self.token_is_system(&colon);
            return Ok(Expr::CondShort {
                cond: Box::new(cond),
                else_expr: Box::new(else_expr),
                line,
                column,
                ty: None,
                in_system_header: system,
            });
        }
        let then_expr = self.parse_expression()?;
        self.expect_skip(TokenKind::Colon, "':'")?;
        let else_expr = self.parse_conditional()?;
        {
            let system = self.token_is_system(&question);
            Ok(self.mark_expr(Expr::cond(cond, then_expr, else_expr, line, column), system))
        }
    }

    pub(super) fn parse_logical_or(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_logical_and()?;
        while self.current().kind == TokenKind::OrOr {
            let op = self.advance();
            let right = self.parse_logical_and()?;
            left = self.mark_expr(
                Expr::bin(BinOp::Or, left, right, op.line, op.column),
                self.token_is_system(&op),
            );
        }
        Ok(left)
    }

    pub(super) fn parse_logical_and(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_bit_or()?;
        while self.current().kind == TokenKind::AndAnd {
            let op = self.advance();
            let right = self.parse_bit_or()?;
            left = self.mark_expr(
                Expr::bin(BinOp::And, left, right, op.line, op.column),
                self.token_is_system(&op),
            );
        }
        Ok(left)
    }

    pub(super) fn parse_bit_or(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_bit_xor()?;
        while self.current().kind == TokenKind::Pipe {
            let op = self.advance();
            let right = self.parse_bit_xor()?;
            left = self.mark_expr(
                Expr::bin(BinOp::BitOr, left, right, op.line, op.column),
                self.token_is_system(&op),
            );
        }
        Ok(left)
    }

    pub(super) fn parse_bit_xor(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_bit_and()?;
        while self.current().kind == TokenKind::Caret {
            let op = self.advance();
            let right = self.parse_bit_and()?;
            left = self.mark_expr(
                Expr::bin(BinOp::BitXor, left, right, op.line, op.column),
                self.token_is_system(&op),
            );
        }
        Ok(left)
    }

    pub(super) fn parse_bit_and(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_equality()?;
        while self.current().kind == TokenKind::Amp {
            let op = self.advance();
            let right = self.parse_equality()?;
            left = self.mark_expr(
                Expr::bin(BinOp::BitAnd, left, right, op.line, op.column),
                self.token_is_system(&op),
            );
        }
        Ok(left)
    }

    pub(super) fn parse_equality(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_relational()?;
        while matches!(self.current().kind, TokenKind::Eq | TokenKind::Ne) {
            let op = self.advance();
            let kind = if op.kind == TokenKind::Eq {
                BinOp::Eq
            } else {
                BinOp::Ne
            };
            let right = self.parse_relational()?;
            left = self.mark_expr(
                Expr::bin(kind, left, right, op.line, op.column),
                self.token_is_system(&op),
            );
        }
        Ok(left)
    }

    pub(super) fn parse_relational(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_shift()?;
        while matches!(
            self.current().kind,
            TokenKind::Lt | TokenKind::Gt | TokenKind::Le | TokenKind::Ge
        ) {
            let op = self.advance();
            let kind = match op.kind {
                TokenKind::Lt => BinOp::Lt,
                TokenKind::Gt => BinOp::Gt,
                TokenKind::Le => BinOp::Le,
                _ => BinOp::Ge,
            };
            let right = self.parse_shift()?;
            left = self.mark_expr(
                Expr::bin(kind, left, right, op.line, op.column),
                self.token_is_system(&op),
            );
        }
        Ok(left)
    }

    pub(super) fn parse_shift(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_additive()?;
        while matches!(self.current().kind, TokenKind::Shl | TokenKind::Shr) {
            let op = self.advance();
            let kind = if op.kind == TokenKind::Shl {
                BinOp::Shl
            } else {
                BinOp::Shr
            };
            let right = self.parse_additive()?;
            left = self.mark_expr(
                Expr::bin(kind, left, right, op.line, op.column),
                self.token_is_system(&op),
            );
        }
        Ok(left)
    }

    pub(super) fn parse_additive(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_multiplicative()?;
        while matches!(self.current().kind, TokenKind::Plus | TokenKind::Minus) {
            let op = self.advance();
            let kind = if op.kind == TokenKind::Plus {
                BinOp::Add
            } else {
                BinOp::Sub
            };
            let right = self.parse_multiplicative()?;
            left = self.mark_expr(
                Expr::bin(kind, left, right, op.line, op.column),
                self.token_is_system(&op),
            );
        }
        Ok(left)
    }

    pub(super) fn parse_multiplicative(&mut self) -> Result<Expr, Diagnostic> {
        let mut left = self.parse_unary()?;
        while matches!(
            self.current().kind,
            TokenKind::Star | TokenKind::Slash | TokenKind::Percent
        ) {
            let op = self.advance();
            let kind = match op.kind {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                _ => BinOp::Mod,
            };
            let right = self.parse_unary()?;
            left = self.mark_expr(
                Expr::bin(kind, left, right, op.line, op.column),
                self.token_is_system(&op),
            );
        }
        Ok(left)
    }

    pub(super) fn parse_unary(&mut self) -> Result<Expr, Diagnostic> {
        if self.spec_word(&["__extension__"]) {
            self.bump();
            return self.parse_unary();
        }
        let token = self.current().clone();
        match token.kind {
            TokenKind::LParen if self.lookahead_is_type() => self.parse_cast(),
            TokenKind::Plus | TokenKind::Minus | TokenKind::Bang | TokenKind::Tilde => {
                self.bump();
                let op = match token.kind {
                    TokenKind::Plus => UnaryOp::Plus,
                    TokenKind::Minus => UnaryOp::Minus,
                    TokenKind::Bang => UnaryOp::Not,
                    _ => UnaryOp::BitNot,
                };
                let expr = self.parse_unary()?;
                Ok(self.mark_expr(
                    Expr::unary(op, expr, token.line, token.column),
                    self.token_is_system(&token),
                ))
            }
            TokenKind::PlusPlus | TokenKind::MinusMinus => {
                self.bump();
                let op = if token.kind == TokenKind::PlusPlus {
                    IncOp::PreInc
                } else {
                    IncOp::PreDec
                };
                let expr = self.parse_unary()?;
                Ok(self.mark_expr(
                    Expr::incdec(op, expr, token.line, token.column),
                    self.token_is_system(&token),
                ))
            }
            TokenKind::KwSizeof => self.parse_sizeof(token.line, token.column),
            TokenKind::KwAlignof => self.parse_alignof(token.line, token.column),
            TokenKind::Amp => {
                self.bump();
                let mut expr = self.parse_unary()?;
                if let Some(name) = self.register_operand(&expr) {
                    return Err(self.error_at(
                        token.line,
                        token.column,
                        format!("address of register variable '{name}' requested"),
                    ));
                }
                self.mark_generic_register(&mut expr, token.line, token.column);
                Ok(self.mark_expr(
                    Expr::unary(UnaryOp::Addr, expr, token.line, token.column),
                    self.token_is_system(&token),
                ))
            }
            TokenKind::Star => {
                self.bump();
                let expr = self.parse_unary()?;
                Ok(self.mark_expr(
                    Expr::unary(UnaryOp::Deref, expr, token.line, token.column),
                    self.token_is_system(&token),
                ))
            }
            // `&&label` (GCC manual, "Labels as Values"). As a unary
            // operator `&&` is not C11, so strict mode rejects it.
            TokenKind::AndAnd if self.lookahead() == TokenKind::Ident => {
                if !self.gnu_at_token(&token) {
                    return Err(self.error_at(
                        token.line,
                        token.column,
                        "label addresses ('&&label') are a GNU extension; use -std=gnu11",
                    ));
                }
                self.bump();
                let name = self.advance();
                Ok(Expr::LabelAddr {
                    name: name.spelling.to_string(),
                    func: None,
                    line: token.line,
                    column: token.column,
                    ty: None,
                    in_system_header: self.token_is_system(&token),
                })
            }
            _ => self.parse_postfix(),
        }
    }

    /// `=` initializer: an assignment expression, or a brace list. A trailing
    /// comma is allowed. An empty list is not (C11). Designators (`.name` and
    /// `[index]`) are only valid inside a brace list.
    pub(super) fn parse_initializer(&mut self) -> Result<Init, Diagnostic> {
        if self.current().kind != TokenKind::LBrace {
            return Ok(Init::Expr(self.parse_assignment()?));
        }
        let brace = self.advance();
        if self.current().kind == TokenKind::RBrace {
            if self.gnu_at_token(&brace) {
                // GNU C: `{}` zero-initializes the object, which `{ 0 }`
                // does for every type that has an initializer.
                let close = self.advance();
                return Ok(Init::List {
                    items: vec![Init::Expr(self.mark_expr(
                        Expr::int(0, TypeName::Int, close.line, close.column),
                        self.token_is_system(&close),
                    ))],
                    line: brace.line,
                    column: brace.column,
                });
            }
            return Err(self.error("empty initializer list"));
        }
        let mut items = Vec::new();
        loop {
            items.extend(self.parse_init_items()?);
            if self.match_kind(TokenKind::Comma) {
                if self.current().kind == TokenKind::RBrace {
                    break;
                }
                continue;
            }
            break;
        }
        self.expect_skip(TokenKind::RBrace, "'}'")?;
        Ok(Init::List {
            items,
            line: brace.line,
            column: brace.column,
        })
    }

    /// One item of a brace list. A GNU range designator `[first ... last]`
    /// (GCC manual, "Designated Inits") stands for one designated item per
    /// index, so it comes back as that many items.
    pub(super) fn parse_init_items(&mut self) -> Result<Vec<Init>, Diagnostic> {
        if !matches!(self.current().kind, TokenKind::Dot | TokenKind::LBrack) {
            return Ok(vec![self.parse_initializer()?]);
        }
        let line = self.current().line;
        let column = self.current().column;
        let mut parts = Vec::new();
        while matches!(self.current().kind, TokenKind::Dot | TokenKind::LBrack) {
            parts.push(self.parse_designator()?);
        }
        self.expect_skip(TokenKind::Assign, "'='")?;
        let init = self.parse_initializer()?;
        let ranged = parts
            .iter()
            .any(|part| matches!(part, DesignatorPart::Range { .. }));
        if ranged && !init_repeatable(&init) {
            return Err(self.error_at(
                line,
                column,
                "a range designator's value must have no side effects",
            ));
        }
        let mut chains: Vec<Vec<Designator>> = vec![Vec::new()];
        for part in parts {
            match part {
                DesignatorPart::One(designator) => {
                    chains
                        .iter_mut()
                        .for_each(|chain| chain.push(designator.clone()));
                }
                DesignatorPart::Range {
                    first,
                    last,
                    ty,
                    line,
                    column,
                } => {
                    let count = (last - first + 1) as usize;
                    if chains.len().saturating_mul(count) > RANGE_DESIGNATOR_LIMIT {
                        return Err(self.error_at(line, column, "range designator is too large"));
                    }
                    chains = chains
                        .into_iter()
                        .flat_map(|chain| {
                            (first..=last).map(move |index| {
                                let mut chain = chain.clone();
                                chain.push(Designator::Index {
                                    expr: Expr::int(index, ty, line, column),
                                    line,
                                    column,
                                });
                                chain
                            })
                        })
                        .collect();
                }
            }
        }
        // Each chain gets its own copy of the value, so a nested range
        // (`[0 ... n] = { [0 ... m] = 1 }`) multiplies: the budget covers
        // the whole expanded tree, not one level.
        if ranged && chains.len().saturating_mul(init_weight(&init)) > RANGE_DESIGNATOR_LIMIT {
            return Err(self.error_at(line, column, "range designator is too large"));
        }
        Ok(chains
            .into_iter()
            .map(|designators| Init::Designated {
                designators,
                init: Box::new(init.clone()),
                line,
                column,
                ranged,
            })
            .collect())
    }

    pub(super) fn parse_designator(&mut self) -> Result<DesignatorPart, Diagnostic> {
        if self.match_kind(TokenKind::Dot) {
            if self.current().kind != TokenKind::Ident {
                return Err(self.error("expected a member name"));
            }
            let name = self.advance();
            return Ok(DesignatorPart::One(Designator::Field {
                name: name.spelling.to_string(),
                line: name.line,
                column: name.column,
            }));
        }
        let bracket = self.advance();
        let expr = self.parse_conditional()?;
        if self.current().kind == TokenKind::Ellipsis && self.gnu_here() {
            self.bump();
            let last = self.parse_conditional()?;
            self.expect_skip(TokenKind::RBrack, "']'")?;
            let bound = |parser: &Self, expr: &Expr| {
                eval_ice(expr, parser.env())
                    .ok()
                    .and_then(|value| u64::try_from(value.bits).ok().map(|bits| (bits, value.ty)))
                    .filter(|(bits, ty)| {
                        let width = ty.width();
                        let negative = ty.is_signed()
                            && width > 0
                            && width <= 64
                            && (bits >> (width - 1)) & 1 == 1;
                        !negative && *bits <= i64::MAX as u64
                    })
            };
            let (Some((first, ty)), Some((last, _))) = (bound(self, &expr), bound(self, &last))
            else {
                return Err(self.error_at(
                    bracket.line,
                    bracket.column,
                    "range designator bounds must be nonnegative integer constant expressions",
                ));
            };
            if last < first {
                return Err(self.error_at(bracket.line, bracket.column, "empty range designator"));
            }
            return Ok(DesignatorPart::Range {
                first,
                last,
                // `long long`, not `long`: the bounds are checked against
                // 64 bits, and `long` is 32 bits on Windows.
                ty: if ty.is_signed() {
                    TypeName::LongLong
                } else {
                    TypeName::ULongLong
                },
                line: bracket.line,
                column: bracket.column,
            });
        }
        if self.current().kind == TokenKind::Ellipsis {
            return Err(self.error("range designators are a GNU extension (-std=gnu11)"));
        }
        self.expect_skip(TokenKind::RBrack, "']'")?;
        Ok(DesignatorPart::One(Designator::Index {
            expr,
            line: bracket.line,
            column: bracket.column,
        }))
    }

    /// `sizeof (type-name)` when the parenthesis starts a type. Otherwise
    /// `sizeof unary-expression`. The operand is not evaluated later.
    pub(super) fn parse_sizeof(&mut self, line: usize, column: usize) -> Result<Expr, Diagnostic> {
        self.bump();
        if self.current().kind == TokenKind::LParen && self.lookahead_is_type() {
            let lparen = self.advance();
            let ty = self.parse_type_name()?;
            self.expect_skip(TokenKind::RParen, "')'")?;
            if self.current().kind == TokenKind::LBrace {
                // `sizeof (T){...}` is `sizeof` of a compound literal.
                let literal = self.parse_compound_literal(ty, &lparen)?;
                let expr = self.parse_postfix_tail(literal)?;
                return Ok(self.mark_expr(
                    Expr::sizeof_expr(expr, line, column),
                    self.in_system_at(line, column),
                ));
            }
            return Ok(self.mark_expr(
                Expr::sizeof_type(ty, line, column),
                self.in_system_at(line, column),
            ));
        }
        let expr = self.parse_unary()?;
        Ok(self.mark_expr(
            Expr::sizeof_expr(expr, line, column),
            self.in_system_at(line, column),
        ))
    }

    /// `_Alignof ( type-name )` (C11 6.5.3.4) is an integer constant of type
    /// `size_t`. The type shall not be a function type or incomplete. For an
    /// array type the result is the element type's alignment, which is the
    /// alignment a member of that type gets (the ABI's 16-byte rule for
    /// large array objects is not a property of the type).
    pub(super) fn parse_alignof(&mut self, line: usize, column: usize) -> Result<Expr, Diagnostic> {
        let keyword = self.advance();
        if self.current().kind != TokenKind::LParen || !self.lookahead_is_type() {
            if keyword.spelling.starts_with("__") {
                // `__alignof__ expression` (GCC manual, "Determining the
                // Alignment of Functions, Types or Variables"): the
                // alignment of the expression's type.
                let expr = self.parse_unary()?;
                let ty = type_only(&expr, self.env()).map_err(|_| {
                    self.error_at(
                        expr.line(),
                        expr.column(),
                        "cannot determine the type of this '__alignof__' operand",
                    )
                })?;
                if !ty.is_complete() || ty.is_void() || ty.is_func() {
                    return Err(self.error_at(
                        line,
                        column,
                        "invalid application of '__alignof__' to an incomplete type",
                    ));
                }
                return Ok(self.mark_expr(
                    Expr::int(
                        u64::from(ty.member_align()),
                        TypeName::size_t(),
                        line,
                        column,
                    ),
                    self.in_system_at(line, column),
                ));
            }
            return Err(self.error("_Alignof requires a parenthesized type name"));
        }
        self.bump();
        let ty = self.parse_type_name()?;
        self.expect_skip(TokenKind::RParen, "')'")?;
        if ty.is_func() {
            return Err(self.error_at(
                line,
                column,
                "invalid application of '_Alignof' to a function type",
            ));
        }
        if !ty.is_complete() || ty.is_void() {
            return Err(self.error_at(
                line,
                column,
                "invalid application of '_Alignof' to an incomplete type",
            ));
        }
        self.check_vla_bound_types(&ty)?;
        Ok(self.mark_expr(
            Expr::int(
                u64::from(ty.member_align()),
                TypeName::size_t(),
                line,
                column,
            ),
            self.in_system_at(line, column),
        ))
    }

    pub(super) fn parse_cast(&mut self) -> Result<Expr, Diagnostic> {
        let lparen = self.advance();
        let ty = self.parse_type_name()?;
        self.expect_skip(TokenKind::RParen, "')'")?;
        if self.current().kind == TokenKind::LBrace {
            let literal = self.parse_compound_literal(ty, &lparen)?;
            return self.parse_postfix_tail(literal);
        }
        let expr = self.parse_unary()?;
        Ok(self.mark_expr(
            Expr::cast(ty, expr, lparen.line, lparen.column),
            self.token_is_system(&lparen),
        ))
    }

    /// `( type-name ) { initializer-list }` after the `)` (C11 6.5.2.5).
    /// The literal is an unnamed object of that type; an array of unknown
    /// size takes its length from the initializer.
    pub(super) fn parse_compound_literal(
        &mut self,
        ty: CType,
        lparen: &Token,
    ) -> Result<Expr, Diagnostic> {
        let (line, column) = (lparen.line, lparen.column);
        let system = self.token_is_system(lparen);
        if ty.is_vla() {
            return Err(self.error_at(
                line,
                column,
                "a variable length array cannot be a compound literal type",
            ));
        }
        let init = self.parse_initializer()?;
        Ok(Expr::CompoundLit {
            decl: Box::new(VarDecl {
                name: String::new(),
                ty,
                storage: Storage::None,
                init: Some(init),
                checked: None,
                line,
                column,
                slot: String::new(),
                align: None,
                alignas: None,
                thread_local: false,
                vla_from: None,
            }),
            line,
            column,
            ty: None,
            in_system_header: system,
        })
    }

    /// `_Generic ( assignment-expression , generic-assoc-list )`
    /// (C11 6.5.1.1). Each association is `type-name : expr` or
    /// `default : expr`.
    pub(super) fn parse_generic(&mut self) -> Result<Expr, Diagnostic> {
        let keyword = self.advance();
        self.expect_skip(TokenKind::LParen, "'('")?;
        let control = self.parse_assignment()?;
        self.expect_skip(TokenKind::Comma, "','")?;
        let mut assocs = Vec::new();
        loop {
            let token = self.current().clone();
            let ty = if self.match_kind(TokenKind::KwDefault) {
                None
            } else {
                Some(self.parse_type_name()?)
            };
            self.expect_skip(TokenKind::Colon, "':'")?;
            let expr = self.parse_assignment()?;
            assocs.push(GenericAssoc {
                ty,
                expr,
                line: token.line,
                column: token.column,
                addr_of_register: None,
            });
            if !self.match_kind(TokenKind::Comma) {
                break;
            }
        }
        self.expect_skip(TokenKind::RParen, "')'")?;
        Ok(Expr::Generic {
            control: Box::new(control),
            assocs,
            line: keyword.line,
            column: keyword.column,
            ty: None,
            in_system_header: self.token_is_system(&keyword),
        })
    }

    /// A type name is specifiers plus an optional abstract declarator.
    /// `int *`, `int (*)[3]`, and `int [3]` are accepted. A function type or a
    /// function pointer is rejected.
    pub(super) fn parse_type_name(&mut self) -> Result<CType, Diagnostic> {
        let specs = self.parse_specs(SpecPlace::TypeName)?;
        let base = specs.ty.clone();
        if !self.starts_raw_declarator() {
            self.reject_bad_atomic(&base, specs.line, specs.column)?;
            return Ok(base);
        }
        let raw = self.parse_raw_declarator(true)?;
        if let Some((_, line, column)) = decl_name(&raw) {
            return Err(self.error_at(line, column, "type name cannot declare an identifier"));
        }
        let (line, column) = decl_pos(&raw);
        let ty = layer_type(self.derive(base, &raw, line, column)?);
        self.reject_flexible_array(&ty, line, column)?;
        self.reject_bad_atomic(&ty, line, column)?;
        Ok(ty)
    }

    pub(super) fn lookahead_is_type(&self) -> bool {
        let Some(token) = self.tokens.get(self.index + 1) else {
            return false;
        };
        self.at_type_specifier(token)
            || matches!(
                token.kind,
                TokenKind::KwAtomic | TokenKind::KwConst | TokenKind::KwVolatile
            )
    }

    pub(super) fn parse_builtin_va_arg(
        &mut self,
        line: usize,
        column: usize,
    ) -> Result<Expr, Diagnostic> {
        self.bump();
        let ap = self.parse_assignment()?;
        self.expect_skip(TokenKind::Comma, "','")?;
        let type_arg = self.parse_type_name()?;
        self.expect_skip(TokenKind::RParen, "')'")?;
        Ok(self.mark_expr(
            Expr::va_arg(ap, type_arg, line, column),
            self.in_system_at(line, column),
        ))
    }

    /// `__builtin_offsetof ( type-name , member-designator )`, which is what
    /// `<stddef.h>` expands `offsetof` to (C11 7.19p3). The designator is an
    /// identifier followed by any number of `.identifier` and
    /// `[expression]`.
    ///
    /// When every subscript is an integer constant expression the result
    /// is an integer constant of type `size_t`, folded from the record
    /// layout, so it may appear wherever C11 6.6p6 requires an integer
    /// constant expression. A subscript that is not constant (a GNU
    /// extension) leaves `size_t` integer arithmetic, the folded offset
    /// plus each such index times its element size, evaluated at run time
    /// and not a constant expression. No address is formed from a null
    /// pointer, so the IR has no `getelementptr` on a null base.
    pub(super) fn parse_builtin_offsetof(
        &mut self,
        line: usize,
        column: usize,
    ) -> Result<Expr, Diagnostic> {
        self.bump();
        let ty = self.parse_type_name()?;
        self.expect_skip(TokenKind::Comma, "','")?;
        let steps = self.parse_offsetof_designator()?;
        self.expect_skip(TokenKind::RParen, "')'")?;

        let mut cur = ty;
        let mut offset: u64 = 0;
        // Subscripts that are not constant, each already scaled by its
        // element size, as size_t arithmetic evaluated at run time.
        let mut runtime: Vec<Expr> = Vec::new();
        for (position, step) in steps.into_iter().enumerate() {
            match step {
                OffsetStep::Member(name) => {
                    let (field_offset, field_ty) = self.offsetof_member(&cur, &name, position)?;
                    offset = offset.wrapping_add(field_offset);
                    cur = field_ty;
                }
                OffsetStep::Index(index, bracket) => {
                    cur = self.offsetof_index(&cur, index, &bracket, &mut offset, &mut runtime)?;
                }
            }
        }
        // offset + i1 * size1 + i2 * size2 + ... in size_t: plain integer
        // arithmetic, with no address formed from a null pointer.
        Ok(runtime.into_iter().fold(
            self.mark_expr(
                Expr::int(offset, TypeName::size_t(), line, column),
                self.in_system_at(line, column),
            ),
            |sum, term| {
                self.mark_expr(
                    Expr::bin(BinOp::Add, sum, term, line, column),
                    self.in_system_at(line, column),
                )
            },
        ))
    }

    /// The member designator of `offsetof`: a member name followed by
    /// `.member` and `[index]` steps.
    fn parse_offsetof_designator(&mut self) -> Result<Vec<OffsetStep>, Diagnostic> {
        let first = self.expect(TokenKind::Ident, "a member name")?;
        let mut steps = vec![OffsetStep::Member(first)];
        loop {
            match self.current().kind {
                TokenKind::Dot => {
                    self.bump();
                    let name = self.expect(TokenKind::Ident, "a member name")?;
                    steps.push(OffsetStep::Member(name));
                }
                TokenKind::LBrack => {
                    let bracket = self.advance();
                    let index = self.parse_expression()?;
                    self.expect_skip(TokenKind::RBrack, "']'")?;
                    steps.push(OffsetStep::Index(index, bracket));
                }
                _ => break,
            }
        }
        Ok(steps)
    }

    /// The offset and type of member `name` of `cur`, the type reached so
    /// far in an `offsetof` designator (`position` 0 for the first step).
    fn offsetof_member(
        &self,
        cur: &CType,
        name: &Token,
        position: usize,
    ) -> Result<(u64, CType), Diagnostic> {
        let Some(handle) = cur.struct_ref() else {
            let message = if position == 0 {
                format!(
                    "offsetof requires a structure or union type, not '{}'",
                    cur.display()
                )
            } else {
                format!(
                    "member reference base type '{}' is not a structure or union",
                    cur.display()
                )
            };
            return Err(self.error_at(name.line, name.column, message));
        };
        if !handle.is_complete() {
            return Err(self.error_at(
                name.line,
                name.column,
                format!("offsetof of incomplete type '{}'", cur.display()),
            ));
        }
        let Some(hit) = handle.lookup_member(&name.spelling) else {
            return Err(self.error_at(
                name.line,
                name.column,
                format!("no member named '{}' in '{}'", name.spelling, cur.display()),
            ));
        };
        if hit.field.is_bitfield() {
            return Err(self.error_at(
                name.line,
                name.column,
                format!("cannot compute offset of bit-field '{}'", name.spelling),
            ));
        }
        Ok((hit.field.offset, hit.field.ty))
    }

    /// A subscript step `[index]` of an `offsetof` designator applied to
    /// the array type `cur`. A constant index is folded into `offset`;
    /// any other becomes a scaled `size_t` term in `runtime`. Returns the
    /// element type.
    fn offsetof_index(
        &self,
        cur: &CType,
        index: Expr,
        bracket: &Token,
        offset: &mut u64,
        runtime: &mut Vec<Expr>,
    ) -> Result<CType, Diagnostic> {
        let Some(elem) = cur.array_elem().cloned() else {
            return Err(self.error_at(
                bracket.line,
                bracket.column,
                "subscripted value is not an array",
            ));
        };
        let Some(size) = elem.size() else {
            return Err(self.error_at(
                bracket.line,
                bracket.column,
                format!("array has incomplete element type '{}'", elem.display()),
            ));
        };
        check_uneval(&index, self.env())
            .map_err(|err| self.error_at(index.line(), index.column(), ice_message(err)))?;
        let index_ty = rvalue_type(&index, self.env()).ok();
        if let Some(index_ty) = &index_ty {
            if !index_ty.is_integer() {
                return Err(self.error_at(
                    index.line(),
                    index.column(),
                    "array subscript is not an integer",
                ));
            }
        }
        match eval_ice(&index, self.env()) {
            Ok(value) => {
                let scaled = if value.ty.is_signed() {
                    (sign_extend(value.bits, value.ty.width()) as u64).wrapping_mul(size)
                } else {
                    (value.bits as u64).wrapping_mul(size)
                };
                *offset = offset.wrapping_add(scaled);
            }
            Err(_) => {
                let (at_line, at_column) = (index.line(), index.column());
                // Converting the index to size_t sign-extends a
                // signed index, so the wrapping product and sum
                // equal the address difference. When the parser
                // cannot type the index, `| (size_t)0` performs
                // the same conversion and leaves semantic
                // analysis to require an integer operand.
                let index_system = index.in_system_header();
                let as_size = if index_ty.is_some() {
                    self.mark_expr(
                        Expr::cast(
                            CType::from_name(TypeName::size_t()),
                            index,
                            at_line,
                            at_column,
                        ),
                        index_system,
                    )
                } else {
                    self.mark_expr(
                        Expr::bin(
                            BinOp::BitOr,
                            index,
                            Expr::int(0, TypeName::size_t(), at_line, at_column),
                            at_line,
                            at_column,
                        ),
                        self.in_system_at(at_line, at_column),
                    )
                };
                runtime.push(self.mark_expr(
                    Expr::bin(
                        BinOp::Mul,
                        as_size,
                        Expr::int(size, TypeName::size_t(), at_line, at_column),
                        at_line,
                        at_column,
                    ),
                    self.in_system_at(at_line, at_column),
                ));
            }
        }
        Ok(elem)
    }

    /// Builtins the parser answers itself, with their arguments still to
    /// be read: `__builtin_types_compatible_p (type, type)`,
    /// `__builtin_choose_expr (const, e1, e2)`, and
    /// `__builtin_constant_p (e)` (GCC manual, "Other Built-in
    /// Functions"). `None` for any other name.
    pub(super) fn parse_folded_builtin(
        &mut self,
        name: String,
        line: usize,
        column: usize,
    ) -> Result<Option<Expr>, Diagnostic> {
        match name.as_str() {
            "__builtin_types_compatible_p" => {
                self.bump();
                let first = self.parse_type_name()?;
                self.expect_skip(TokenKind::Comma, "','")?;
                let second = self.parse_type_name()?;
                self.expect_skip(TokenKind::RParen, "')'")?;
                // Top-level qualifiers are ignored.
                let same = compatible(&first.unqualified(), &second.unqualified());
                Ok(Some(self.mark_expr(
                    Expr::int(u64::from(same), TypeName::Int, line, column),
                    self.in_system_at(line, column),
                )))
            }
            "__builtin_choose_expr" => {
                self.bump();
                let cond = self.parse_assignment()?;
                let value = eval_ice(&cond, self.env()).map_err(|_| {
                    self.error_at(
                        cond.line(),
                        cond.column(),
                        "the first argument of __builtin_choose_expr is not a constant",
                    )
                })?;
                self.expect_skip(TokenKind::Comma, "','")?;
                let first = self.parse_assignment()?;
                self.expect_skip(TokenKind::Comma, "','")?;
                let second = self.parse_assignment()?;
                self.expect_skip(TokenKind::RParen, "')'")?;
                Ok(Some(if value.bits & value.ty.mask() != 0 {
                    first
                } else {
                    second
                }))
            }
            "__builtin_constant_p" => {
                self.bump();
                let arg = self.parse_assignment()?;
                self.expect_skip(TokenKind::RParen, "')'")?;
                // 1 for an integer constant expression or a floating or
                // string literal; 0 otherwise. The argument is not
                // evaluated. GCC may also answer 1 after optimization; 0 is
                // always a correct answer.
                let constant = matches!(arg, Expr::Float { .. } | Expr::Str { .. })
                    || eval_ice(&arg, self.env()).is_ok();
                Ok(Some(self.mark_expr(
                    Expr::int(u64::from(constant), TypeName::Int, line, column),
                    self.in_system_at(line, column),
                )))
            }
            _ => Ok(None),
        }
    }

    /// Fold a bit-counting or byte-swapping builtin, or
    /// `__builtin_expect`, whose arguments are integer constant
    /// expressions, so the call is itself one (GCC folds these too).
    pub(super) fn fold_builtin_call(&self, call: Expr) -> Expr {
        let Expr::Call {
            callee,
            args,
            line,
            column,
            ..
        } = &call
        else {
            return call;
        };
        let Expr::Var { name, .. } = callee.as_ref() else {
            return call;
        };
        let Some(builtin) = crate::builtins::Inline::from_name(name) else {
            return call;
        };
        let env = self.env();
        if builtin == crate::builtins::Inline::Expect && args.len() == 2 {
            if let (Ok(value), Ok(_)) = (eval_ice(&args[0], env), eval_ice(&args[1], env)) {
                let bits = convert_bits(value.bits, value.ty, TypeName::Long);
                return self.mark_expr(
                    Expr::int(bits as u64, TypeName::Long, *line, *column),
                    self.in_system_at(*line, *column),
                );
            }
            return call;
        }
        if args.len() != 1 {
            return call;
        }
        let Some(param) = builtin.param_type(0).and_then(|ty| ty.as_integer()) else {
            return call;
        };
        let Ok(value) = eval_ice(&args[0], env) else {
            return call;
        };
        let bits = convert_bits(value.bits, value.ty, param);
        let Some(result) = builtin.fold(bits as u64) else {
            return call;
        };
        let result_ty = builtin
            .result_type()
            .as_integer()
            .expect("bit builtins return an integer");
        self.mark_expr(
            Expr::int(result, result_ty, *line, *column),
            self.in_system_at(*line, *column),
        )
    }

    pub(super) fn parse_postfix(&mut self) -> Result<Expr, Diagnostic> {
        let expr = self.parse_primary()?;
        self.parse_postfix_tail(expr)
    }

    /// Postfix operators applied to `expr`, which is a primary expression
    /// or a compound literal (C11 6.5.2).
    pub(super) fn parse_postfix_tail(&mut self, mut expr: Expr) -> Result<Expr, Diagnostic> {
        loop {
            match self.current().kind {
                TokenKind::LParen => {
                    if let Expr::Var {
                        name, line, column, ..
                    } = &expr
                    {
                        if name == "__builtin_va_arg" {
                            let line = *line;
                            let column = *column;
                            expr = self.parse_builtin_va_arg(line, column)?;
                            continue;
                        }
                        if name == "__builtin_offsetof" {
                            let line = *line;
                            let column = *column;
                            expr = self.parse_builtin_offsetof(line, column)?;
                            continue;
                        }
                        if let Some(folded) =
                            self.parse_folded_builtin(name.clone(), *line, *column)?
                        {
                            expr = folded;
                            continue;
                        }
                    }
                    let line = expr.line();
                    let column = expr.column();
                    let builtin = match &expr {
                        Expr::Var { name, .. } => match name.as_str() {
                            "__builtin_va_start" => Some(VaOp::Start),
                            "__builtin_va_end" => Some(VaOp::End),
                            "__builtin_va_copy" => Some(VaOp::Copy),
                            _ => None,
                        },
                        _ => None,
                    };
                    self.bump();
                    let mut args = Vec::new();
                    if self.current().kind != TokenKind::RParen {
                        loop {
                            args.push(self.parse_assignment()?);
                            if !self.match_kind(TokenKind::Comma) {
                                break;
                            }
                            if self.current().kind == TokenKind::RParen {
                                return Err(self
                                    .error("trailing commas in argument lists are not supported"));
                            }
                        }
                    }
                    self.expect_skip(TokenKind::RParen, "')'")?;
                    expr = if let Some(op) = builtin {
                        self.mark_expr(
                            Expr::va_op(op, args, line, column),
                            self.in_system_at(line, column),
                        )
                    } else {
                        self.fold_builtin_call(self.mark_expr(
                            Expr::call(expr, args, line, column),
                            self.in_system_at(line, column),
                        ))
                    };
                }
                TokenKind::LBrack => {
                    let bracket = self.advance();
                    let index = self.parse_expression()?;
                    self.expect_skip(TokenKind::RBrack, "']'")?;
                    expr = self.mark_expr(
                        Expr::index(expr, index, bracket.line, bracket.column),
                        self.token_is_system(&bracket),
                    );
                }
                TokenKind::PlusPlus | TokenKind::MinusMinus => {
                    let op_token = self.advance();
                    let op = if op_token.kind == TokenKind::PlusPlus {
                        IncOp::PostInc
                    } else {
                        IncOp::PostDec
                    };
                    expr = self.mark_expr(
                        Expr::incdec(op, expr, op_token.line, op_token.column),
                        self.token_is_system(&op_token),
                    );
                }
                TokenKind::Arrow | TokenKind::Dot => {
                    let arrow = self.current().kind == TokenKind::Arrow;
                    let op = self.advance();
                    if self.current().kind != TokenKind::Ident {
                        return Err(self.error("expected a member name"));
                    }
                    let name = self.advance();
                    expr = self.mark_expr(
                        Expr::member(expr, name.spelling.to_string(), arrow, op.line, op.column),
                        self.token_is_system(&op),
                    );
                }
                // `case low ... high:` in GNU C.
                TokenKind::Ellipsis if self.gnu_here() => break,
                TokenKind::Ellipsis => {
                    return Err(self.error("unexpected '...'"));
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    pub(super) fn parse_primary(&mut self) -> Result<Expr, Diagnostic> {
        let token = self.current().clone();
        match token.kind {
            TokenKind::KwGeneric => self.parse_generic(),
            TokenKind::Float => {
                self.bump();
                Ok(self.mark_expr(
                    Expr::float_lit(
                        (u128::from(token.float_hi) << 64)
                            | u128::from(token.value.expect("float bits")),
                        token.float_kind.expect("float kind"),
                        token.line,
                        token.column,
                    ),
                    self.token_is_system(&token),
                ))
            }
            TokenKind::Int => {
                self.bump();
                // C11 6.4.4.4p10: implementation-defined, so a warning (as
                // GCC and Clang give), and another past four bytes.
                let chars = crate::lexer::char_constant_length(&token.spelling);
                if chars > 1 {
                    self.warn_at(
                        token.line,
                        token.column,
                        "multi-character character constant",
                    );
                }
                if chars > 4 {
                    self.warn_at(
                        token.line,
                        token.column,
                        "character constant too long for its type",
                    );
                }
                Ok(self.mark_expr(
                    Expr::int(
                        token.value.expect("int token"),
                        token.int_ty.expect("int token type"),
                        token.line,
                        token.column,
                    ),
                    self.token_is_system(&token),
                ))
            }
            TokenKind::Ident => {
                self.bump();
                if let Some(NameBinding::EnumConst(value, ty)) = self.lookup_name(&token.spelling) {
                    return Ok(self.mark_expr(
                        Expr::int(
                            (value as u128 & ty.mask()) as u64,
                            ty,
                            token.line,
                            token.column,
                        ),
                        self.token_is_system(&token),
                    ));
                }
                if self.is_typedef(&token.spelling) {
                    return Err(self.error_at(
                        token.line,
                        token.column,
                        format!("typedef name '{}' used as a value", token.spelling),
                    ));
                }
                Ok(self.mark_expr(
                    Expr::var(token.spelling.to_string(), token.line, token.column),
                    self.token_is_system(&token),
                ))
            }
            TokenKind::String => {
                self.bump();
                // Translation phase 6 (C11 6.4.5). An unprefixed literal adopts
                // the other prefix. Two different non-ordinary prefixes are a
                // diagnostic. `u8` is a non-ordinary prefix; the result is
                // still an array of `char`.
                let mut prefix = lit_prefix(&token.spelling);
                let system = self.token_is_system(&token);
                let mut bytes = token.bytes.expect("string token");
                while self.current().kind == TokenKind::String {
                    let next = self.advance();
                    let next_prefix = lit_prefix(&next.spelling);
                    let Some(merged) = merge_prefix(prefix, next_prefix) else {
                        return Err(self.error_at(
                            next.line,
                            next.column,
                            "cannot concatenate string literals with different encoding prefixes",
                        ));
                    };
                    let next_bytes = next.bytes.expect("string token");
                    bytes = concat_encoded(prefix, &bytes, next_prefix, &next_bytes, merged);
                    prefix = merged;
                }
                Ok(self.mark_expr(
                    Expr::str_lit(bytes, prefix.enc(), token.line, token.column),
                    system,
                ))
            }
            TokenKind::LParen if self.lookahead() == TokenKind::LBrace => self.parse_stmt_expr(),
            TokenKind::LParen => {
                self.bump();
                let expr = self.parse_expression()?;
                self.expect_skip(TokenKind::RParen, "')'")?;
                Ok(expr)
            }
            kind => {
                if let Some(message) = unsupported(kind) {
                    return Err(self.error(message));
                }
                Err(self.error(format!("expected an expression, found {}", found(&token))))
            }
        }
    }

    /// `({ block-item-list })` (GCC manual, "Statements and Declarations in
    /// Expressions"). The value is the last expression statement's, after
    /// lvalue conversion; a block ending in anything else is `void`.
    pub(super) fn parse_stmt_expr(&mut self) -> Result<Expr, Diagnostic> {
        let open = self.advance();
        if !self.gnu_at_token(&open) {
            return Err(self.error_at(
                open.line,
                open.column,
                "statement expressions are a GNU extension; use -std=gnu11",
            ));
        }
        if self.names.len() <= 1 {
            return Err(self.error_at(
                open.line,
                open.column,
                "statement expression not allowed at file scope",
            ));
        }
        let brace = self.advance();
        self.push_tags();
        self.stmt_expr_depth += 1;
        let body = self.parse_compound_items(brace.line, brace.column);
        self.stmt_expr_depth -= 1;
        let body = match body {
            Ok(body) => body,
            Err(err) => {
                self.pop_tags();
                return Err(err);
            }
        };
        let value_ty = match body.items.last() {
            Some(Stmt::Expr {
                expr: Some(expr), ..
            }) => rvalue_type(expr, self.env()).ok(),
            _ => Some(CType::Void),
        };
        self.pop_tags();
        self.expect_skip(TokenKind::RParen, "')'")?;
        Ok(Expr::StmtExpr {
            body: Box::new(body),
            value_ty,
            line: open.line,
            column: open.column,
            ty: None,
            in_system_header: self.token_is_system(&open),
        })
    }
}

pub(super) fn lit_prefix(spelling: &str) -> LitPrefix {
    if spelling.starts_with("u8") {
        LitPrefix::U8
    } else if spelling.starts_with('u') {
        LitPrefix::U
    } else if spelling.starts_with('U') {
        LitPrefix::UU
    } else if spelling.starts_with('L') {
        LitPrefix::L
    } else {
        LitPrefix::None
    }
}

/// An unprefixed literal adopts the other prefix. Different non-ordinary
/// prefixes do not concatenate (C11 6.4.5).
pub(super) fn merge_prefix(left: LitPrefix, right: LitPrefix) -> Option<LitPrefix> {
    match (left, right) {
        (a, b) if a == b => Some(a),
        (LitPrefix::None, other) | (other, LitPrefix::None) => Some(other),
        _ => None,
    }
}

pub(super) fn concat_encoded(
    left_prefix: LitPrefix,
    left: &[u8],
    right_prefix: LitPrefix,
    right: &[u8],
    merged: LitPrefix,
) -> Vec<u8> {
    let mut out = retarget(left_prefix, left, merged);
    out.extend(retarget(right_prefix, right, merged));
    out
}

impl Parser<'_> {
    /// Type-check VLA size expressions in `ty` without evaluating them.
    /// `_Alignof` does not evaluate its operand (C11 6.5.3.4p3), but the
    /// size still must have integer type (C11 6.7.6.2p1).
    fn check_vla_bound_types(&self, ty: &CType) -> Result<(), Diagnostic> {
        match ty {
            CType::Array(elem, len) => {
                self.check_vla_bound_types(elem)?;
                if let ArrayLen::Vla(id) = *len {
                    self.check_vla_bound_id(id)?;
                }
            }
            CType::Pointer(inner) | CType::Qualified(_, inner) => {
                self.check_vla_bound_types(inner)?;
            }
            CType::Func(func) => {
                self.check_vla_bound_types(&func.ret)?;
                for param in &func.params {
                    self.check_vla_bound_types(param)?;
                }
            }
            CType::Void | CType::Int(_) | CType::Float(_) | CType::Struct(_) | CType::Enum(_) => {}
        }
        Ok(())
    }

    fn check_vla_bound_id(&self, id: VlaId) -> Result<(), Diagnostic> {
        let Some(bound) = self.vla_sizes.iter().find(|bound| bound.id == id) else {
            return Ok(());
        };
        if !bound.integer {
            return Err(self.error_at(
                bound.expr.line(),
                bound.expr.column(),
                "array size expression must have integer type",
            ));
        }
        Ok(())
    }
}

/// A parsed designator: ISO C's, or a GNU `[first ... last]` range with its
/// folded bounds.
pub(super) enum DesignatorPart {
    One(Designator),
    Range {
        first: u64,
        last: u64,
        ty: TypeName,
        line: usize,
        column: usize,
    },
}

/// Range designators expand to one item per index; this caps the expansion.
const RANGE_DESIGNATOR_LIMIT: usize = 1 << 20;

/// Items in an initializer tree after range expansion, for the expansion
/// budget. Saturates.
fn init_weight(init: &Init) -> usize {
    match init {
        Init::Expr(_) => 1,
        Init::List { items, .. } => items
            .iter()
            .fold(1usize, |sum, item| sum.saturating_add(init_weight(item))),
        Init::Designated { init, .. } => init_weight(init).saturating_add(1),
    }
}

/// Whether an initializer may be repeated for every index of a range
/// designator. GCC evaluates the value once, so a value that could have a
/// side effect (a call, an assignment, `++`, a statement expression, a
/// compound literal's object identity, `va_arg`) is rejected rather than
/// evaluated once per element.
fn init_repeatable(init: &Init) -> bool {
    match init {
        Init::Expr(expr) => expr_repeatable(expr),
        Init::List { items, .. } => items.iter().all(init_repeatable),
        Init::Designated { init, .. } => init_repeatable(init),
    }
}

fn expr_repeatable(expr: &Expr) -> bool {
    match expr {
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::Var { .. }
        | Expr::Str { .. }
        | Expr::LabelAddr { .. }
        | Expr::Sizeof { .. } => true,
        Expr::Bin { left, right, .. } | Expr::Comma { left, right, .. } => {
            expr_repeatable(left) && expr_repeatable(right)
        }
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::Decay { expr, .. } => {
            expr_repeatable(expr)
        }
        Expr::Index { base, index, .. } => expr_repeatable(base) && expr_repeatable(index),
        Expr::Member { base, .. } => expr_repeatable(base),
        Expr::Cond {
            cond,
            then_expr,
            else_expr,
            ..
        } => expr_repeatable(cond) && expr_repeatable(then_expr) && expr_repeatable(else_expr),
        Expr::CondShort {
            cond, else_expr, ..
        } => expr_repeatable(cond) && expr_repeatable(else_expr),
        _ => false,
    }
}
