//! Catalogue of the reference MCP servers that are still maintained.

/// One entry of the built-in catalogue.
pub struct OfficialMcpServer {
    pub name: &'static str,
    pub homepage: &'static str,
    pub description: &'static str,
    pub categories: &'static [&'static str],
    /// Command from the server's README that starts it.
    pub install_command: Option<&'static str>,
}

/// The reference servers listed as active in
/// <https://github.com/modelcontextprotocol/servers>. The archived ones are
/// deliberately absent.
pub const OFFICIAL_SERVERS: &[OfficialMcpServer] = &[
    OfficialMcpServer {
        name: "everything",
        homepage: "https://github.com/modelcontextprotocol/servers/tree/main/src/everything",
        description: "Test server that exercises every MCP feature: tools, resources and prompts.",
        categories: &["testing"],
        install_command: Some("npx -y @modelcontextprotocol/server-everything"),
    },
    OfficialMcpServer {
        name: "fetch",
        homepage: "https://github.com/modelcontextprotocol/servers/tree/main/src/fetch",
        description: "Fetches a URL and turns the page into Markdown for the model.",
        categories: &["http", "remote"],
        install_command: Some("uvx mcp-server-fetch"),
    },
    OfficialMcpServer {
        name: "filesystem",
        homepage: "https://github.com/modelcontextprotocol/servers/tree/main/src/filesystem",
        description: "Reads, writes and searches files inside directories the person allows.",
        categories: &["files", "local"],
        install_command: Some("npx -y @modelcontextprotocol/server-filesystem"),
    },
    OfficialMcpServer {
        name: "git",
        homepage: "https://github.com/modelcontextprotocol/servers/tree/main/src/git",
        description: "Reads history, diffs and branches of a local Git repository.",
        categories: &["vcs", "local"],
        install_command: Some("uvx mcp-server-git"),
    },
    OfficialMcpServer {
        name: "memory",
        homepage: "https://github.com/modelcontextprotocol/servers/tree/main/src/memory",
        description: "Keeps a persistent knowledge graph of entities and relations.",
        categories: &["memory", "local"],
        install_command: Some("npx -y @modelcontextprotocol/server-memory"),
    },
    OfficialMcpServer {
        name: "sequential-thinking",
        homepage:
            "https://github.com/modelcontextprotocol/servers/tree/main/src/sequentialthinking",
        description: "Works through a problem in revisable steps, one thought at a time.",
        categories: &["reasoning"],
        install_command: Some("npx -y @modelcontextprotocol/server-sequential-thinking"),
    },
    OfficialMcpServer {
        name: "time",
        homepage: "https://github.com/modelcontextprotocol/servers/tree/main/src/time",
        description: "Tells the time in any IANA timezone and converts between timezones.",
        categories: &["time", "local"],
        install_command: Some("uvx mcp-server-time"),
    },
];

/// Entries whose name, description or categories contain `query`, ignoring case.
pub fn search_registry(query: &str) -> Vec<&'static OfficialMcpServer> {
    let needle = query.to_lowercase();
    OFFICIAL_SERVERS
        .iter()
        .filter(|server| {
            server.name.to_lowercase().contains(&needle)
                || server.description.to_lowercase().contains(&needle)
                || server
                    .categories
                    .iter()
                    .any(|category| category.to_lowercase().contains(&needle))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_matches_the_category_of_a_server() {
        let found = search_registry("files");
        let names: Vec<&str> = found.iter().map(|server| server.name).collect();
        assert!(names.contains(&"filesystem"), "{names:?}");
    }

    #[test]
    fn a_query_matches_a_server_name() {
        let found = search_registry("git");
        assert_eq!(found.first().map(|server| server.name), Some("git"));
    }

    #[test]
    fn every_entry_has_an_install_command() {
        for server in OFFICIAL_SERVERS {
            assert!(server.install_command.is_some(), "{}", server.name);
            assert!(!server.categories.is_empty(), "{}", server.name);
        }
    }
}
