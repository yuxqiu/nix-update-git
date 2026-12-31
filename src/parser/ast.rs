use rowan::ast::AstNode;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

#[derive(Debug)]
pub enum NixError {
    ParseError(String),
    InvalidNode(String),
}

impl std::fmt::Display for NixError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ParseError(msg) => write!(f, "Parse error: {}", msg),
            Self::InvalidNode(msg) => write!(f, "Invalid node: {}", msg),
        }
    }
}

impl std::error::Error for NixError {}

pub struct NixFile {
    root: rnix::Root,
    source: Arc<str>,
}

impl NixFile {
    /// # Errors
    ///
    /// Returns an error if `content` fails to parse as Nix.
    pub fn parse(content: &str) -> Result<Self, NixError> {
        let parse_result = rnix::Root::parse(content);
        if !parse_result.errors().is_empty() {
            let error_msgs: Vec<String> = parse_result
                .errors()
                .iter()
                .map(std::string::ToString::to_string)
                .collect();
            return Err(NixError::ParseError(error_msgs.join(", ")));
        }
        let root = parse_result.tree();
        Ok(Self {
            root,
            source: Arc::from(content),
        })
    }

    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    #[must_use]
    pub fn root_node(&self) -> NixNode {
        NixNode::new(self.root.syntax().clone(), self.source.clone())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NixNode {
    node: rnix::SyntaxNode,
    source: Arc<str>,
}

/// Whether `node` is an entry of an attribute set or a `let`: an attribute
/// or an `inherit`.
fn is_entry(node: &rnix::SyntaxNode) -> bool {
    matches!(
        node.kind(),
        rnix::SyntaxKind::NODE_ATTRPATH_VALUE | rnix::SyntaxKind::NODE_INHERIT
    )
}

/// The one node `comment` belongs to: the entry before it on its line
/// (`x = "v"; # pin`), else, on a line of its own, the entry below it, else
/// the node it is written in (`{ # pin`).
fn comment_owner(comment: &rnix::SyntaxToken) -> Option<rnix::SyntaxNode> {
    let mut before = comment.prev_sibling_or_token();
    while let Some(rowan::NodeOrToken::Token(token)) = &before {
        match token.kind() {
            rnix::SyntaxKind::TOKEN_WHITESPACE if token.text().contains('\n') => {
                let mut below = comment.siblings_with_tokens(rowan::Direction::Next);
                return below
                    .find(|next| {
                        !matches!(
                            next.kind(),
                            rnix::SyntaxKind::TOKEN_WHITESPACE | rnix::SyntaxKind::TOKEN_COMMENT
                        )
                    })
                    .and_then(rowan::NodeOrToken::into_node)
                    .filter(is_entry)
                    .or_else(|| comment.parent());
            }
            rnix::SyntaxKind::TOKEN_WHITESPACE | rnix::SyntaxKind::TOKEN_COMMENT => {}
            _ => return comment.parent(),
        }
        before = token.prev_sibling_or_token();
    }
    before
        .and_then(rowan::NodeOrToken::into_node)
        .filter(is_entry)
        .or_else(|| comment.parent())
}

/// The comments that belong to `node` ([`comment_owner`]), written in it or,
/// for an entry, beside it.
fn comments_of(node: &rnix::SyntaxNode) -> impl Iterator<Item = rnix::SyntaxToken> {
    let beside = |direction| {
        node.siblings_with_tokens(direction)
            .skip(1)
            .map_while(rowan::NodeOrToken::into_token)
    };
    let inside = node
        .children_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token);
    let owner = node.clone();
    beside(rowan::Direction::Prev)
        .chain(inside)
        .chain(beside(rowan::Direction::Next))
        .filter(move |token| {
            token.kind() == rnix::SyntaxKind::TOKEN_COMMENT
                && comment_owner(token).as_ref() == Some(&owner)
        })
}

impl NixNode {
    #[must_use]
    pub const fn new(node: rnix::SyntaxNode, source: Arc<str>) -> Self {
        Self { node, source }
    }

    #[must_use]
    pub fn kind(&self) -> rnix::SyntaxKind {
        self.node.kind()
    }

