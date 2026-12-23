//! An image family's configuration schema version
//! (`GetImageFamily`'s `configSchemas`) for people: its launch rules, and
//! each field of the block with its type, whether it is required and its
//! description. The fields are the family's own, read from the response;
//! none is known here. Its `jsonSchema`, the same for machines, is in
//! `-o json`.

use serde_json::{Map, Value};

use super::text;

/// The message this renders.
pub(super) const MESSAGE: &str = "origincloud.compute.v1beta1.ConfigSchema";

/// How much each level is indented.
const STEP: usize = 2;

/// Appends the version `schema` to `out`, at `indent`.
pub(super) fn render(out: &mut String, schema: &Map<String, Value>, indent: usize) {
    if let Some(version) = schema.get("version").and_then(text::scalar) {
        line(out, indent, &format!("version  {version}"));
    }
    if let Some(rules) = schema.get("launchRules").and_then(Value::as_object) {
        if !rules.is_empty() {
            line(out, indent, "launchRules");
            let pad = rules.keys().map(|k| text::width(k)).max().unwrap_or(0);
            for (field, rule) in rules {
                let rule = text::scalar(rule).unwrap_or_else(|| rule.to_string());
                let padding = " ".repeat(pad - text::width(field));
                line(out, indent + STEP, &format!("{field}{padding}  {rule}"));
            }
        }
    }
    if let Some(all) = schema.get("fields").and_then(Value::as_array) {
        line(out, indent, "fields");
        fields(out, all, indent + STEP);
    }
}

/// Appends `text` as one line, safe for a terminal.
fn line(out: &mut String, indent: usize, text: &str) {
    out.push_str(&" ".repeat(indent));
    out.push_str(&text::one_line(text));
    out.push('\n');
}

fn fields(out: &mut String, all: &[Value], indent: usize) {
    for field in all {
        let name = field.get("name").and_then(Value::as_str).unwrap_or("?");
        let kind = field.get("type").unwrap_or(&Value::Null);
        let mut said = format!("{name}  {}", describe(kind));
        if field.get("required").and_then(Value::as_bool) == Some(true) {
            said.push_str(", required");
        }
        if let Some(default) = field.get("defaultValue") {
            said.push_str(&format!(", default {default}"));
        }
        line(out, indent, &said);
        let inner = indent + 2 * STEP;
        if let Some(description) = field.get("description").and_then(Value::as_str) {
            for part in description.lines() {
                line(out, inner, part);
            }
        }
        if let Some(object) = object_of(kind) {
            if let Some(nested) = object.get("fields").and_then(Value::as_array) {
                fields(out, nested, inner);
            }
            let groups = object.get("exclusiveGroups").and_then(Value::as_array);
            for group in groups.into_iter().flatten() {
                let name = group.get("name").and_then(Value::as_str).unwrap_or("?");
                let members = strings(group.get("fields")).join(", ");
                line(out, inner, &format!("exactly one of {name}: {members}"));
            }
        }
    }
}

/// The object type a type is, or a list's elements or a map's values are,
/// at any depth, whose fields are listed under the field.
fn object_of(kind: &Value) -> Option<&Value> {
    if let Some(object) = kind.get("objectType") {
        return Some(object);
    }
    let inner = kind
        .get("listType")
        .and_then(|l| l.get("element"))
        .or_else(|| kind.get("mapType").and_then(|m| m.get("value")))?;
    object_of(inner)
}

/// A type and its constraints, on one line.
fn describe(kind: &Value) -> String {
    let Some((name, of)) = kind.as_object().and_then(|k| k.iter().next()) else {
        return "?".to_owned();
    };
    let get = |key: &str| of.get(key).and_then(text::scalar);
    let mut said;
    match name.as_str() {
        "stringType" => {
            said = "string".to_owned();
            string_constraints(&mut said, of);
        }
        "secretOrStringType" => {
            said = "string or secret".to_owned();
            string_constraints(&mut said, of);
        }
        "integerType" => {
            said = "integer".to_owned();
            if let Some(min) = get("minimum") {
                said.push_str(&format!(", at least {min}"));
            }
            if let Some(max) = get("maximum") {
                said.push_str(&format!(", at most {max}"));
            }
        }
        "booleanType" => said = "boolean".to_owned(),
        "listType" => {
            let element = of.get("element").map(describe).unwrap_or_default();
            said = format!("list of ({element})");
            if let Some(max) = get("maxItems") {
                said.push_str(&format!(", at most {max} items"));
            }
            if let Some(unique) = get("uniqueField").filter(|u| !u.is_empty()) {
                said.push_str(&format!(", unique by {unique}"));
            }
        }
        "mapType" => {
            let value = of.get("value").map(describe).unwrap_or_default();
            said = format!("map of ({value})");
            if let Some(format) = get("keyFormat") {
                said.push_str(&format!(", keys {format}"));
            }
            if let Some(max) = get("maxEntries") {
                said.push_str(&format!(", at most {max} entries"));
            }
        }
        "objectType" => said = "object".to_owned(),
        "referenceType" => {
            said = match get("kind") {
                Some(kind) => format!("reference to {kind}"),
                None => "reference".to_owned(),
            };
        }
        // A type this version of the CLI doesn't know, as the API sent it.
        other => said = format!("{other} {of}"),
    }
    said
}

fn string_constraints(said: &mut String, of: &Value) {
    if let Some(format) = of.get("format").and_then(text::scalar) {
        said.push_str(&format!(" ({format})"));
    }
    if let Some(max) = of.get("maxLength").and_then(text::scalar) {
        said.push_str(&format!(", at most {max} characters"));
    }
    let values = strings(of.get("enumValues"));
    if !values.is_empty() {
        said.push_str(&format!(", one of {}", values.join(", ")));
    }
    let refused = strings(of.get("refusedPrefixes"));
    if !refused.is_empty() {
        said.push_str(&format!(", not under {}", refused.join(", ")));
    }
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(text::scalar)
        .collect()
}
