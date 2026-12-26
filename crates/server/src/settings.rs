//! Community settings loaded from `custom/settings.toml`.
//!
//! The file is optional: with no file the defaults below keep the current
//! behaviour. Unknown keys and invalid values fail startup with the file path
//! in the message. Secrets never belong here; only public values are exposed.

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub community_name: String,
    pub logo: String,
    pub accent_color: String,
    pub language: String,
    pub public_address: String,
    pub registration: Registration,
    pub enabled_modules: Vec<String>,
    pub module_install: ModuleInstall,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            community_name: "muSnuS".to_string(),
            logo: String::new(),
            accent_color: String::new(),
            language: "en".to_string(),
            public_address: String::new(),
            registration: Registration::Open,
            enabled_modules: Vec::new(),
            module_install: ModuleInstall::Admin,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Registration {
    Open,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModuleInstall {
    /// Only admins may install modules (the safe default).
    Admin,
    /// Any valid key may install modules (trusted networks only).
    AnyUser,
}

impl Default for ModuleInstall {
    fn default() -> Self {
        Self::Admin
    }
}

impl Default for Registration {
    fn default() -> Self {
        Self::Open
    }
}

impl Settings {
    pub fn load(path: &Path) -> Result<Option<Self>, String> {
        if !path.exists() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let settings: Settings = toml::from_str(&text)
            .map_err(|e| format!("invalid settings in {}: {e}", path.display()))?;
        settings.validate()?;
        Ok(Some(settings))
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.community_name.trim().is_empty() {
            return Err("community_name must not be empty".to_string());
        }
        if self.language.trim().is_empty() {
            return Err("language must not be empty".to_string());
        }
        if !self.accent_color.is_empty()
            && !self
                .accent_color
                .starts_with('#')
                .then(|| self.accent_color.len() == 7)
                .unwrap_or(false)
        {
            return Err(format!(
                "accent_color must be a #rrggbb colour or empty, got {:?}",
                self.accent_color
            ));
        }
        for module in &self.enabled_modules {
            if module.trim().is_empty() {
                return Err("enabled_modules contains an empty name".to_string());
            }
        }
        Ok(())
    }

    /// Public values only: no API keys, tokens, or other secrets.
    pub fn public_json(&self) -> serde_json::Value {
        serde_json::json!({
            "community_name": self.community_name,
            "logo": self.logo,
            "accent_color": self.accent_color,
            "language": self.language,
            "public_address": self.public_address,
            "registration": self.registration,
            "enabled_modules": self.enabled_modules,
            "module_install": self.module_install,
        })
    }
}