    #[must_use]
    pub fn text(&self) -> String {
        self.node.text().to_string()
    }

    #[must_use]
    pub fn text_trimmed(&self) -> String {
        self.node.text().to_string().trim().to_string()
    }

    #[must_use]
    pub fn children(&self) -> Vec<Self> {
        self.node
            .children()
            .map(|child| Self::new(child, self.source.clone()))
            .collect()
    }

    /// Whether this is a `rec { ... }` attribute set.
    #[must_use]
    pub fn is_rec_attr_set(&self) -> bool {
        rnix::ast::AttrSet::cast(self.node.clone()).is_some_and(|set| set.rec_token().is_some())
    }

    #[must_use]
    pub fn traverse(&self) -> NixNodeIterator {
        NixNodeIterator {
            stack: vec![self.clone()],
        }
    }

    // -- Private helpers ---------------------------------------------------

    /// Return the normalised interpolation parts of a `NODE_STRING`,
    /// or `None` if this is not a string node.
    fn string_parts(&self) -> Option<Vec<rnix::ast::InterpolPart<String>>> {
        let nix_str = rnix::ast::Str::cast(self.node.clone())?;
        Some(nix_str.normalized_parts())
    }

    /// The first comment for which `f` gives a result of those that belong to
    /// this node, the parentheses around it, or the attribute it is the value
    /// of. The parentheses count because the getters read values inside them
    /// (`without_parens`): `( # pin` marks the value.
    fn find_comment<R>(&self, f: impl Fn(&str) -> Option<R>) -> Option<R> {
        let mut nodes = vec![self.node.clone()];
        let mut outer = self.node.parent();
        while let Some(paren) = outer
            .clone()
            .filter(|node| node.kind() == rnix::SyntaxKind::NODE_PAREN)
        {
            outer = paren.parent();
            nodes.push(paren);
        }
        nodes.extend(outer.filter(|node| node.kind() == rnix::SyntaxKind::NODE_ATTRPATH_VALUE));
        nodes
            .iter()
            .flat_map(comments_of)
            .find_map(|comment| f(comment.text().trim().trim_start_matches('#').trim()))
    }

    // -- Public API -------------------------------------------------------

    #[must_use]
    pub fn has_pin_comment(&self) -> bool {
        self.has_comment(|c| c == "pin")
    }

    /// Whether a comment of this node, given without its `#`, passes `test`.
    #[must_use]
    pub fn has_comment(&self, test: impl Fn(&str) -> bool) -> bool {
        self.find_comment(|c| test(c).then_some(())).is_some()
    }

    /// The path of this attribute (`a.b."c" = ...` gives `a`, `b`, `c`), or
    /// `None` when this node is no attribute (`key = value;`).
    #[must_use]
    pub fn attr_path(&self) -> Option<AttrPath> {
        if self.kind() != rnix::SyntaxKind::NODE_ATTRPATH_VALUE {
            return None;
        }
        let attrpath = rnix::ast::AttrpathValue::cast(self.node.clone())?.attrpath()?;
        let mut segments = Vec::new();
        for attr in attrpath.attrs() {
            match self.attr_name(&attr) {
                Some(name) => segments.push(name),
                None => return Some(AttrPath::Computed { named: segments }),
            }
        }
        Some(AttrPath::Static(segments))
    }

    /// The name one segment of an attribute path spells (`a`, `"a"`), or
    /// `None` for one that needs evaluation (`${x}`, `"a${x}"`).
    fn attr_name(&self, attr: &rnix::ast::Attr) -> Option<String> {
        match attr {
            rnix::ast::Attr::Ident(ident) => Some(ident.syntax().text().to_string()),
            rnix::ast::Attr::Str(string) => {
                Self::new(string.syntax().clone(), self.source.clone()).pure_string_content()
            }
            rnix::ast::Attr::Dynamic(_) => None,
        }
    }

