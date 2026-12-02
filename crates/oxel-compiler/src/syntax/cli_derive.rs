//! Built-in CliArgs expansion. Generated nodes borrow schema identifiers and retain
//! field spans, so the regular name resolver, type checker and emitter see the binding.
use super::*;

fn path<'a>(names: &[&'a str], span: Span) -> Path<'a> {
    let mut path = Path::single(names[0], span);
    path.segments.extend(names[1..].iter().map(|&n| (n, span)));
    path
}

fn expr(kind: Expression<'_>, span: Span) -> Expr<'_> {
    Expr {
        kind,
        span,
        depth: 1,
    }
}

fn var(name: &str, span: Span) -> Expr<'_> {
    expr(Expression::Name(Path::single(name, span)), span)
}

fn string<'a>(value: impl Into<Box<str>>, span: Span) -> Expr<'a> {
    expr(Expression::String(value.into()), span)
}

fn call<'a>(
    names: &[&'a str],
    types: Vec<Path<'a>>,
    arguments: Vec<Expr<'a>>,
    span: Span,
) -> Expr<'a> {
    expr(
        Expression::Call {
            path: path(names, span),
            type_arguments: types,
            arguments,
        },
        span,
    )
}

fn binding<'a>(name: &'a str, value: Expr<'a>, span: Span) -> Statement<'a> {
    Statement::Let {
        name,
        name_span: span,
        mutable: false,
        annotation: None,
        value: Some(value),
        end: span.end,
    }
}

fn block<'a>(statements: Vec<Statement<'a>>, tail: Expr<'a>, span: Span) -> Block<'a> {
    Block {
        statements,
        tail: Some(Box::new(tail)),
        span,
        depth: 1,
    }
}

#[derive(Default)]
struct Settings<'a> {
    positional: bool,
    default: Option<Expr<'a>>,
    help: Option<Expr<'a>>,
}

