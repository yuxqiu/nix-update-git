mod ast;
mod tests;

pub use ast::{
    ArgumentSet, Attr, AttrError, AttrPath, NixError, NixFile, NixNode, NixNodeIterator,
    ParsedAttrs, Scope, StrOrigin, StrValue, TextRange,
};
