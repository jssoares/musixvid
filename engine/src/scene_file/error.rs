//! Scene errors and warnings: always "file:line path: message".

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct SceneError {
    pub file: String,
    pub line: usize,
    /// Field path such as `sinks[0].strength` (may be empty).
    pub path: String,
    pub msg: String,
}

impl SceneError {
    pub fn new(file: &str, line: usize, path: &str, msg: impl Into<String>) -> Self {
        SceneError { file: file.to_string(), line, path: path.to_string(), msg: msg.into() }
    }
}

impl fmt::Display for SceneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            write!(f, "{}:{} {}", self.file, self.line, self.msg)
        } else {
            write!(f, "{}:{} {}: {}", self.file, self.line, self.path, self.msg)
        }
    }
}

/// Several errors at once (we report all we find, not just the first).
#[derive(Debug, Clone, PartialEq)]
pub struct SceneErrors(pub Vec<SceneError>);

impl fmt::Display for SceneErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let lines: Vec<String> = self.0.iter().map(|e| e.to_string()).collect();
        write!(f, "{}", lines.join("\n"))
    }
}

impl std::error::Error for SceneErrors {}
