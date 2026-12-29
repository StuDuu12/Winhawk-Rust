use crate::models::{
    ModMetadata, ParsedModSource, SettingKind, SettingOption, SettingSchema, SettingValue,
};
use anyhow::{Context, Result};
use serde_yaml::Value;
use std::collections::BTreeMap;

/// Parse a `.wh.cpp` source string into metadata, README markdown, and YAML settings schema.
pub fn parse_mod_source(source: &str) -> ParsedModSource {
    let metadata = parse_metadata_block(source);
    let readme = extract_comment_block(source, "// ==WindhawkModReadme==", "// ==/WindhawkModReadme==")
        .unwrap_or_default();
    let raw_settings_yaml =
        extract_comment_block(source, "// ==WindhawkModSettings==", "// ==/WindhawkModSettings==")
            .unwrap_or_default();

    let settings_schema = if raw_settings_yaml.trim().is_empty() {
        Vec::new()
    } else {
        parse_settings_yaml(&raw_settings_yaml).unwrap_or_default()
    };

    ParsedModSource {
        metadata,
        readme,
        settings_schema,
        raw_settings_yaml,
    }
}

/// Parse only the `// ==WindhawkMod==` metadata block.
pub fn parse_metadata_block(source: &str) -> ModMetadata {
    let mut meta = ModMetadata::default();
    let mut in_block = false;

    for raw_line in source.lines() {
        let line = raw_line.trim();
        if line == "// ==WindhawkMod==" {
            in_block = true;
            continue;
        }
        if line == "// ==/WindhawkMod==" {
            break;
        }
        if !in_block {
            continue;
        }
        if let Some(rest) = line.strip_prefix("//") {
            let rest = rest.trim();
            if let Some(after_at) = rest.strip_prefix('@') {
                // Split into key and value (first whitespace separates key and value).
                let mut parts = after_at.splitn(2, char::is_whitespace);
                let key = parts.next().unwrap_or("").trim();
                let val = parts.next().unwrap_or("").trim();
                if val.is_empty() {
                    continue;
                }
                // Ignore localized keys like @name:zh-CN, @description:uk-UA
                if key.contains(':') {
                    continue;
                }
                match key {
                    "id" => meta.id = val.to_string(),
                    "name" => meta.name = val.to_string(),
                    "description" => meta.description = val.to_string(),
                    "version" => meta.version = val.to_string(),
                    "author" => meta.author = val.to_string(),
                    "github" => meta.github = Some(val.to_string()),
                    "twitter" => meta.twitter = Some(val.to_string()),
                    "homepage" => meta.homepage = Some(val.to_string()),
                    "include" => meta.include.push(val.to_string()),
                    "exclude" => meta.exclude.push(val.to_string()),
                    "architecture" => meta.architecture.push(val.to_string()),
                    "compilerOptions" => meta.compiler_options = Some(val.to_string()),
                    "license" => meta.license = Some(val.to_string()),
                    "donateUrl" => meta.donate_url = Some(val.to_string()),
                    _ => {}
                }
            }
        }
    }

    meta
}

/// Extract the text inside `/* ... */` between `start_marker` and `end_marker`.
fn extract_comment_block(source: &str, start_marker: &str, end_marker: &str) -> Option<String> {
    let start_idx = source.find(start_marker)?;
    let after_start = &source[start_idx + start_marker.len()..];
    let end_idx = after_start.find(end_marker)?;
    let block = after_start[..end_idx].trim();

    let inner = block
        .strip_prefix("/*")
        .unwrap_or(block)
        .strip_suffix("*/")
        .unwrap_or(block);

    // Strip a single leading/trailing newline for clean markdown/YAML.
    let trimmed = inner
        .strip_prefix("\r\n")
        .or_else(|| inner.strip_prefix('\n'))
        .unwrap_or(inner);
    let trimmed = trimmed
        .strip_suffix("\r\n")
        .or_else(|| trimmed.strip_suffix('\n'))
        .unwrap_or(trimmed);

    Some(trimmed.to_string())
}

/// Parse Windhawk's YAML settings schema (`// ==WindhawkModSettings==`).
pub fn parse_settings_yaml(yaml_str: &str) -> Result<Vec<SettingSchema>> {
    let val: Value = serde_yaml::from_str(yaml_str).context("Failed to parse WindhawkModSettings YAML")?;
    match val {
        Value::Sequence(seq) => Ok(parse_schema_list(&seq)),
        Value::Null => Ok(Vec::new()),
        _ => Ok(Vec::new()),
    }
}

