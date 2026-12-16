use mimvox_engine_client::path::FullPath;
use mimvox_engine_client::{EngineConfig, find_resources};
use serde_json::Value;

use crate::licence::quoted;

/// For the commands, which run no engine: by what setup wrote down. `None` too when that cannot be read.
pub fn missing_in_setup(data_dir: &FullPath) -> Option<String> {
    let runtime = EngineConfig::discover_in(Some(data_dir.clone())).ok()?.runtime_toml.read_to_string().ok()?;
    let runtime: toml::Table = runtime.parse().ok()?;
    let installed = runtime.get("setup")?.get("components")?.as_array()?;
    let allowed = mimvox_api::commercial_voice_models();
    let found = installed.iter().filter_map(toml::Value::as_str).any(|c| allowed.iter().any(|a| a == c));
    (!found).then(|| advice(&allowed, &[], data_dir))
}

pub fn missing_in_hello(hello: &Value, data_dir: &FullPath) -> Option<String> {
    if hello["commercial"] != true || !hello["speech_models"].as_array()?.is_empty() {
        return None;
    }
    let allowed = mimvox_api::commercial_voice_models();
    let off = hello["components_off"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let off: Vec<&str> = off.filter(|c| allowed.iter().any(|a| a == c)).collect();
    Some(advice(&allowed, &off, data_dir))
}

fn advice(allowed: &[String], off: &[&str], data_dir: &FullPath) -> String {
    let first = allowed.first().map_or("", String::as_str);
    let way = if !off.is_empty() {
        format!(
            "Installed but turned off: {}. Turn one on with the API method components.set, then restart the server.",
            off.join(", ")
        )
    } else if let Ok(parts) = std::env::var("MIMVOX_COMPONENTS") {
        // Only the Docker image sets it, and its entrypoint installs what it lists.
        format!(
            "To add one, list it in compose.yaml, for example MIMVOX_COMPONENTS: {parts},{first}, and run docker \
             compose up -d."
        )
    } else {
        let windows = cfg!(windows);
        let script = find_resources().map(|r| r.join("tools/setup/setup.py").display().to_string());
        format!(
            "To add one, stop the server and run, for example: {} {} --data-dir {} --yes --skip-toolchain --add \
             {first}",
            if windows { "python" } else { "python3" },
            quoted(script.as_deref().unwrap_or("tools/setup/setup.py"), windows),
            quoted(&data_dir.display().to_string(), windows),
        )
    };
    format!(
        "warning: there is no voice model that Commercial mode can use, so it cannot speak text. It can use: {}. {way}",
        allowed.join(", ")
    )
}