impl<'src> Parser<'src, '_> {
    fn cli_settings(&mut self) -> Parsed<Settings<'src>> {
        let mut settings = Settings::default();
        while self.take(Hash).is_some() {
            self.expect(LeftBracket, "'['")?;
            let (name, span) = self.name()?;
            if name != "arg" {
                return Err(Diagnostic::new("E0346", span, "expected #[arg(...)]"));
            }
            self.expect(LeftParen, "'('")?;
            self.list(RightParen, "')'", |p| {
                let (name, span) = p.name()?;
                if name == "positional" && !settings.positional {
                    settings.positional = true;
                    return Ok(());
                }
                let slot = match name {
                    "default" if settings.default.is_none() => &mut settings.default,
                    "help" if settings.help.is_none() => &mut settings.help,
                    _ => {
                        return Err(Diagnostic::new(
                            "E0346",
                            span,
                            format!("unknown or repeated arg setting '{name}'"),
                        ));
                    }
                };
                p.expect(Assign, "'='")?;
                let value = p.expression(0, 0)?;
                let extent = Span {
                    start: span.start,
                    end: value.span.end,
                };
                *slot = Some(p.inline_constant(value, extent));
                Ok(())
            })?;
            self.expect(RightBracket, "']'")?;
            self.mark_line();
        }
        Ok(settings)
    }

    pub(super) fn cli_derive(&mut self, file: &mut File<'src>) -> Parsed<()> {
        let start = self.bump().span.start;
        self.expect(LeftBracket, "'['")?;
        self.name()?;
        self.expect(LeftParen, "'('")?;
        let (derive, attr) = self.name()?;
        if derive != "CliArgs" {
            return Err(Diagnostic::new(
                "E0346",
                attr,
                format!("unknown derive '{derive}'"),
            ));
        }
        let (runner, runner_span) = if self.take(LeftParen).is_some() {
            let runner = self.name()?;
            self.expect(RightParen, "')'")?;
            runner
        } else {
            ("run_cli", attr)
        };
        self.expect(RightParen, "')'")?;
        self.expect(RightBracket, "']'")?;
        self.mark_line();
        let internal = self.take_internal().is_some();
        self.expect(Struct, "a struct after #[derive(CliArgs)]")?;
        let (name, span) = self.name()?;
        let open = self.expect(LeftBrace, "'{' after a non-generic CLI struct name")?;
        self.mark(open.span.start, Role::Block);
        let mut setup = vec![binding(
            "$cmd",
            call(
                &["Std", "Cli", "command"],
                vec![],
                vec![var("$description", attr)],
                attr,
            ),
            attr,
        )];
        let mut values = Vec::new();
        let fields = self.list(RightBrace, "'}'", |p| {
            let settings = p.cli_settings()?;
            let field = p.typed_name()?;
            let (id, at, ty) = &field;
            let at = *at;
            let flag = format!("--{}", id.replace('_', "-"));
            if !settings.positional && matches!(flag.as_str(), "--help" | "--version") {
                return Err(Diagnostic::new(
                    "E0346",
                    at,
                    "CLI option conflicts with a built-in option",
                ));
            }
            let field_type = ty.signature_label();
            let help = settings.help.unwrap_or_else(|| string("", at));
            let spelling = if settings.positional {
                id.to_string()
            } else {
                flag
            };
            let mut args = vec![var("$cmd", at), string(spelling.as_str(), at)];
            let method = match (settings.positional, field_type.as_str(), settings.default) {
                (true, "string", None) => "positional",
                (false, "bool", None) => "flag",
                (false, "i32", Some(value)) => {
                    args.push(value);
                    "option"
                }
                _ => {
                    return Err(Diagnostic::new(
                        "E0346",
                        at,
                        "expected a positional string, a bool flag, or an i32 with a default",
                    ));
                }
            };
            args.push(help);
            let types = if method == "flag" {
                vec![]
            } else {
                vec![ty.clone()]
            };
            setup.push(Statement::Expression(call(
                &["Std", "Cli", method],
                types,
                args,
                at,
            )));
            let value = expr(
                Expression::MemberCall {
                    receiver: Box::new(var("$parsed", at)),
                    method: if settings.positional {
                        "GetRequiredValue"
                    } else {
                        "GetValue"
                    },
                    span: at,
                    type_arguments: vec![ty.clone()],
                    arguments: vec![string(spelling, at)],
                },
                at,
            );
            values.push((*id, at, value));
            Ok(field)
        })?;
        let body_span = Span {
            start: open.span.start,
            end: self.tokens[self.pos - 1].span.end,
        };
        let declaration_span = Span {
            start,
            end: body_span.end,
        };
        let schema = Path::single(name, span);
        let built = expr(
            Expression::Construct {
                path: schema.clone(),
                fields: values,
                base: None,
            },
            span,
        );
        let invoke = call(&["$action"], vec![], vec![built], attr);
        let lambda = expr(
            Expression::Lambda(Box::new(Lambda {
                async_fn: false,
                parameters: vec![("$parsed", attr)],
                body: block(vec![], invoke, body_span),
            })),
            attr,
        );
        let tail = call(
            &["Std", "Cli", "run"],
            vec![],
            vec![var("$cmd", attr), var("$argv", attr), lambda],
            attr,
        );
        let mut argv = Path::single("string", attr);
        argv.suffixes.push(TypeSuffix::Array(attr));
        let result = Path::single("i32", attr);
        let mut handler = path(&["System", "Func"], attr);
        handler.type_arguments = vec![schema, result.clone()];
        let parameters = [
            ("$argv", argv),
            ("$description", Path::single("string", attr)),
            ("$action", handler),
        ]
        .into_iter()
        .map(|(name, annotation)| FunctionParameter {
            name,
            span: attr,
            annotation,
            passing: ParameterPassing::Value,
        })
        .collect();
        file.types.push(TypeDefinition {
            name,
            span,
            declaration_span,
            internal,
            type_bounds: vec![],
            type_parameters: vec![],
            shape: TypeShape::Struct(fields),
        });
        file.functions.push(Function {
            implementation: false,
            async_fn: false,
            internal,
            comptime: false,
            test: None,
            name: runner,
            name_span: runner_span,
            declaration_span,
            type_parameters: vec![],
            type_bounds: vec![],
            parameters,
            result: Some(result),
            body: FunctionBody::Managed(block(setup, tail, body_span)),
        });
        Ok(())
    }
}