    /// The variable this expression names, as `Scope` names it (`x`,
    /// `finalAttrs.version`, `pkgs.fetchgit` for `pkgs."fetchgit"`), or
    /// `None` for any other expression, a select with an `or` default
    /// included: its value depends on evaluation.
    #[must_use]
    pub fn variable_path(&self) -> Option<String> {
        self.variable_segments().map(|path| path.join("."))
    }

    fn variable_segments(&self) -> Option<Vec<String>> {
        match rnix::ast::Expr::cast(self.node.clone())? {
            rnix::ast::Expr::Ident(ident) => Some(vec![ident.syntax().text().to_string()]),
            rnix::ast::Expr::Select(select) => {
                if select.or_token().is_some() {
                    return None;
                }
                let mut path = self.expr_node(&select.expr()?).variable_segments()?;
                for attr in select.attrpath()?.attrs() {
                    path.push(self.attr_name(&attr)?);
                }
                Some(path)
            }
            _ => None,
        }
    }

    /// The expression inside any parentheses around this one: `((x))` is
    /// `x`, as Nix evaluates it.
    ///
    /// # Panics
    ///
    /// Never for a node of a parsed file: `NixFile::parse` refuses a file
    /// with parse errors, so every pair of parentheses holds an expression.
    #[must_use]
    pub fn without_parens(self) -> Self {
        let mut expr = self;
        while let Some(paren) = rnix::ast::Paren::cast(expr.node.clone()) {
            let inner = paren
                .expr()
                .expect("parentheses hold an expression: NixFile::parse refuses parse errors");
            expr = expr.expr_node(&inner);
        }
        expr
    }

    /// The attribute set this expression is, or gives once called: through
    /// parentheses, functions, `let ... in` and `with`, as a module is
    /// written (`{ lib, ... }: let ... in { ... }`).
    #[must_use]
    pub fn result_attr_set(&self) -> Option<Self> {
        let mut expr = self.clone().without_parens();
        loop {
            let node = expr.node.clone();
            let body = match node.kind() {
                rnix::SyntaxKind::NODE_ATTR_SET => return Some(expr),
                rnix::SyntaxKind::NODE_LAMBDA => rnix::ast::Lambda::cast(node)?.body()?,
                rnix::SyntaxKind::NODE_LET_IN => rnix::ast::LetIn::cast(node)?.body()?,
                rnix::SyntaxKind::NODE_WITH => rnix::ast::With::cast(node)?.body()?,
                _ => return None,
            };
            expr = expr.expr_node(&body).without_parens();
        }
    }

    /// `expr`, a node of this node's file.
    fn expr_node(&self, expr: &rnix::ast::Expr) -> Self {
        Self::new(expr.syntax().clone(), self.source.clone())
    }

    /// The value of an attribute, without the parentheses around it.
    #[must_use]
    pub fn attr_value(&self) -> Option<Self> {
        let value = rnix::ast::AttrpathValue::cast(self.node.clone())?.value()?;
        Some(self.expr_node(&value).without_parens())
    }

    #[must_use]
    pub fn pure_string_content(&self) -> Option<String> {
        let parts = self.string_parts()?;
        let mut result = String::new();
        for part in parts {
            match part {
                rnix::ast::InterpolPart::Literal(lit) => result.push_str(&lit),
                rnix::ast::InterpolPart::Interpolation(_) => return None,
            }
        }
        Some(result)
    }

    #[must_use]
    pub fn interpolated_string_content(&self, vars: &HashMap<String, String>) -> Option<String> {
        let parts = self.string_parts()?;
        let mut result = String::new();
        for part in parts {
            match part {
                rnix::ast::InterpolPart::Literal(lit) => result.push_str(&lit),
                rnix::ast::InterpolPart::Interpolation(interpol) => {
                    let expr_text = interpol.expr()?.syntax().text().to_string();
                    let expr_trimmed = expr_text.trim();
                    result.push_str(vars.get(expr_trimmed)?);
                }
            }
        }
        Some(result)
    }

