//! Every kind of token and node in the syntax tree.

/// Declares [`SyntaxKind`] with its token text table.
macro_rules! kinds {
    (
        tokens { $($tok:ident = $text:literal,)* }
        keywords { $($kw:ident = $kwtext:literal,)* }
        other { $($(#[$meta:meta])* $other:ident,)* }
    ) => {
        /// The kind of a token or a node.
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        #[repr(u16)]
        #[allow(non_camel_case_types)]
        pub enum SyntaxKind {
            $($tok,)*
            $($kw,)*
            $($(#[$meta])* $other,)*
        }

        use SyntaxKind::*;

        /// Every punctuation and operator token with its text.
        pub const PUNCT: &[(&str, SyntaxKind)] = &[$(($text, $tok),)*];

        impl SyntaxKind {
            /// The keyword spelled `text`, if it is a reserved keyword.
            pub fn keyword(text: &str) -> Option<SyntaxKind> {
                match text {
                    $($kwtext => Some($kw),)*
                    _ => None,
                }
            }

            /// The fixed text of a punctuation token or keyword.
            pub fn text(self) -> Option<&'static str> {
                match self {
                    $($tok => Some($text),)*
                    $($kw => Some($kwtext),)*
                    _ => None,
                }
            }

            /// Whether this is a reserved keyword.
            pub fn is_keyword(self) -> bool {
                matches!(self, $($kw)|*)
            }
        }
    };
}

kinds! {
    tokens {
        // Three characters.
        DOT2EQ = "..=",
        SHLEQ = "<<=",
        PLUSPERCENTEQ = "+%=",
        MINUSPERCENTEQ = "-%=",
        STARPERCENTEQ = "*%=",
        // Two characters.
        ARROW = "->",
        FAT_ARROW = "=>",
        EQ2 = "==",
        NEQ = "!=",
        LTEQ = "<=",
        AMP2 = "&&",
        PIPE2 = "||",
        SHL = "<<",
        AMPEQ = "&=",
        PIPEEQ = "|=",
        CARETEQ = "^=",
        PLUSEQ = "+=",
        MINUSEQ = "-=",
        STAREQ = "*=",
        SLASHEQ = "/=",
        PERCENTEQ = "%=",
        PLUSPERCENT = "+%",
        MINUSPERCENT = "-%",
        STARPERCENT = "*%",
        DOT2 = "..",
        QUESTION_DOT = "?.",
        QUESTION2 = "??",
        // One character.
        PLUS = "+",
        MINUS = "-",
        STAR = "*",
        SLASH = "/",
        PERCENT = "%",
        EQ = "=",
        LT = "<",
        // `>` is always a token of its own: `>=`, `>>` and `>>=` are tokens
        // that touch, so that `List<List<Int>>` needs no special case.
        GT = ">",
        DOT = ".",
        COMMA = ",",
        SEMI = ";",
        COLON = ":",
        L_PAREN = "(",
        R_PAREN = ")",
        L_BRACK = "[",
        R_BRACK = "]",
        L_BRACE = "{",
        R_BRACE = "}",
        AT = "@",
        AMP = "&",
        TILDE = "~",
        PIPE = "|",
        CARET = "^",
        BANG = "!",
        UNDERSCORE = "_",
    }
    keywords {
        AS_KW = "as",
        BENCH_KW = "bench",
        BREAK_KW = "break",
        CAPABILITY_KW = "capability",
        CATCH_KW = "catch",
        COMPTIME_KW = "comptime",
        CONTINUE_KW = "continue",
        CONTRACT_KW = "contract",
        DEFER_KW = "defer",
        DERIVE_KW = "derive",
        ELSE_KW = "else",
        ENUM_KW = "variant",
        ERRDEFER_KW = "errdefer",
        FAIL_KW = "fail",
        FAILS_KW = "fails",
        FALSE_KW = "false",
        FN_KW = "fn",
        FOR_KW = "for",
        FUZZ_KW = "fuzz",
        GUARD_KW = "guard",
        IF_KW = "if",
        IMPL_KW = "impl",
        IMPORT_KW = "import",
        IN_KW = "in",
        IS_KW = "is",
        LOOP_KW = "loop",
        MATCH_KW = "match",
        MUT_KW = "mut",
        NONE_KW = "none",
        OWN_KW = "own",
        PARALLEL_KW = "parallel",
        EXPORT_KW = "export",
        QUOTE_KW = "quote",
        RETURN_KW = "return",
        SCOPE_KW = "scope",
        SELECT_KW = "select",
        SELF_KW = "self",
        SELF_TYPE_KW = "Self",
        SPAWN_KW = "spawn",
        STRUCT_KW = "struct",
        SUBSCRIPT_KW = "subscript",
        TEST_KW = "test",
        TRAIT_KW = "trait",
        TRUE_KW = "true",
        TRY_KW = "try",
        TYPE_KW = "type",
        USING_KW = "using",
        VAL_KW = "val",
        WHERE_KW = "where",
        WHILE_KW = "while",
        WITH_KW = "with",
        YIELD_KW = "yield",
    }
    other {
        // Tokens with variable text.
        IDENT,
        INT,
        FLOAT,
        DURATION,
        CHAR,
        /// `b'a'`: a `Byte`.
        BYTE,
        /// `b"GET "`: a `Bytes` value. No `{…}` values.
        BYTES,
        /// A string without `{…}` values: `"a"`, `"""…"""`, `r"…"`.
        STRING,
        /// The start of a string with values, up to and including the first `{`.
        STR_HEAD,
        /// From a value's `}` to the next `{`.
        STR_MID,
        /// From the last value's `}` to the closing quotes.
        STR_TAIL,
        /// A format specification inside a value: `:.2` in `"{x:.2}"`.
        FMT_SPEC,
        WHITESPACE,
        COMMENT,
        BLOCK_COMMENT,
        /// `/// …`: documents the next item.
        DOC_COMMENT,
        /// `//! …`: documents the enclosing module.
        INNER_DOC_COMMENT,
        /// A character the lexer doesn't accept.
        ERROR,
        EOF,

        // Nodes.
        SOURCE_FILE,
        ERROR_NODE,
        // Items and their parts.
        IMPORT,
        IMPORT_PATH,
        IMPORT_LIST,
        IMPORT_ITEM,
        ATTRIBUTE,
        ATTRIBUTE_BLOCK,
        ATTR_ARG,
        VISIBILITY,
        FN_DECL,
        PARAM_LIST,
        PARAM,
        SELF_PARAM,
        RET_TYPE,
        FAILS_CLAUSE,
        WITH_CLAUSE,
        WHERE_CLAUSE,
        WHERE_PRED,
        CONTRACT_CLAUSES,
        CLAUSE,
        FN_BODY,
        GENERIC_PARAMS,
        GENERIC_PARAM,
        BOUNDS,
        STRUCT_DECL,
        FIELD_LIST,
        FIELD,
        TUPLE_FIELDS,
        INVARIANT,
        ENUM_DECL,
        VARIANT_LIST,
        VARIANT,
        VARIANT_FIELDS,
        VARIANT_FIELD,
        TRAIT_DECL,
        IMPL_DECL,
        ITEM_LIST,
        ASSOC_TYPE,
        SUBSCRIPT_DECL,
        TYPE_ALIAS,
        CONST_DECL,
        CONTRACT_DECL,
        DERIVE_DECL,
        DERIVE_ATTRS,
        TEST_DECL,
        TEST_GROUP,
        BENCH_DECL,
        FUZZ_DECL,
        // Types.
        PATH_TYPE,
        PATH,
        PATH_SEGMENT,
        TYPE_ARGS,
        ASSOC_ARG,
        TUPLE_TYPE,
        ARRAY_TYPE,
        FN_TYPE,
        TRAIT_SUM_TYPE,
        SELF_TYPE,
        // Statements.
        BLOCK,
        LET_STMT,
        ASSIGN_STMT,
        EXPR_STMT,
        DEFER_STMT,
        GUARD_STMT,
        ITEM_STMT,
        // Expressions.
        LITERAL,
        STRING_EXPR,
        INTERP,
        NAME_REF,
        PATH_EXPR,
        VARIANT_EXPR,
        PAREN_EXPR,
        TUPLE_EXPR,
        LIST_EXPR,
        MAP_EXPR,
        MAP_ENTRY,
        STRUCT_LIT,
        STRUCT_LIT_FIELD,
        STRUCT_SPREAD,
        CLOSURE,
        CAPTURE_LIST,
        CAPTURE,
        CLOSURE_PARAMS,
        CLOSURE_PARAM,
        IF_EXPR,
        MATCH_EXPR,
        MATCH_ARMS,
        MATCH_ARM,
        MATCH_GUARD,
        LOOP_EXPR,
        FOR_EXPR,
        WHILE_EXPR,
        LABEL,
        SCOPE_EXPR,
        SELECT_EXPR,
        SELECT_ARM,
        USING_EXPR,
        /// `@system { … }`
        SYSTEM_EXPR,
        USING_BINDING,
        QUOTE_EXPR,
        /// `{expr}` in the code of a `quote`.
        QUOTE_INSERT,
        /// `measure { … }` inside a `bench`.
        MEASURE_EXPR,
        COMPTIME_EXPR,
        TRY_EXPR,
        FAIL_EXPR,
        RETURN_EXPR,
        BREAK_EXPR,
        CONTINUE_EXPR,
        SPAWN_EXPR,
        YIELD_EXPR,
        CATCH_EXPR,
        CATCH_ARMS,
        BIN_EXPR,
        PREFIX_EXPR,
        RANGE_EXPR,
        IS_EXPR,
        FIELD_EXPR,
        OPT_FIELD_EXPR,
        CALL_EXPR,
        INDEX_EXPR,
        GENERIC_EXPR,
        ARG_LIST,
        ARG,
        // Patterns.
        OR_PAT,
        BIND_PAT,
        IDENT_PAT,
        WILDCARD_PAT,
        LITERAL_PAT,
        RANGE_PAT,
        VARIANT_PAT,
        STRUCT_PAT,
        FIELD_PAT,
        TUPLE_PAT,
        LIST_PAT,
        REST_PAT,
        NONE_PAT,
        MUT_PAT,
    }
}

impl SyntaxKind {
    /// Whether the token carries no meaning: whitespace and comments.
    pub fn is_trivia(self) -> bool {
        matches!(
            self,
            WHITESPACE | COMMENT | BLOCK_COMMENT | DOC_COMMENT | INNER_DOC_COMMENT
        )
    }

    /// Whether this kind is a token rather than a node.
    pub fn is_token(self) -> bool {
        self <= EOF
    }
}
