//! Declarations for the built-in tools whose execution lands in later tickets
//! (spec sections 8.4–8.5).
//!
//! The model can select and call `edit` and `write`, but every call returns an
//! `isError` result instead of being silently ignored. Tickets 10 and 11 replace
//! these placeholders with real implementations.

use std::sync::Arc;

use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolFuture, ToolOutput};

/// Short summary advertised in the system prompt's `<tools>` section.
pub const EDIT_SUMMARY: &str = "Make precise file edits with exact text replacement, including multiple disjoint edits in one call";

/// Short summary advertised in the system prompt's `<tools>` section.
pub const WRITE_SUMMARY: &str = "Create or overwrite files";

/// Description advertised for the `edit` tool.
pub const EDIT_DESCRIPTION: &str = "Edit a single file using exact text replacement. Every edits[].oldText must match a unique, non-overlapping region of the original file. If two changes affect the same block or nearby lines, merge them into one edit instead of emitting overlapping edits. Do not include large unchanged regions just to connect distant changes.";

/// Description advertised for the `write` tool.
pub const WRITE_DESCRIPTION: &str = "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories.";

/// The declared-but-unimplemented `edit` tool.
pub fn edit() -> Arc<dyn Tool> {
    Arc::new(Unimplemented::new(
        "edit",
        EDIT_SUMMARY,
        EDIT_DESCRIPTION,
        edit_parameters(),
    ))
}

/// The declared-but-unimplemented `write` tool.
pub fn write() -> Arc<dyn Tool> {
    Arc::new(Unimplemented::new(
        "write",
        WRITE_SUMMARY,
        WRITE_DESCRIPTION,
        write_parameters(),
    ))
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
    summary: &'static str,
    description: &'static str,
    parameters: Value,
}

impl Unimplemented {
    fn new(
        name: &'static str,
        summary: &'static str,
        description: &'static str,
        parameters: Value,
    ) -> Self {
        Self {
            name,
            summary,
            description,
            parameters,
        }
    }
}

impl Tool for Unimplemented {
    fn name(&self) -> &str {
        self.name
    }

    fn summary(&self) -> &str {
        self.summary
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
            edit_parameters()["properties"]["edits"]["items"]["required"],
            json!(["oldText", "newText"])
        );
        assert_eq!(write_parameters()["required"], json!(["path", "content"]));

        assert_eq!(edit().name(), "edit");
        assert_eq!(write().name(), "write");
        assert!(
            write()
                .description()
                .starts_with("Write content to a file.")
        );
    }
}
