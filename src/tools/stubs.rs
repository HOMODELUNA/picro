//! Declaration for the built-in `write` tool, whose execution lands in the next
//! ticket (spec section 8.5).
//!
//! The model can select and call `write`, but every call returns an `isError`
//! result instead of being silently ignored. Ticket 11 replaces this
//! placeholder with the real implementation.

use std::sync::Arc;

use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolFuture, ToolOutput};

/// Short summary advertised in the system prompt's `<tools>` section.
pub const WRITE_SUMMARY: &str = "Create or overwrite files";

/// Description advertised for the `write` tool.
pub const WRITE_DESCRIPTION: &str = "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories.";

/// The declared-but-unimplemented `write` tool.
pub fn write() -> Arc<dyn Tool> {
    Arc::new(Unimplemented::new(
        "write",
        WRITE_SUMMARY,
        WRITE_DESCRIPTION,
        write_parameters(),
    ))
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
    fn the_write_declaration_matches_the_spec_schema() {
        assert_eq!(write_parameters()["required"], json!(["path", "content"]));
        assert_eq!(write().name(), "write");
        assert!(
            write()
                .description()
                .starts_with("Write content to a file.")
        );
    }
}
