#![allow(dead_code)]
#![allow(unused_imports)]
#![allow(clippy::doc_markdown)]

mod setup_module {
    #[derive(Clone)]
    pub struct PlatformWithCli {
        pub cli: Option<crate::domain::cli_config::CliConfig>,
    }

    pub fn strip_jsonc_comments(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let mut chars = input.chars().peekable();
        let mut in_string = false;

        while let Some(c) = chars.next() {
            if in_string {
                out.push(c);
                if c == '\\' {
                    if let Some(&next) = chars.peek() {
                        out.push(next);
                        chars.next();
                    }
                    continue;
                }
                if c == '"' {
                    in_string = false;
                }
            } else {
                match c {
                    '"' => {
                        in_string = true;
                        out.push(c);
                    }
                    '/' => match chars.peek() {
                        Some('/') => {
                            for ch in chars.by_ref() {
                                if ch == '\n' {
                                    out.push('\n');
                                    break;
                                }
                            }
                        }
                        Some('*') => {
                            chars.next();
                            while let Some(ch) = chars.next() {
                                if ch == '*' && chars.peek() == Some(&'/') {
                                    chars.next();
                                    break;
                                }
                            }
                        }
                        _ => out.push('/'),
                    },
                    _ => out.push(c),
                }
            }
        }
        out
    }

    pub mod models {
        use serde::{Deserialize, Serialize};
        use std::path::Path;

        #[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
        pub struct Platform {
            pub name: String,
            pub config_path: String,
            #[serde(default)]
            pub config_format: Option<String>,
            #[serde(default)]
            pub toml_array_format: bool,
            #[serde(default = "default_command_format")]
            pub command_format: String,
            #[serde(alias = "servers_key")]
            pub mcp_servers_key: Vec<String>,
            #[serde(default)]
            pub deprecated_keys: Vec<String>,
            #[serde(default)]
            pub unsupported_keys: Vec<String>,
            #[serde(default)]
            pub fields_mapping: std::collections::HashMap<String, String>,
            #[serde(default)]
            pub required_fields: std::collections::HashMap<String, Vec<String>>,
            #[serde(default)]
            pub server_extras: std::collections::HashMap<String, serde_json::Value>,
            #[serde(default)]
            pub skills_dir: Option<String>,
            #[serde(default)]
            pub instruction_file: Option<String>,
            #[serde(default)]
            pub user_instruction_file: Option<String>,
            #[serde(default)]
            pub instruction_precedence: Vec<String>,
            #[serde(default)]
            pub cli: Option<serde_json::Value>,
        }

        fn default_command_format() -> String {
            "separate".to_string()
        }

        pub fn resolve_config_path(home: &Path, config_path: &str) -> std::path::PathBuf {
            let primary = home.join(config_path);
            if primary.exists() {
                return primary;
            }
            let ext = primary.extension().and_then(|e| e.to_str()).unwrap_or("");
            let alternate = match ext {
                "jsonc" => primary.with_extension("json"),
                "json" => primary.with_extension("jsonc"),
                _ => return primary,
            };
            if alternate.exists() {
                return alternate;
            }
            primary
        }
    }
}

mod daemon {
    pub mod process {
        pub fn other_instance_may_be_running(_data_dir: &std::path::Path) -> bool {
            false
        }
        pub fn read_pid(_data_dir: &std::path::Path) -> Option<u32> {
            None
        }
        pub fn is_process_running(_pid: u32) -> bool {
            false
        }
        pub fn ancestor_pids() -> Vec<u32> {
            vec![]
        }
        pub fn terminate_process_group_async(_pid: i64, _grace: std::time::Duration) {}
        pub const KILL_GRACE: std::time::Duration = std::time::Duration::from_secs(0);
        pub fn resolve_port_pid(_port: u16) -> Option<u32> {
            None
        }
    }
    pub mod pid_truth {
        pub fn pid_file_is_live(
            _data_dir: &std::path::Path,
            _port: u16,
            _alive: &dyn Fn(u32) -> bool,
            _port_pid: &dyn Fn(u16) -> Option<u32>,
        ) -> Option<u32> {
            None
        }
    }
    pub mod db_runtime {
        /// Example stub: no dedicated runtime here, so spawn on the current one.
        pub fn handle() -> tokio::runtime::Handle {
            tokio::runtime::Handle::current()
        }
    }
}