fn parse_schema_list(seq: &[Value]) -> Vec<SettingSchema> {
    let mut result = Vec::new();
    for item in seq {
        if let Some(schema) = parse_schema_item(item) {
            result.push(schema);
        }
    }
    result
}

fn parse_schema_item(item: &Value) -> Option<SettingSchema> {
    let map = item.as_mapping()?;

    // Find the first key that does NOT start with `$` — that is the setting key and default value.
    let mut setting_key: Option<String> = None;
    let mut default_val: Option<&Value> = None;
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut options: Vec<SettingOption> = Vec::new();

    for (k, v) in map {
        let k_str = k.as_str()?;
        if k_str == "$name" {
            name = v.as_str().map(|s| s.to_string());
        } else if k_str == "$description" {
            description = v.as_str().map(|s| s.trim().to_string());
        } else if k_str == "$options" {
            if let Some(opt_seq) = v.as_sequence() {
                for opt in opt_seq {
                    if let Some(opt_map) = opt.as_mapping() {
                        if let Some((ok, ov)) = opt_map.iter().next() {
                            let val_str = yaml_scalar_to_string(ok);
                            let label_str = ov
                                .as_str()
                                .map(|s| s.to_string())
                                .unwrap_or_else(|| val_str.clone());
                            options.push(SettingOption {
                                value: val_str,
                                label: label_str,
                            });
                        }
                    } else {
                        let s = yaml_scalar_to_string(opt);
                        options.push(SettingOption {
                            value: s.clone(),
                            label: s,
                        });
                    }
                }
            }
        } else if k_str.starts_with('$') {
            // Localized metadata ($name:zh-CN, $description:uk-UA, etc.) — ignore.
            continue;
        } else if setting_key.is_none() {
            setting_key = Some(k_str.to_string());
            default_val = Some(v);
        }
    }

    let key = setting_key?;
    let default_val = default_val?;
    let display_name = name.unwrap_or_else(|| key.clone());

    let kind = classify_setting_kind(default_val, options);

    Some(SettingSchema {
        key,
        name: display_name,
        description,
        kind,
    })
}

fn classify_setting_kind(val: &Value, options: Vec<SettingOption>) -> SettingKind {
    if !options.is_empty() {
        return SettingKind::Select {
            default: yaml_scalar_to_string(val),
            options,
        };
    }

    match val {
        Value::Bool(b) => SettingKind::Bool { default: *b },
        Value::Number(n) => {
            let i = n
                .as_i64()
                .or_else(|| n.as_u64().map(|u| u as i64))
                .or_else(|| n.as_f64().map(|f| f as i64))
                .unwrap_or(0);
            SettingKind::Int { default: i }
        }
        Value::String(s) => SettingKind::String { default: s.clone() },
        Value::Sequence(seq) => {
            if seq.is_empty() {
                return SettingKind::StringArray {
                    default: Vec::new(),
                };
            }
            // Check what kind of sequence this is:
            // 1. Sequence of sequences -> ObjectArray (e.g. `controlStyles: [ [ {target: ""}, {styles: [""]} ] ]`)
            if seq[0].is_sequence() {
                let default: Vec<Vec<SettingSchema>> = seq
                    .iter()
                    .filter_map(|entry| entry.as_sequence())
                    .map(|inner| parse_schema_list(inner))
                    .collect();
                return SettingKind::ObjectArray {
                    item_fields: default.first().cloned().unwrap_or_default(),
                    default,
                };
            }
            // 2. Sequence of mappings -> nested Object (e.g. `scrollAnywhereKeys: [ {shift: false}, {ctrl: false} ]`)
            if seq[0].is_mapping() {
                let fields = parse_schema_list(seq);
                return SettingKind::Object { fields };
            }
            // 3. Sequence of numbers -> IntArray
            if seq.iter().all(|v| v.is_number()) {
                let default = seq
                    .iter()
                    .filter_map(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
                    .collect();
                return SettingKind::IntArray { default };
            }
            // 4. Default: StringArray
            let default = seq.iter().map(yaml_scalar_to_string).collect();
            SettingKind::StringArray { default }
        }
        _ => SettingKind::String {
            default: yaml_scalar_to_string(val),
        },
    }
}

fn yaml_scalar_to_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => String::new(),
    }
}

pub fn join_path(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_string()
    } else {
        format!("{}.{}", prefix, key)
    }
}