    /// Extract the prefix and suffix around a single occurrence of
    /// `var_name` in an interpolated string, resolving all other
    /// interpolations from `vars`.  For example, given
    /// `"${pname}-${version}"` with `var_name = "version"` and
    /// `vars = {"pname": "foo"}`, returns `("foo-", "")`.
    ///
    /// Pass an empty `vars` map when the string contains at most one
    /// interpolation (the target variable).
    ///
    /// Returns `None` if the target variable appears more than once,
    /// does not appear at all, or a non-target variable is not in
    /// `vars`.
    #[must_use]
    pub fn interpolated_var_affixes(
        &self,
        var_name: &str,
        vars: &HashMap<String, String>,
    ) -> Option<(String, String)> {
        let parts = self.string_parts()?;
        let mut seen_var = false;
        let mut prefix = String::new();
        let mut suffix = String::new();
        for part in parts {
            match part {
                rnix::ast::InterpolPart::Literal(lit) => {
                    if seen_var {
                        suffix.push_str(&lit);
                    } else {
                        prefix.push_str(&lit);
                    }
                }
                rnix::ast::InterpolPart::Interpolation(interpol) => {
                    let expr_text = interpol.expr()?.syntax().text().to_string();
                    let expr_trimmed = expr_text.trim();
                    if expr_trimmed == var_name {
                        if seen_var {
                            return None;
                        }
                        seen_var = true;
                    } else {
                        let value = vars.get(expr_trimmed)?;
                        if seen_var {
                            suffix.push_str(value);
                        } else {
                            prefix.push_str(value);
                        }
                    }
                }
            }
        }
        seen_var.then_some((prefix, suffix))
    }

    #[must_use]
    pub fn find_attr_by_key(&self, key: &str) -> Option<Self> {
        if self.kind() != rnix::SyntaxKind::NODE_ATTR_SET {
            return None;
        }
        self.children()
            .into_iter()
            .find(|child| matches!(child.attr_path(), Some(AttrPath::Static(segments)) if segments == [key]))
    }

    /// The attributes of this attribute set, with the variables `scope`
    /// gives resolved; only the `version_keys` may name the version, and
    /// `null` reads as unset for the `nullable_keys`.
    #[must_use]
    pub fn parse_attrs(
        &self,
        scope: &Scope,
        version_keys: &[&str],
        nullable_keys: &'static [&'static str],
    ) -> ParsedAttrs {
        let mut parsed = ParsedAttrs {
            nullable_keys,
            ..ParsedAttrs::default()
        };
        if self.kind() != rnix::SyntaxKind::NODE_ATTR_SET {
            return parsed;
        }
        for child in self.children() {
            if let Some(inherit) = rnix::ast::Inherit::cast(child.node.clone()) {
                // `inherit a "b";` and `inherit (x) a;` set each name to a
                // value read only by evaluation. Nix takes an interpolated
                // name only when it is constant (`inherit ${"a"};`; else
                // "dynamic attributes not allowed in inherit"); it is read
                // as a name that cannot be told, so no key reads as unset.
                for attr in inherit.attrs() {
                    match child.attr_name(&attr) {
                        Some(name) => {
                            parsed.attrs.insert(name, Attr::Expression);
                        }
                        None => parsed.computed_key = true,
                    }
                }
                continue;
            }
            match child.attr_path() {
                None => {}
                // `a.${x} = ...` sets `a`, whatever `x` is.
                Some(AttrPath::Computed { named }) => match named.into_iter().next() {
                    Some(first) => {
                        parsed.attrs.insert(first, Attr::Expression);
                    }
                    None => parsed.computed_key = true,
                },
                Some(AttrPath::Static(segments)) => match segments.as_slice() {
                    [key] => {
                        let value = child.attr_value().map_or(Attr::Expression, |value| {
                            read_value(&value, scope, version_keys.contains(&key.as_str()))
                        });
                        parsed.attrs.insert(key.clone(), value);
                    }
                    // `a.b = ...` sets `a` to an attribute set.
                    [first, ..] => {
                        parsed.attrs.insert(first.clone(), Attr::Expression);
                    }
                    [] => {}
                },
            }
        }
        parsed
    }

    #[must_use]
    pub fn parent(&self) -> Option<Self> {
        self.node
            .parent()
            .map(|p| Self::new(p, self.source.clone()))
    }

