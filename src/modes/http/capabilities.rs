//! The capability boundary: what this build of picro can do.
//!
//! picro serves the Web UI page of a larger application, so the page will ask for
//! things picro does not implement. Without one definition of what is supported,
//! each layer guesses: a button exists but its route returns 404, an empty panel
//! promises a feature that is not there, or an unknown path is mistaken for a
//! broken build.
//!
//! This module is that definition, and the only one. The router answers from it,
//! `GET /api/capabilities` publishes it, and the page hides entries from it. Adding
//! a feature means deleting its entry here and adding its route; nothing else in
//! the gating changes.

use serde_json::{Value, json};

/// A capability picro does not have, and the API paths it would serve.
///
/// `prefixes` are checked against the path below `/api`, so `files` covers
/// `/api/files/...` and `files` itself. `name` is what a client shows in a
/// message, so it reads as a product feature rather than a route.
pub struct Missing {
    pub key: &'static str,
    pub name: &'static str,
    pub prefixes: &'static [&'static str],
    /// The name is plural, so a message says "are not supported".
    pub plural: bool,
}

/// Every capability this build does not implement.
///
/// The list follows the plan's P3 table: these are the panels pi-web has and
/// picro does not, in the order a user is likely to look for them.
pub const MISSING: &[Missing] = &[
    Missing {
        key: "files",
        name: "The file explorer",
        prefixes: &["files", "file-index"],
        plural: false,
    },
    Missing {
        key: "git",
        name: "Git integration",
        prefixes: &["git", "worktrees"],
        plural: false,
    },
    Missing {
        key: "terminal",
        name: "The terminal",
        prefixes: &["terminal"],
        plural: false,
    },
    Missing {
        key: "mcp",
        name: "MCP",
        prefixes: &["mcp"],
        plural: false,
    },
    Missing {
        key: "plugins",
        name: "Plugins",
        prefixes: &["plugins"],
        plural: false,
    },
    Missing {
        key: "skills",
        name: "The skills panel",
        prefixes: &["skills"],
        plural: false,
    },
    Missing {
        key: "subagents",
        name: "Subagents",
        prefixes: &["subagents"],
        plural: true,
    },
    Missing {
        key: "web-plugins",
        name: "Web cards",
        prefixes: &["web-plugins"],
        plural: false,
    },
    Missing {
        key: "web-auth",
        name: "Web authentication",
        prefixes: &["auth", "web-auth"],
        plural: false,
    },
    Missing {
        key: "push",
        name: "Web push",
        prefixes: &["push"],
        plural: false,
    },
    Missing {
        key: "app-update",
        name: "App updates",
        prefixes: &["app-update", "notices"],
        plural: false,
    },
];

/// The capabilities this build does have.
pub const SUPPORTED: &[(&str, &str)] = &[
    ("chat", "Prompt a session and stream its reply"),
    (
        "sessions",
        "List sessions across projects and page their history",
    ),
    ("models", "Choose the model and thinking level"),
    ("tools", "Choose the tool preset"),
    ("projects", "Choose the project folder and decide its trust"),
    ("settings", "Change the session defaults"),
    ("appearance", "Theme, font size, and chat width"),
];

/// The capability a path below `/api` belongs to, when it is missing.
///
/// Matching is on whole leading segments, so `files` covers `/api/files/a/b` and
/// `/api/files` but never `/api/filesystem`. A path that matches nothing is
/// returned as `None`: it is not a known-missing feature, it is a path this build
/// does not serve at all, and the two deserve different answers.
pub fn missing_for(api_path: &str) -> Option<&'static Missing> {
    let first = api_path.trim_start_matches('/').split('/').next()?;
    MISSING
        .iter()
        .find(|capability| capability.prefixes.contains(&first))
}

/// `GET /api/capabilities`: what this build supports and what it does not.
///
/// The page reads this once and hides entries from it, so a feature added or
/// removed on the server needs no matching edit in the page.
pub fn to_json() -> Value {
    let unsupported = MISSING
        .iter()
        .map(|capability| {
            json!({
                "key": capability.key,
                "name": capability.name,
                "plural": capability.plural,
                "paths": capability
                    .prefixes
                    .iter()
                    .map(|prefix| format!("/api/{prefix}"))
                    .collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();

    json!({
        "supported": SUPPORTED
            .iter()
            .map(|(key, description)| json!({ "key": key, "description": description }))
            .collect::<Vec<_>>(),
        "unsupported": unsupported,
        // The product name a message names, so the page does not invent one.
        "product": "picro Web UI",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_known_missing_feature_is_named() {
        let capability = missing_for("files").expect("files is missing");
        assert_eq!(capability.key, "files");
        assert_eq!(capability.name, "The file explorer");

        let capability = missing_for("git/status").expect("git is missing");
        assert_eq!(capability.key, "git");
    }

    #[test]
    fn a_missing_feature_matches_only_on_whole_segments() {
        assert!(missing_for("files/a/b").is_some());
        // A longer first segment is a different path, not a file-explorer one.
        assert!(missing_for("filesystem").is_none());
        assert!(missing_for("gitz").is_none());
        assert!(missing_for("mcp-config").is_none());
    }

    #[test]
    fn an_unknown_path_belongs_to_no_capability() {
        // A typo is not an unimplemented feature; the router answers 404 for it.
        assert!(missing_for("nope").is_none());
        assert!(missing_for("").is_none());
    }

    #[test]
    fn every_supported_path_is_not_reported_missing() {
        // A capability the build does have must never be gated off.
        for path in [
            "agent/running",
            "sessions",
            "sessions/abc/context",
            "models",
            "models/default",
            "tools/settings",
            "settings",
            "project-trust",
            "cwd/validate",
            "home",
            "default-cwd",
            "capabilities",
        ] {
            assert!(missing_for(path).is_none(), "{path} was gated off");
        }
    }

    #[test]
    fn the_published_list_covers_every_missing_capability() {
        let json = to_json();
        let unsupported = json["unsupported"].as_array().expect("a list");
        assert_eq!(unsupported.len(), MISSING.len());
        let keys = unsupported
            .iter()
            .map(|entry| entry["key"].as_str().unwrap())
            .collect::<Vec<_>>();
        for capability in MISSING {
            assert!(keys.contains(&capability.key), "{} missing", capability.key);
        }
        assert!(json["supported"].as_array().unwrap().len() >= 5);
    }

    #[test]
    fn no_capability_is_both_supported_and_missing() {
        let keys = MISSING
            .iter()
            .flat_map(|capability| capability.prefixes.iter().copied())
            .collect::<Vec<_>>();
        for (key, _) in SUPPORTED {
            assert!(!keys.contains(key), "{key} is listed twice");
        }
    }

    #[test]
    fn prefixes_are_unique_across_capabilities() {
        let mut seen = Vec::new();
        for capability in MISSING {
            for prefix in capability.prefixes {
                assert!(!seen.contains(prefix), "{prefix} is claimed twice");
                seen.push(*prefix);
            }
        }
    }
}