/// Flatten the schema defaults into the registry value names Windhawk mods read
/// (`key`, `parent.child`, `list[0]`, `list[0].child`).
pub fn populate_defaults(
    prefix: &str,
    schema: &[SettingSchema],
    out: &mut BTreeMap<String, SettingValue>,
) {
    for item in schema {
        let full_key = join_path(prefix, &item.key);
        match &item.kind {
            SettingKind::Bool { default } => {
                out.insert(full_key, SettingValue::Dword(if *default { 1 } else { 0 }));
            }
            SettingKind::Int { default } => {
                out.insert(full_key, SettingValue::Dword(*default as u32));
            }
            SettingKind::String { default } | SettingKind::Select { default, .. } => {
                out.insert(full_key, SettingValue::String(default.clone()));
            }
            SettingKind::StringArray { default } => {
                for (i, s) in default.iter().enumerate() {
                    out.insert(format!("{}[{}]", full_key, i), SettingValue::String(s.clone()));
                }
            }
            SettingKind::IntArray { default } => {
                for (i, n) in default.iter().enumerate() {
                    out.insert(format!("{}[{}]", full_key, i), SettingValue::Dword(*n as u32));
                }
            }
            SettingKind::Object { fields } => {
                populate_defaults(&full_key, fields, out);
            }
            SettingKind::ObjectArray { default, .. } => {
                for (i, fields) in default.iter().enumerate() {
                    populate_defaults(&format!("{}[{}]", full_key, i), fields, out);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_sample_mod() {
        let sample = r#"
// ==WindhawkMod==
// @id              demo-mod
// @name            Demo Mod
// @name:zh-CN      演示模块
// @description     A demo mod
// @version         1.2.3
// @author          tester
// @github          https://github.com/tester
// @include         explorer.exe
// @include         notepad.exe
// @architecture    x86-64
// @compilerOptions -luser32 -lole32
// ==/WindhawkMod==

// ==WindhawkModReadme==
/*
# Demo Mod
Hello world!
*/
// ==/WindhawkModReadme==

// ==WindhawkModSettings==
/*
- enabledFlag: true
  $name: Enable Feature
  $description: Turns on the feature
- count: 42
  $name: Count
- mode: fast
  $name: Mode
  $options:
  - fast: Fast Mode
  - slow: Slow Mode
- tags: ["a", "b"]
  $name: Tags
- nested:
  - subA: false
    $name: Sub A
  - subB: "hi"
    $name: Sub B
  $name: Nested Group
- items:
  - - target: ""
      $name: Target
    - styles: [""]
      $name: Styles
  $name: Items
*/
// ==/WindhawkModSettings==
"#;
        let parsed = parse_mod_source(sample);
        assert_eq!(parsed.metadata.id, "demo-mod");
        assert_eq!(parsed.metadata.name, "Demo Mod");
        assert_eq!(parsed.metadata.version, "1.2.3");
        assert_eq!(parsed.metadata.include, vec!["explorer.exe", "notepad.exe"]);
        assert_eq!(parsed.metadata.architecture, vec!["x86-64"]);
        assert_eq!(
            parsed.metadata.compiler_options.as_deref(),
            Some("-luser32 -lole32")
        );
        assert!(parsed.readme.contains("# Demo Mod"));
        assert_eq!(parsed.settings_schema.len(), 6);
        assert!(matches!(
            parsed.settings_schema[0].kind,
            SettingKind::Bool { default: true }
        ));
        assert!(matches!(
            parsed.settings_schema[1].kind,
            SettingKind::Int { default: 42 }
        ));
        assert!(matches!(
            parsed.settings_schema[2].kind,
            SettingKind::Select { .. }
        ));
        assert!(matches!(
            parsed.settings_schema[3].kind,
            SettingKind::StringArray { .. }
        ));
        assert!(matches!(
            parsed.settings_schema[4].kind,
            SettingKind::Object { .. }
        ));
        assert!(matches!(
            parsed.settings_schema[5].kind,
            SettingKind::ObjectArray { .. }
        ));

        let mut defaults = BTreeMap::new();
        populate_defaults("", &parsed.settings_schema, &mut defaults);
        let text = |s: &str| SettingValue::String(s.to_string());
        let expected = BTreeMap::from([
            ("enabledFlag".to_string(), SettingValue::Dword(1)),
            ("count".to_string(), SettingValue::Dword(42)),
            ("mode".to_string(), text("fast")),
            ("tags[0]".to_string(), text("a")),
            ("tags[1]".to_string(), text("b")),
            ("nested.subA".to_string(), SettingValue::Dword(0)),
            ("nested.subB".to_string(), text("hi")),
            ("items[0].target".to_string(), text("")),
            ("items[0].styles[0]".to_string(), text("")),
        ]);
        assert_eq!(defaults, expected);
    }
}
