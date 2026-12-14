//! Declarations for the built-in tools whose execution lands in later tickets
//! (spec sections 8.3–8.5).
//!
//! The model can select and call `bash`, `edit`, and `write`, but every call
//! returns an `isError` result instead of being silently ignored. Tickets 06,
//! 10, and 11 replace these placeholders with real implementations.

use std::sync::Arc;

use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolFuture, ToolOutput};

/// Description advertised for the `bash` tool.
pub const BASH_DESCRIPTION: &str = "Execute a bash command in the current working directory. Returns stdout and stderr. Output is truncated to last 2000 lines or 50KB (whichever is hit first). If truncated, full output is saved to a temp file. Optionally provide a timeout in seconds.";

/// Description advertised for the `edit` tool.
pub const EDIT_DESCRIPTION: &str = "Edit a single file using exact text replacement. Every edits[].oldText must match a unique, non-overlapping region of the original file. If two changes affect the same block or nearby lines, merge them into one edit instead of emitting overlapping edits. Do not include large unchanged regions just to connect distant changes.";

/// Description advertised for the `write` tool.
pub const WRITE_DESCRIPTION: &str = "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories.";

/// The declared-but-unimplemented `bash` tool.
pub fn bash() -> Arc<dyn Tool> {
    Arc::new(Unimplemented::new(
        "bash",
        BASH_DESCRIPTION,
        bash_parameters(),
    ))
}

/// The declared-but-unimplemented `edit` tool.
pub fn edit() -> Arc<dyn Tool> {
    Arc::new(Unimplemented::new(
        "edit",
        EDIT_DESCRIPTION,
        edit_parameters(),
    ))
}

/// The declared-but-unimplemented `write` tool.
pub fn write() -> Arc<dyn Tool> {
    Arc::new(Unimplemented::new(
        "write",
        WRITE_DESCRIPTION,
        write_parameters(),
    ))
}

pub fn bash_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "command": {
                "type": "string",
                "description": "Shell command to execute"
            },
            "timeout": {
                "type": "number",
                "description": "Timeout in seconds (optional, no default timeout)"
            }
        },
        "required": ["command"]
    })
}

pub fn edit_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "Path to the file to edit (relative or absolute)"
            },
            "edits": {
                "type": "array",
                "description": "One or more targeted replacements. Each edit is matched against the original file, not incrementally. Do not include overlapping or nested edits. If two changes touch the same block or nearby lines, merge them into one edit instead.",
                "items": {
                    "type": "object",
                    "properties": {
                        "oldText": {
                            "type": "string",
                            "description": "Exact text for one targeted replacement. It must be unique in the original file and must not overlap with any other edits[].oldText in the same call."
                        },
                        "newText": {
                            "type": "string",
                            "description": "Replacement text for this targeted edit."
                        }
                    },
                    "required": ["oldText", "newText"]
                }
            }
        },
        "required": ["path", "edits"]
    })
}

pub fn write_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "Path to the file to write (relative or absolute)"
            },
            "content": {
                "type": "string",
                "description": "Content to write to the file"
            }
        },
        "required": ["path", "content"]
    })
}

/// Placeholder tool: declared, selectable, and always an error when called.
struct Unimplemented {
    name: &'static str,
    description: &'static str,
    parameters: Value,
}

impl Unimplemented {
    fn new(name: &'static str, description: &'static str, parameters: Value) -> Self {
        Self {
            name,
            description,
            parameters,
        }
    }
}

impl Tool for Unimplemented {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        self.description
    }

    fn parameters(&self) -> Value {
        self.parameters.clone()
    }

    fn execute<'a>(&'a self, _context: ToolContext, _arguments: Value) -> ToolFuture<'a> {
        let name = self.name;
        Box::pin(async move {
            ToolOutput::error(format!("tool {name} is not implemented in this build"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_match_the_spec_schemas() {
        assert_eq!(
            bash_parameters()["required"],
            json!(["command"]),
            "bash requires command"
        );
        assert_eq!(
            edit_parameters()["properties"]["edits"]["items"]["required"],
            json!(["oldText", "newText"])
        );
        assert_eq!(write_parameters()["required"], json!(["path", "content"]));

        assert_eq!(bash().name(), "bash");
        assert_eq!(edit().name(), "edit");
        assert_eq!(write().name(), "write");
        assert!(
            write()
                .description()
                .starts_with("Write content to a file.")
        );
    }
}
