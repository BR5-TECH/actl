//! Reads JSON that another program sent.
//!
//! A few bytes such as `[0,0,0]` become many values in memory, so the length of
//! a text alone does not limit what it costs. This reader also limits the number
//! of values. The depth has the limit of `serde_json`, which is 128.

use std::cell::Cell;
use std::fmt;

use serde::Deserializer;
use serde::de::{DeserializeSeed, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

/// The longest text that the reader takes.
pub const MAX_BYTES: usize = 64 * 1024 * 1024;

/// How many values one text can hold. A name of a field counts as one.
const MAX_VALUES: usize = 1_000_000;

/// Reads one JSON value, and nothing after it. The error says what is wrong.
pub fn read(bytes: &[u8]) -> Result<Value, String> {
    read_within(bytes, MAX_BYTES, MAX_VALUES)
}

fn read_within(bytes: &[u8], max_bytes: usize, max_values: usize) -> Result<Value, String> {
    if bytes.len() > max_bytes {
        return Err(format!("the text has more than {max_bytes} bytes"));
    }
    let left = Cell::new(max_values);
    let mut reader = serde_json::Deserializer::from_slice(bytes);
    let value = Bounded { left: &left }.deserialize(&mut reader).map_err(|e| e.to_string())?;
    reader.end().map_err(|e| e.to_string())?;
    Ok(value)
}

/// Builds a value and counts each part of it before it takes memory.
#[derive(Clone, Copy)]
struct Bounded<'a> {
    left: &'a Cell<usize>,
}

impl Bounded<'_> {
    fn count<E: Error>(self) -> Result<(), E> {
        let left = self.left.get().checked_sub(1);
        self.left.set(left.ok_or_else(|| E::custom("the text holds too many values"))?);
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for Bounded<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<Value, D::Error> {
        self.count()?;
        from.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Bounded<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(Number::from_f64(value).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_string<E>(self, value: String) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut from: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = from.next_element_seed(self)? {
            items.push(item);
        }
        Ok(items.into())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut from: A) -> Result<Value, A::Error> {
        let mut fields = Map::new();
        while let Some(name) = from.next_key::<String>()? {
            self.count()?;
            fields.insert(name, from.next_value_seed(self)?);
        }
        Ok(fields.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_gives_the_same_value_as_serde_json() {
        let texts = [
            "null",
            "true",
            "-7",
            "18446744073709551615",
            "1.5e3",
            r#""a\u00e9\n""#,
            r#" {"b":[1,{"a":null}],"a":"x","b":2} "#,
            "",
            "{",
            "[1,]",
            "1 2",
            "nul",
            "\"\u{1}\"",
        ];
        for text in texts {
            // The text of the value also shows the order of the fields.
            let expected = serde_json::from_str::<Value>(text).ok().map(|v| v.to_string());
            assert_eq!(read(text.as_bytes()).ok().map(|v| v.to_string()), expected, "{text:?}");
        }
        assert!(read(b"\"\xff\"").is_err());
        // The depth has a limit too, so a text cannot use the whole stack.
        let deep = "[".repeat(100_000);
        assert!(read(deep.as_bytes()).unwrap_err().contains("recursion limit"));
    }

    #[test]
    fn a_text_has_a_limit_of_bytes_and_of_values() {
        // Each text has four values: a list or an object counts, and so does the
        // name of a field.
        for text in ["[1,2,3]", r#"{"a":[1]}"#, "[[],[],{}]"] {
            let read = |bytes, values| read_within(text.as_bytes(), bytes, values);
            assert!(read(text.len(), 4).is_ok(), "{text}");
            assert!(read(text.len(), 3).unwrap_err().contains("too many values"), "{text}");
            assert!(read(text.len() - 1, 4).unwrap_err().contains("bytes"), "{text}");
        }
        let many = format!("[{}0]", "0,".repeat(MAX_VALUES));
        assert!(read(many.as_bytes()).unwrap_err().contains("too many values"));
    }
}
