//! A configuration block given as data: a field that is any JSON object,
//! whose keys are not the API's (`image_config`, whose fields each image
//! family declares), from a file (`--{flag}-file`) and `KEY.PATH=VALUE`
//! settings applied over it (`--{flag}`).

use anyhow::{anyhow, bail, Context as _};
use origincloud_core::protobuf::Struct;
use prost_reflect::{Kind, MessageDescriptor};
use serde::de::DeserializeSeed;
use serde_json::{Map, Value};

use super::nested::NoDuplicates;
use super::runtime::read_bytes_file;

/// The block `--{flag}-file` and `--{flag}` give, or `None` when neither is
/// given. The file is JSON or YAML holding an object; each setting is
/// applied over it in the order given, its value read as JSON when it parses
/// as JSON, else as a string. Every refusal names its flag.
pub fn config_block(
    flag: &str,
    file: Option<&str>,
    settings: &[String],
) -> anyhow::Result<Option<Struct>> {
    if file.is_none() && settings.is_empty() {
        return Ok(None);
    }
    let mut block = match file {
        Some(path) => read_object(path).map_err(|e| anyhow!("--{flag}-file {path}: {e:#}"))?,
        None => Map::new(),
    };
    for setting in settings {
        set(&mut block, setting).map_err(|e| anyhow!("--{flag} {setting}: {e:#}"))?;
    }
    serde_json::from_value(Value::Object(block))
        .map(Some)
        .map_err(|e| anyhow!("--{flag}: {e}"))
}

/// `current`, the message the flags of `source` built, with `block` in the
/// field `slot` names. Refused when `source` set the field too.
pub fn with_config_block<T: Default>(
    current: Option<T>,
    block: Option<Struct>,
    slot: impl FnOnce(&mut T) -> &mut Option<Struct>,
    flag: &str,
    field: &str,
    source: &str,
) -> anyhow::Result<Option<T>> {
    let Some(block) = block else {
        return Ok(current);
    };
    let mut message = current.unwrap_or_default();
    let slot = slot(&mut message);
    if slot.is_some() {
        bail!(
            "--{flag}-file and --{flag} can't be combined with `{field}` given through \
             {source} or {source}-json: give the block one way"
        );
    }
    *slot = Some(block);
    Ok(Some(message))
}

/// Writes the whole numbers of every `Struct` and `Value` in `value`, the
/// JSON of a `message`, without a fraction, as the API sends them: the SDK
/// holds each as a double, which would print `80` as `80.0`.
pub fn whole_numbers(value: &mut Value, message: &MessageDescriptor) {
    let Value::Object(fields) = value else {
        return;
    };
    for (key, value) in fields {
        let field = message
            .get_field_by_json_name(key)
            .or_else(|| message.get_field_by_name(key));
        let Some(Kind::Message(inner)) = field.map(|f| f.kind()) else {
            continue;
        };
        let items = match value {
            Value::Array(items) => items.iter_mut().collect(),
            value => vec![value],
        };
        for item in items {
            match inner.full_name() {
                "google.protobuf.Struct" | "google.protobuf.Value" => whole(item),
                _ => whole_numbers(item, &inner),
            }
        }
    }
}

/// [`whole_numbers`] of free-form JSON.
fn whole(value: &mut Value) {
    /// The greatest whole number a double holds exactly.
    const EXACT: f64 = 9_007_199_254_740_991.0;
    match value {
        Value::Number(n) if n.is_f64() => {
            if let Some(f) = n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() <= EXACT) {
                *value = Value::from(f as i64);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(whole),
        Value::Object(fields) => fields.values_mut().for_each(whole),
        _ => {}
    }
}

fn read_object(path: &str) -> anyhow::Result<Map<String, Value>> {
    let text = String::from_utf8(read_bytes_file(path)?).context("not UTF-8 text")?;
    // JSON first, whose errors and numbers are JSON's own; anything else is
    // read as YAML. A key given twice is refused in both, rather than the
    // last one winning.
    let value: Value = if serde_json::from_str::<serde::de::IgnoredAny>(&text).is_ok() {
        NoDuplicates::default().deserialize(&mut serde_json::Deserializer::from_str(&text))?;
        serde_json::from_str(&text)?
    } else {
        NoDuplicates::default()
            .deserialize(yaml_serde::Deserializer::from_str(&text))
            .context("not JSON or YAML")?;
        yaml_serde::from_str(&text).context("not JSON or YAML")?
    };
    match value {
        Value::Object(object) => Ok(object),
        _ => bail!("holds no object: the block is keys and values at the top"),
    }
}

/// Applies `key.path=value` to `block`, creating the objects on the way.
fn set(block: &mut Map<String, Value>, setting: &str) -> anyhow::Result<()> {
    let (path, value) = setting
        .split_once('=')
        .ok_or_else(|| anyhow!("isn't KEY.PATH=VALUE"))?;
    let keys: Vec<&str> = path.split('.').collect();
    if keys.iter().any(|k| k.is_empty()) {
        bail!("has an empty key in its path");
    }
    let value = serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.to_owned()));
    let (last, steps) = keys.split_last().expect("split gives one");
    let mut at = block;
    for (i, key) in steps.iter().enumerate() {
        at = at
            .entry(*key)
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or_else(|| anyhow!("{} isn't an object", keys[..=i].join(".")))?;
    }
    at.insert((*last).to_owned(), value);
    Ok(())
}