    #[must_use]
    pub fn text_range(&self) -> TextRange {
        let range = self.node.text_range();
        TextRange {
            start: usize::from(range.start()),
            end: usize::from(range.end()),
        }
    }

    #[must_use]
    pub fn follow_comment(&self) -> Option<String> {
        self.find_comment(|c| c.strip_prefix("follow:").map(|s| s.trim().to_string()))
    }

    /// The name of the function a function application calls, when it is a
    /// name or a path of names (`fetchgit`, `pkgs.fetchgit`, `(fetchgit)`).
    /// Tests find calls by it; rules recognize functions by
    /// [`Self::apply_function_short_name`].
    #[cfg(test)]
    #[must_use]
    pub fn apply_function_name(&self) -> Option<String> {
        self.called_function()?.variable_path()
    }

    /// The expression in a function application's function position,
    /// without the parentheses around it.
    fn called_function(&self) -> Option<Self> {
        let function = rnix::ast::Apply::cast(self.node.clone())?.lambda()?;
        Some(self.expr_node(&function).without_parens())
    }

    /// The last component of the called function's path: `mkDerivation`
    /// for `pkgs.stdenv.mkDerivation`. Rules recognize functions by it.
    ///
    /// Only that name counts, so whatever the path selects it from may need
    /// evaluation (`(import <nixpkgs> { }).fetchgit`,
    /// `nixpkgs.legacyPackages.${system}.fetchgit`); a select with an `or`
    /// default calls either function and names none.
    #[must_use]
    pub fn apply_function_short_name(&self) -> Option<String> {
        let function = self.called_function()?;
        match rnix::ast::Expr::cast(function.node.clone())? {
            rnix::ast::Expr::Ident(ident) => Some(ident.syntax().text().to_string()),
            rnix::ast::Expr::Select(select) if select.or_token().is_none() => {
                function.attr_name(&select.attrpath()?.attrs().last()?)
            }
            _ => None,
        }
    }

    /// The argument of a function application, without the parentheses
    /// around it.
    fn applied_argument(&self) -> Option<Self> {
        let argument = rnix::ast::Apply::cast(self.node.clone())?.argument()?;
        Some(self.expr_node(&argument).without_parens())
    }

    /// The last argument of this function application, without the
    /// parentheses around it, when it calls one of `functions`, given as
    /// short name and number of arguments: `x` for `lib.mkIf c x` and
    /// `("mkIf", 2)`.
    #[must_use]
    pub fn last_argument_of(&self, functions: &[(&str, usize)]) -> Option<Self> {
        let last = self.applied_argument()?;
        let mut call = self.clone();
        let mut arguments = 1;
        loop {
            let function = call.called_function()?;
            if function.kind() != rnix::SyntaxKind::NODE_APPLY {
                break;
            }
            call = function;
            arguments += 1;
        }
        let name = call.apply_function_short_name()?;
        functions
            .contains(&(name.as_str(), arguments))
            .then_some(last)
    }

    /// The argument of a function application when it is an attribute set
    /// (`f { ... }`, `f ({ ... })`).
    #[must_use]
    pub fn apply_argument(&self) -> Option<Self> {
        self.applied_argument()
            .filter(|arg| arg.kind() == rnix::SyntaxKind::NODE_ATTR_SET)
    }

    /// The attribute set a function application passes: its argument
    /// (`f { ... }`) or the body of its argument lambda (`f (x: { ... })`),
    /// each without parentheses, with the lambda's parameter name.
    #[must_use]
    pub fn apply_argument_set(&self) -> Option<ArgumentSet> {
        let argument = self.applied_argument()?;
        if argument.kind() == rnix::SyntaxKind::NODE_ATTR_SET {
            return Some(ArgumentSet {
                attr_set: argument,
                lambda_param: None,
            });
        }
        let lambda = rnix::ast::Lambda::cast(argument.node.clone())?;
        let body = argument.expr_node(&lambda.body()?).without_parens();
        let param_ident = match lambda.param()? {
            rnix::ast::Param::IdentParam(param) => param.ident(),
            rnix::ast::Param::Pattern(pattern) => pattern.pat_bind().and_then(|bind| bind.ident()),
        };
        (body.kind() == rnix::SyntaxKind::NODE_ATTR_SET).then(|| ArgumentSet {
            attr_set: body,
            lambda_param: param_ident.map(|ident| ident.syntax().text().to_string()),
        })
    }
}