mod system {
    pub fn boot_id() -> Option<String> {
        None
    }
    pub fn session_process_is_live(
        _pid: Option<i64>,
        _stored_boot_id: Option<&str>,
        _current_boot_id: Option<&str>,
    ) -> bool {
        false
    }
}

// Stubs for the skill sources `domain::prompt_catalog` reads: the example
// never builds a prompt catalog, so these only need to typecheck.
mod dynamic_skills {
    pub struct SkillListEntry {
        pub name: String,
    }

    pub struct SkillStore;

    impl SkillStore {
        pub fn from_config(
            _data_dir: &std::path::Path,
            _config: &crate::domain::canopy_config::SkillsConfig,
        ) -> Self {
            SkillStore
        }

        pub fn list_local(&self) -> Vec<SkillListEntry> {
            Vec::new()
        }
    }
}

mod skills_module {
    pub fn find_skill_instructions(_skill_dir: &std::path::Path) -> Option<std::path::PathBuf> {
        None
    }

    pub fn is_redirect_stub(_skill_dir: &std::path::Path) -> bool {
        false
    }
}

// Stub for `db::session_target`'s session-kind tag: the example never
// resolves a session target, so this only needs to typecheck.
mod sessions {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SessionKind {
        Agent,
        Terminal,
    }
}

// Stub for the legacy STUN URL `domain::config_pin` pins for
// already-configured installs: the example never pins a config, so this
// only needs to typecheck (the value is `peer_ice::LEGACY_STUN_URL`).
mod remote {
    pub mod peer_ice {
        pub const LEGACY_STUN_URL: &str = "stun:stun.l.google.com:19302";
    }
}

#[path = "../src/application/mod.rs"]
mod application;
#[path = "../src/db/mod.rs"]
mod db;
#[path = "../src/domain/mod.rs"]
mod domain;
#[path = "../src/rag/mod.rs"]
mod rag;

/// Example: Search the personal RAG for content about denoising metrics
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let home = dirs::home_dir().ok_or(anyhow::anyhow!("Could not find home directory"))?;
    let data_dir = home.join(".canopy");

    // Load config to get model
    let config = domain::canopy_config::CanopyConfig::load(&data_dir);
    let model = config.embeddings_model.trim();

    println!("🔍 RAG Search Example");
    println!("  Model: {}", model);

    // Get embedding dimensions
    let dimensions = rag::embedding_client::model_dimensions(model)
        .map_err(|e| anyhow::anyhow!("Invalid model: {}", e))?;
    println!("  Dimensions: {}", dimensions);

    // Create embedding client
    let client = rag::embedding_client::client_from_config(&config)?;

    // Embed the query (run in blocking task to avoid blocking async executor)
    let query = "métricas validar denoising resultados conclusiones metrics";
    println!("\n🔎 Query: \"{}\"", query);

    let query_vec: Vec<f32> = tokio::task::spawn_blocking({
        let q = query.to_string();
        move || client.embed(&q)
    })
    .await??;

    println!("✅ Query embedded: {} dims\n", query_vec.len());

    // Open vector store and search
    let store: rag::vector_store::VectorStore =
        rag::vector_store::VectorStore::new(dimensions, Some(config.rag_vector_cache_entries))
            .await?;
    let results: Vec<rag::vector_store::SearchResult> = store.search_similar(&query_vec, 5).await?;

    println!("📊 Top 5 results:\n");
    if results.is_empty() {
        println!("  (No results found)");
    } else {
        for (i, result) in results.iter().enumerate() {
            let filename = std::path::Path::new(&result.file_path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            let distance = result.distance.unwrap_or(0.0);

            println!("  [{}] {} (distance: {:.4})", i + 1, filename, distance);
            let content_len = result.content.len();
            let preview_len = content_len.min(150);
            println!("      Content: {}...\n", &result.content[..preview_len]);
        }
    }

    Ok(())
}
