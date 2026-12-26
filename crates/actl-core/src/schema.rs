//! Validation of a message against one definition of an official schema file.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use jsonschema::Validator;
use serde_json::{Value, json};

/// How many problems one message can report.
const MAX_PROBLEMS: usize = 5;

/// The definitions of one schema file. Validators are built on first use.
pub struct SchemaSet {
    root: Value,
    key: &'static str,
    ready: Mutex<HashMap<String, Arc<Validator>>>,
}

impl SchemaSet {
    /// Reads a schema file that is part of the program.
    pub fn new(text: &str) -> Self {
        Self::from_value(serde_json::from_str(text).expect("a schema file is JSON"))
    }

    pub fn from_value(root: Value) -> Self {
        let key = if root.get("$defs").is_some() { "$defs" } else { "definitions" };
        Self { root, key, ready: Mutex::default() }
    }

    pub fn has(&self, name: &str) -> bool {
        self.root[self.key].get(name).is_some()
    }

    /// Returns the problems of `value` as the definition `name`. The list is
    /// empty where the value is valid.
    pub fn problems(&self, name: &str, value: &Value) -> Vec<String> {
        self.validator(name)
            .iter_errors(value)
            .take(MAX_PROBLEMS)
            .map(|error| {
                let path = error.instance_path().to_string();
                let place = if path.is_empty() { "the message" } else { &path };
                let mut text = error.to_string();
                if text.len() > 300 {
                    let end = (0..=300).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
                    text.truncate(end);
                    text.push('…');
                }
                format!("{place}: {text}")
            })
            .collect()
    }

    fn validator(&self, name: &str) -> Arc<Validator> {
        let mut ready = self.ready.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = ready.get(name) {
            return found.clone();
        }
        assert!(self.has(name), "the schema has no definition `{name}`");
        let mut schema = json!({ "$ref": format!("#/{}/{}", self.key, name.replace(' ', "%20")) });
        schema["$schema"] = self.root["$schema"].clone();
        schema[self.key] = self.root[self.key].clone();
        let validator = jsonschema::options()
            .build(&schema)
            .unwrap_or_else(|e| panic!("the schema of `{name}` does not build: {e}"));
        let validator = Arc::new(validator);
        ready.insert(name.to_owned(), validator.clone());
        validator
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_problem_names_the_place() {
        let set = SchemaSet::from_value(json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$defs": {
                "Outer Part": { "properties": { "in": { "$ref": "#/$defs/Inner" } } },
                "Inner": { "type": "object", "required": ["id"] }
            }
        }));
        assert!(set.problems("Outer Part", &json!({ "in": { "id": 1 } })).is_empty());
        let problems = set.problems("Outer Part", &json!({ "in": {} }));
        assert_eq!(problems.len(), 1);
        assert!(problems[0].starts_with("/in: "), "{problems:?}");
    }
}