/// The attribute set a function application passes (see
/// [`NixNode::apply_argument_set`]).
#[derive(Debug, Clone)]
pub struct ArgumentSet {
    pub attr_set: NixNode,
    /// The parameter name when the set is the body of a lambda
    /// (`finalAttrs` in `f (finalAttrs: { ... })`), which the set's
    /// attributes may name.
    pub lambda_param: Option<String>,
}

/// The path of an attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrPath {
    /// The segments, each named or a plain string.
    Static(Vec<String>),
    /// A segment is computed (`${x}`, or a string that interpolates), so
    /// the path cannot be known without evaluation. `named` are the segments
    /// before it.
    Computed { named: Vec<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextRange {
    pub start: usize,
    pub end: usize,
}

/// The variables an attribute set's values may name, by the name they are
/// written with (`pname`, `finalAttrs.pname`).
#[derive(Debug, Default)]
pub struct Scope {
    /// Variables any attribute may interpolate or name bare.
    pub vars: HashMap<String, String>,
    /// Variables naming the version (`version`, `finalAttrs.version`). Only
    /// the attributes `parse_attrs` is told may name the version can use
    /// them, since only those move with it; anywhere else a value that
    /// names one cannot be read.
    pub version_vars: HashMap<String, String>,
}

/// The value of one attribute, as far as it can be read without evaluating
/// Nix.
#[derive(Debug, Clone)]
pub enum Attr {
    Str(StrValue),
    Bool(bool),
    Int(usize),
    /// A list, with each item read as an attribute's value is.
    List(Vec<Self>),
    Null,
    /// A string that may name the version and interpolates variables of
    /// the scope, as written, so it can be read at another version.
    Template(NixNode),
    /// A value that cannot be read without evaluating Nix: an expression,
    /// a name the scope does not give, `inherit`, or `a.b = ...`.
    Expression,
}

/// A string value and where it comes from.
#[derive(Debug, Clone)]
pub struct StrValue {
    pub value: String,
    pub origin: StrOrigin,
}

#[derive(Debug, Clone)]
pub enum StrOrigin {
    /// A string in the file, at this range, which an edit can replace:
    /// plain, or interpolating variables of the scope.
    Written(TextRange),
    /// A variable of the scope, named bare (`rev = version;`).
    Variable(String),
}

/// The attributes of an attribute set: each key it sets, with its value.
#[derive(Debug, Default)]
pub struct ParsedAttrs {
    attrs: HashMap<String, Attr>,
    /// Whether a key is computed (`${x} = ...;`): it may be any key, so no
    /// key can be read as unset.
    computed_key: bool,
    /// The keys for which `null` reads as unset: those the called
    /// function takes `null` as its default for.
    nullable_keys: &'static [&'static str],
}

/// Why an attribute's value cannot be read as the type asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrError {
    /// Its value, or with a computed key possibly the key itself, cannot be
    /// read without evaluating Nix.
    NotLiteral(String),
    /// It is `null`, which the called function does not take as its default.
    Null(String),
    /// It is a literal of another type.
    NotA { key: String, expected: &'static str },
    /// It is unset, and the called function has no default for it.
    Unset(String),
}

impl fmt::Display for AttrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotLiteral(key) => write!(f, "{key} cannot be read without evaluating Nix"),
            Self::Null(key) => write!(
                f,
                "{key} is null, which nixpkgs does not read as its default"
            ),
            Self::NotA { key, expected } => write!(f, "{key} is not a {expected}"),
            Self::Unset(key) => write!(f, "{key} is not set"),
        }
    }
}

impl std::error::Error for AttrError {}

