use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const EMBEDDED_TABLES_YAML: &str = include_str!("../metadata/tables.yaml");
const EMBEDDED_JOINS_YAML: &str = include_str!("../metadata/joins.yaml");
const EMBEDDED_HANA_GUIDE_MD: &str = include_str!("../metadata/hana_sql_guide.md");
const EMBEDDED_ROLES_YAML: &str = include_str!("../metadata/roles.yaml");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TablesFile {
    pub tables: Vec<TableMetadata>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableMetadata {
    pub name: String,
    pub module: String,
    #[serde(default)]
    pub doc_type: Option<String>,
    pub description: String,
    #[serde(default)]
    pub primary_key: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub key_columns: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinsFile {
    pub patterns: Vec<JoinPattern>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinPattern {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub tables: Vec<String>,
    pub sql_snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RolesFile {
    pub roles: BTreeMap<String, RolePolicy>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RolePolicy {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub allowed_tables: Vec<String>,
    #[serde(default)]
    pub denied_tables: Vec<String>,
    #[serde(default)]
    pub denied_columns: Vec<String>,
    #[serde(default = "default_true")]
    pub allow_select_star: bool,
}

fn default_true() -> bool {
    true
}

impl RolePolicy {
    pub fn is_table_allowed(&self, table: &str) -> bool {
        let upper = table.trim().to_uppercase();
        if self
            .denied_tables
            .iter()
            .any(|t| t.eq_ignore_ascii_case(&upper))
        {
            return false;
        }
        if self.allowed_tables.is_empty() {
            return true;
        }
        self.allowed_tables
            .iter()
            .any(|t| t.eq_ignore_ascii_case(&upper))
    }

    pub fn is_column_denied(&self, col: &str) -> bool {
        let trimmed = col.trim();
        self.denied_columns
            .iter()
            .any(|c| c.eq_ignore_ascii_case(trimmed))
    }

    pub fn allows_wildcard(&self) -> bool {
        self.allow_select_star && self.denied_columns.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct B1Metadata {
    tables: BTreeMap<String, TableMetadata>,
    joins: Vec<JoinPattern>,
    roles: BTreeMap<String, RolePolicy>,
    hana_sql_guide: String,
}

impl B1Metadata {
    /// Load embedded SAP B1 metadata and optionally merge/override from an external directory.
    pub fn load(external_dir: Option<&Path>) -> Result<Self> {
        let mut tables = BTreeMap::new();
        let embedded_tables: TablesFile = serde_yaml::from_str(EMBEDDED_TABLES_YAML)
            .context("Failed to parse embedded metadata/tables.yaml")?;
        for table in embedded_tables.tables {
            tables.insert(table.name.to_uppercase(), table);
        }

        let embedded_joins: JoinsFile = serde_yaml::from_str(EMBEDDED_JOINS_YAML)
            .context("Failed to parse embedded metadata/joins.yaml")?;
        let mut joins = embedded_joins.patterns;

        let mut hana_sql_guide = EMBEDDED_HANA_GUIDE_MD.to_string();

        let embedded_roles: RolesFile = serde_yaml::from_str(EMBEDDED_ROLES_YAML)
            .context("Failed to parse embedded metadata/roles.yaml")?;
        let mut roles = embedded_roles.roles;

        if let Some(dir) = external_dir {
            let ext_tables_path = dir.join("tables.yaml");
            if ext_tables_path.exists() {
                let raw = fs::read_to_string(&ext_tables_path).with_context(|| {
                    format!("Failed to read external tables file: {}", ext_tables_path.display())
                })?;
                let ext: TablesFile = serde_yaml::from_str(&raw).with_context(|| {
                    format!("Failed to parse external tables YAML: {}", ext_tables_path.display())
                })?;
                for table in ext.tables {
                    tables.insert(table.name.to_uppercase(), table);
                }
            }

            let ext_joins_path = dir.join("joins.yaml");
            if ext_joins_path.exists() {
                let raw = fs::read_to_string(&ext_joins_path).with_context(|| {
                    format!("Failed to read external joins file: {}", ext_joins_path.display())
                })?;
                let ext: JoinsFile = serde_yaml::from_str(&raw).with_context(|| {
                    format!("Failed to parse external joins YAML: {}", ext_joins_path.display())
                })?;
                for pattern in ext.patterns {
                    if let Some(existing) = joins.iter_mut().find(|p| p.name == pattern.name) {
                        *existing = pattern;
                    } else {
                        joins.push(pattern);
                    }
                }
            }

            let ext_guide_path = dir.join("hana_sql_guide.md");
            if ext_guide_path.exists() {
                hana_sql_guide = fs::read_to_string(&ext_guide_path).with_context(|| {
                    format!("Failed to read external guide: {}", ext_guide_path.display())
                })?;
            }

            let ext_roles_path = dir.join("roles.yaml");
            if ext_roles_path.exists() {
                let raw = fs::read_to_string(&ext_roles_path).with_context(|| {
                    format!("Failed to read external roles file: {}", ext_roles_path.display())
                })?;
                let ext: RolesFile = serde_yaml::from_str(&raw).with_context(|| {
                    format!("Failed to parse external roles YAML: {}", ext_roles_path.display())
                })?;
                for (name, policy) in ext.roles {
                    roles.insert(name, policy);
                }
            }
        }

        Ok(Self {
            tables,
            joins,
            roles,
            hana_sql_guide,
        })
    }

    pub fn get_role(&self, name: &str) -> Option<&RolePolicy> {
        self.roles.get(name)
    }

    pub fn available_role_names(&self) -> Vec<String> {
        self.roles.keys().cloned().collect()
    }

    pub fn get_table(&self, name: &str) -> Option<&TableMetadata> {
        self.tables.get(&name.to_uppercase())
    }

    /// Search tables by keyword across table name, module, description, notes, and key columns.
    pub fn search_tables(&self, query: &str, module: Option<&str>) -> Vec<&TableMetadata> {
        let q = query.trim().to_lowercase();
        let mod_filter = module.map(|m| m.trim().to_lowercase());

        self.tables
            .values()
            .filter(|t| {
                if let Some(ref mf) = mod_filter {
                    if !mf.is_empty() && !t.module.to_lowercase().contains(mf) {
                        return false;
                    }
                }
                if q.is_empty() {
                    return true;
                }
                t.name.to_lowercase().contains(&q)
                    || t.module.to_lowercase().contains(&q)
                    || t.description.to_lowercase().contains(&q)
                    || t.notes
                        .as_deref()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&q)
                    || t.key_columns.iter().any(|(col, desc)| {
                        col.to_lowercase().contains(&q) || desc.to_lowercase().contains(&q)
                    })
            })
            .collect()
    }

    pub fn search_joins(&self, keyword: Option<&str>) -> Vec<&JoinPattern> {
        let q = keyword.unwrap_or("").trim().to_lowercase();
        if q.is_empty() {
            return self.joins.iter().collect();
        }
        self.joins
            .iter()
            .filter(|p| {
                p.name.to_lowercase().contains(&q)
                    || p.description.to_lowercase().contains(&q)
                    || p.tables.iter().any(|t| t.to_lowercase().contains(&q))
            })
            .collect()
    }

    pub fn hana_sql_guide(&self) -> &str {
        &self.hana_sql_guide
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_embedded_metadata() {
        let meta = B1Metadata::load(None).expect("embedded metadata should load");
        assert!(meta.get_table("OINV").is_some());
        assert!(meta.get_table("oinv").is_some());
        assert!(!meta.search_tables("invoice", None).is_empty());
        assert!(!meta.search_joins(Some("OINV")).is_empty());
        assert!(meta.hana_sql_guide().contains("SAP HANA"));
    }
}
