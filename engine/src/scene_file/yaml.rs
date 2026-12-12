//! A tiny YAML tree with line numbers.
//!
//! We parse with `saphyr` (keeps map order, records where every node starts)
//! and copy the result into our own small `Node` type so the rest of the
//! loader never has to know about the YAML library.

use saphyr::{LoadableYamlNode, MarkedYamlOwned, ScalarOwned, YamlDataOwned};

use super::error::SceneError;

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Seq(Vec<Node>),
    /// Keys stay in the order they were written (operators depend on it).
    Map(Vec<(String, Node)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub kind: Kind,
    /// 1-based line where the node starts.
    pub line: usize,
}

impl Node {
    pub fn as_f32(&self) -> Option<f32> {
        match self.kind {
            Kind::Num(n) => Some(n as f32),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match &self.kind {
            Kind::Str(s) => Some(s),
            _ => None,
        }
    }
    /// Short type name, for error messages.
    pub fn type_name(&self) -> &'static str {
        match self.kind {
            Kind::Null => "null",
            Kind::Bool(_) => "bool",
            Kind::Num(_) => "number",
            Kind::Str(_) => "string",
            Kind::Seq(_) => "list",
            Kind::Map(_) => "map",
        }
    }
}

/// Parse YAML text into a `Node` tree (an empty file is an empty map).
pub fn parse(text: &str, file: &str) -> Result<Node, SceneError> {
    let docs = MarkedYamlOwned::load_from_str(text).map_err(|e| {
        SceneError::new(file, e.marker().line(), "", e.info().to_string())
    })?;
    match docs.into_iter().next() {
        Some(doc) => convert(doc, file),
        None => Ok(Node { kind: Kind::Map(Vec::new()), line: 1 }),
    }
}

fn convert(y: MarkedYamlOwned, file: &str) -> Result<Node, SceneError> {
    let line = y.span.start.line();
    let kind = match y.data {
        YamlDataOwned::Value(s) => match s {
            ScalarOwned::Null => Kind::Null,
            ScalarOwned::Boolean(b) => Kind::Bool(b),
            ScalarOwned::Integer(i) => Kind::Num(i as f64),
            ScalarOwned::FloatingPoint(f) => Kind::Num(f.into_inner()),
            ScalarOwned::String(s) => Kind::Str(s),
        },
        YamlDataOwned::Representation(s, _, _) => Kind::Str(s),
        YamlDataOwned::Sequence(items) => {
            Kind::Seq(items.into_iter().map(|n| convert(n, file)).collect::<Result<_, _>>()?)
        }
        YamlDataOwned::Mapping(map) => {
            let mut out = Vec::new();
            for (k, v) in map {
                let key = match convert(k, file)?.kind {
                    Kind::Str(s) => s,
                    Kind::Num(n) => n.to_string(),
                    Kind::Bool(b) => b.to_string(),
                    _ => return Err(SceneError::new(file, line, "", "map keys must be plain text")),
                };
                out.push((key, convert(v, file)?));
            }
            Kind::Map(out)
        }
        YamlDataOwned::Tagged(_, inner) => return convert(*inner, file),
        YamlDataOwned::Alias(_) | YamlDataOwned::BadValue => {
            return Err(SceneError::new(file, line, "", "unsupported YAML (aliases/bad value)"));
        }
    };
    Ok(Node { kind, line })
}