impl ParsedAttrs {
    /// The value of `key`, when the set sets it; a `null` of a nullable key
    /// reads as unset.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Attr> {
        self.attrs
            .get(key)
            .filter(|attr| !(matches!(attr, Attr::Null) && self.nullable_keys.contains(&key)))
    }

    /// Whether a key of the set is computed, so that it may set any key.
    #[must_use]
    pub const fn has_computed_key(&self) -> bool {
        self.computed_key
    }

    /// Whether `key` is written as `null`, nullable or not.
    #[must_use]
    pub fn is_null(&self, key: &str) -> bool {
        matches!(self.attrs.get(key), Some(Attr::Null))
    }

    /// `key` read as a string that must be set.
    ///
    /// # Errors
    ///
    /// When `key` is unset or set to anything else.
    pub fn required_string(&self, key: &str) -> Result<&str, AttrError> {
        self.string(key)?
            .ok_or_else(|| AttrError::Unset(key.to_string()))
    }

    /// `key` read as a string: `None` when unset.
    ///
    /// # Errors
    ///
    /// When `key` is set to anything else.
    pub fn string(&self, key: &str) -> Result<Option<&str>, AttrError> {
        self.read(key, "string", |attr| match attr {
            Attr::Str(value) => Some(value.value.as_str()),
            _ => None,
        })
    }

    /// `key` read as a bool: `None` when unset.
    ///
    /// # Errors
    ///
    /// When `key` is set to anything else.
    pub fn bool(&self, key: &str) -> Result<Option<bool>, AttrError> {
        self.read(key, "bool", |attr| match attr {
            Attr::Bool(value) => Some(*value),
            _ => None,
        })
    }

    /// `key` read as a non-negative int: `None` when unset.
    ///
    /// # Errors
    ///
    /// When `key` is set to anything else.
    pub fn int(&self, key: &str) -> Result<Option<usize>, AttrError> {
        self.read(key, "non-negative int", |attr| match attr {
            Attr::Int(value) => Some(*value),
            _ => None,
        })
    }

    /// `key` read as a list of non-negative ints: `None` when unset.
    ///
    /// # Errors
    ///
    /// When `key` is set to anything else, a list with any other item
    /// included.
    pub fn int_list(&self, key: &str) -> Result<Option<Vec<usize>>, AttrError> {
        self.list(key, "list of non-negative ints", |item| match item {
            Attr::Int(value) => Some(*value),
            _ => None,
        })
    }

    /// `key` read as a list of plain strings: `None` when unset.
    ///
    /// # Errors
    ///
    /// When `key` is set to anything else, a list with any other item
    /// included.
    pub fn string_list(&self, key: &str) -> Result<Option<Vec<String>>, AttrError> {
        self.list(key, "list of plain strings", |item| match item {
            Attr::Str(value) => Some(value.value.clone()),
            _ => None,
        })
    }

    /// `key` read as a list of items each read as `expected` by `pick`.
    fn list<T>(
        &self,
        key: &str,
        expected: &'static str,
        pick: impl Fn(&Attr) -> Option<T>,
    ) -> Result<Option<Vec<T>>, AttrError> {
        let items = self.read(key, expected, |attr| match attr {
            Attr::List(items) => Some(items),
            _ => None,
        })?;
        let Some(items) = items else {
            return Ok(None);
        };
        items
            .iter()
            .map(|item| match item {
                Attr::Expression | Attr::Template(_) => Err(AttrError::NotLiteral(key.to_string())),
                item => pick(item).ok_or_else(|| AttrError::NotA {
                    key: key.to_string(),
                    expected,
                }),
            })
            .collect::<Result<_, _>>()
            .map(Some)
    }

    /// `key` when it is a string in the file, with its range: the value an
    /// edit can replace.
    #[must_use]
    pub fn written(&self, key: &str) -> Option<(&str, TextRange)> {
        match self.get(key)? {
            Attr::Str(StrValue {
                value,
                origin: StrOrigin::Written(range),
            }) => Some((value, *range)),
            _ => None,
        }
    }

    /// `key` read as `expected` by `pick`, which gives `None` for a value
    /// of another type.
    fn read<'a, T>(
        &'a self,
        key: &str,
        expected: &'static str,
        pick: impl FnOnce(&'a Attr) -> Option<T>,
    ) -> Result<Option<T>, AttrError> {
        match self.get(key) {
            None if self.computed_key => Err(AttrError::NotLiteral(key.to_string())),
            None => Ok(None),
            Some(Attr::Null) => Err(AttrError::Null(key.to_string())),
            Some(Attr::Expression | Attr::Template(_)) => {
                Err(AttrError::NotLiteral(key.to_string()))
            }
            Some(attr) => pick(attr).map(Some).ok_or_else(|| AttrError::NotA {
                key: key.to_string(),
                expected,
            }),
        }
    }
}

/// The value of `item` when it is a non-negative int literal. A negative
/// number is an expression (`-` applied to a literal), not a literal.
fn int_literal(item: &NixNode) -> Option<usize> {
    (item.kind() == rnix::SyntaxKind::NODE_LITERAL)
        .then(|| item.text_trimmed().parse().ok())
        .flatten()
}

/// The value `node` has for an attribute: a variable of `scope` resolved,
/// with the version variables only where `may_name_version`.
fn read_value(node: &NixNode, scope: &Scope, may_name_version: bool) -> Attr {
    use rnix::SyntaxKind::{NODE_IDENT, NODE_LIST, NODE_LITERAL, NODE_SELECT, NODE_STRING};
    let variable = |name: String| {
        let value = scope.vars.get(&name).or_else(|| {
            may_name_version
                .then(|| scope.version_vars.get(&name))
                .flatten()
        });
        value.map_or(Attr::Expression, |value| {
            Attr::Str(StrValue {
                value: value.clone(),
                origin: StrOrigin::Variable(name),
            })
        })
    };
    match node.kind() {
        NODE_STRING => {
            let written = |value| {
                Attr::Str(StrValue {
                    value,
                    origin: StrOrigin::Written(node.text_range()),
                })
            };
            if let Some(value) = node.pure_string_content() {
                return written(value);
            }
            if may_name_version {
                let all_vars: HashMap<String, String> = scope
                    .vars
                    .iter()
                    .chain(&scope.version_vars)
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect();
                if node.interpolated_string_content(&all_vars).is_some() {
                    Attr::Template(node.clone())
                } else {
                    Attr::Expression
                }
            } else {
                node.interpolated_string_content(&scope.vars)
                    .map_or(Attr::Expression, written)
            }
        }
        NODE_IDENT if node.text_trimmed() == "true" => Attr::Bool(true),
        NODE_IDENT if node.text_trimmed() == "false" => Attr::Bool(false),
        NODE_IDENT if node.text_trimmed() == "null" => Attr::Null,
        NODE_IDENT | NODE_SELECT => node.variable_path().map_or(Attr::Expression, variable),
        NODE_LITERAL => int_literal(node).map_or(Attr::Expression, Attr::Int),
        NODE_LIST => Attr::List(
            node.children()
                .iter()
                .map(|item| read_value(&item.clone().without_parens(), scope, false))
                .collect(),
        ),
        _ => Attr::Expression,
    }
}

#[derive(Debug)]
pub struct NixNodeIterator {
    stack: Vec<NixNode>,
}

impl Iterator for NixNodeIterator {
    type Item = NixNode;

    fn next(&mut self) -> Option<Self::Item> {
        let node = self.stack.pop()?;
        for child in node.children().into_iter().rev() {
            self.stack.push(child);
        }
        Some(node)
    }
}

#[cfg(test)]
impl ParsedAttrs {
    /// The attributes of the attribute set `source`, read with no variables
    /// in scope.
    ///
    /// # Panics
    ///
    /// When `source` is not an attribute set.
    #[must_use]
    pub fn of(source: &str) -> Self {
        let root = NixFile::parse(source).unwrap().root_node();
        let attr_set = root
            .children()
            .into_iter()
            .find(|node| node.kind() == rnix::SyntaxKind::NODE_ATTR_SET)
            .expect("an attribute set");
        attr_set.parse_attrs(&Scope::default(), &[], &[])
    }
}
