//! Serde helpers: JSON values to engine types with the offending path in the error, and the variant names of an
//! enum as its own `Deserialize` impl declares them.

use std::fmt;

use serde::de::{self, DeserializeOwned, DeserializeSeed, Visitor};
use serde::{forward_to_deserialize_any, Serialize};
use serde_json::Value;

/// `T` from `v` exactly as `serde_json::from_value` would; an error names the path below `path` where it occurred
/// (`"rules.garbage.speed: invalid type: string \"x\", expected u16"`).
pub fn parse<T: DeserializeOwned>(v: &Value, path: &str) -> Result<T, String> {
    T::deserialize(v).map_err(|e| {
        // Second pass only to locate the error; its result is used only if it agrees that `v` is invalid.
        match T::deserialize(Tracked {
            v,
            path: path.to_string(),
        }) {
            Err(t) => t.to_string(),
            Ok(_) => at(path, &e.to_string()),
        }
    })
}

/// `parse` for configuration values (rules, controls, handling, profiles, weights): an array where `T` has a struct
/// is refused too. serde reads a struct from the sequence of its fields as well, so `[]` would be every default; a
/// configuration file is made of objects.
pub fn parse_config<T: DeserializeOwned + Serialize>(v: &Value, path: &str) -> Result<T, String> {
    let t: T = parse(v, path)?;
    let back = serde_json::to_value(&t).map_err(|e| at(path, &e.to_string()))?;
    objects_only(v, &back, path)?;
    Ok(t)
}

/// An error at the first array of `given` where `read` (the value it was read as, serialized back) has an object.
pub fn objects_only(given: &Value, read: &Value, path: &str) -> Result<(), String> {
    match (given, read) {
        (Value::Array(_), Value::Object(_)) => {
            Err(at(path, "invalid type: sequence, expected an object"))
        }
        (Value::Object(g), Value::Object(r)) => g.iter().try_for_each(|(k, x)| match r.get(k) {
            Some(y) => objects_only(x, y, &child(path, k)),
            None => Ok(()),
        }),
        (Value::Array(g), Value::Array(r)) => g
            .iter()
            .zip(r)
            .enumerate()
            .try_for_each(|(i, (x, y))| objects_only(x, y, &format!("{path}[{i}]"))),
        _ => Ok(()),
    }
}

fn at(path: &str, msg: &str) -> String {
    if path.is_empty() {
        msg.to_string()
    } else {
        format!("{path}: {msg}")
    }
}

/// The serde names of `T`'s variants, read from the `deserialize_enum` call of its derived impl (empty if `T` is
/// not an externally tagged enum). Aliases are dropped: a name is kept unless it deserializes to a unit variant
/// that serializes under another name.
pub fn variants<T: DeserializeOwned + Serialize>() -> Vec<&'static str> {
    let mut probe = Probe(&[]);
    let _ = T::deserialize(&mut probe);
    probe
        .0
        .iter()
        .copied()
        .filter(
            |&name| match serde_json::from_value::<T>(Value::from(name)) {
                Ok(v) => serde_json::to_value(v).is_ok_and(|s| s == name),
                Err(_) => true,
            },
        )
        .collect()
}

struct Probe(&'static [&'static str]);

impl<'de> de::Deserializer<'de> for &mut Probe {
    type Error = de::value::Error;

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
        Err(de::Error::custom("not an enum"))
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        variants: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, Self::Error> {
        self.0 = variants;
        Err(de::Error::custom("probed"))
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf option unit
        unit_struct newtype_struct seq tuple tuple_struct map struct identifier ignored_any
    }
}

/// An error with the path of the value it was raised for (set by the innermost `Tracked` it passes through).
#[derive(Debug)]
struct PathError {
    path: Option<String>,
    msg: String,
}

impl PathError {
    fn at(mut self, path: &str) -> Self {
        self.path.get_or_insert_with(|| path.to_string());
        self
    }
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&at(self.path.as_deref().unwrap_or(""), &self.msg))
    }
}

impl std::error::Error for PathError {}

impl de::Error for PathError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        PathError {
            path: None,
            msg: msg.to_string(),
        }
    }
}

fn child(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

/// A `serde_json::Value` deserializer that knows where it is.
struct Tracked<'a> {
    v: &'a Value,
    path: String,
}

impl<'de> Tracked<'de> {
    fn any<V: Visitor<'de>>(&self, visitor: V) -> Result<V::Value, PathError> {
        match self.v {
            Value::Null => visitor.visit_unit(),
            Value::Bool(b) => visitor.visit_bool(*b),
            Value::Number(n) => {
                if let Some(u) = n.as_u64() {
                    visitor.visit_u64(u)
                } else if let Some(i) = n.as_i64() {
                    visitor.visit_i64(i)
                } else {
                    visitor.visit_f64(n.as_f64().unwrap_or(f64::NAN))
                }
            }
            Value::String(s) => visitor.visit_borrowed_str(s),
            Value::Array(a) => {
                let mut seq = Seq {
                    items: a.iter().enumerate(),
                    path: &self.path,
                };
                let out = visitor.visit_seq(&mut seq)?;
                match seq.items.len() {
                    0 => Ok(out),
                    left => Err(de::Error::invalid_length(
                        a.len(),
                        &format!("{} fewer elements", a.len() - left).as_str(),
                    )),
                }
            }
            Value::Object(m) => visitor.visit_map(Entries {
                items: m.iter(),
                value: None,
                path: &self.path,
            }),
        }
    }
}

impl<'de> de::Deserializer<'de> for Tracked<'de> {
    type Error = PathError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, PathError> {
        self.any(visitor).map_err(|e| e.at(&self.path))
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, PathError> {
        let r = match self.v {
            Value::Null => visitor.visit_none(),
            _ => visitor.visit_some(Tracked {
                v: self.v,
                path: self.path.clone(),
            }),
        };
        r.map_err(|e| e.at(&self.path))
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, PathError> {
        let path = self.path.clone();
        visitor.visit_newtype_struct(self).map_err(|e| e.at(&path))
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, PathError> {
        let r = match self.v {
            Value::String(s) => visitor.visit_enum(Variant {
                name: s,
                value: None,
                path: &self.path,
            }),
            Value::Object(m) if m.len() == 1 => {
                let (k, v) = m.iter().next().expect("one entry");
                visitor.visit_enum(Variant {
                    name: k,
                    value: Some(v),
                    path: &self.path,
                })
            }
            other => Err(de::Error::invalid_type(
                unexpected(other),
                &"a string or an object with one key",
            )),
        };
        r.map_err(|e| e.at(&self.path))
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit
        unit_struct seq tuple tuple_struct map struct identifier ignored_any
    }
}

fn unexpected(v: &Value) -> de::Unexpected<'_> {
    match v {
        Value::Null => de::Unexpected::Unit,
        Value::Bool(b) => de::Unexpected::Bool(*b),
        Value::Number(n) => match (n.as_u64(), n.as_i64()) {
            (Some(u), _) => de::Unexpected::Unsigned(u),
            (_, Some(i)) => de::Unexpected::Signed(i),
            _ => de::Unexpected::Float(n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(s) => de::Unexpected::Str(s),
        Value::Array(_) => de::Unexpected::Seq,
        Value::Object(_) => de::Unexpected::Map,
    }
}

struct Seq<'a, 'p> {
    items: std::iter::Enumerate<std::slice::Iter<'a, Value>>,
    path: &'p str,
}

impl<'de> de::SeqAccess<'de> for &mut Seq<'de, '_> {
    type Error = PathError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, PathError> {
        match self.items.next() {
            None => Ok(None),
            Some((i, v)) => seed
                .deserialize(Tracked {
                    v,
                    path: format!("{}[{i}]", self.path),
                })
                .map(Some),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.items.len())
    }
}

struct Entries<'a, 'p> {
    items: serde_json::map::Iter<'a>,
    value: Option<(&'a String, &'a Value)>,
    path: &'p str,
}

impl<'de> de::MapAccess<'de> for Entries<'de, '_> {
    type Error = PathError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, PathError> {
        let Some((k, v)) = self.items.next() else {
            return Ok(None);
        };
        self.value = Some((k, v));
        let key = de::value::BorrowedStrDeserializer::<PathError>::new(k);
        seed.deserialize(key)
            .map(Some)
            .map_err(|e| e.at(&child(self.path, k)))
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, PathError> {
        let (k, v) = self.value.take().expect("next_value after next_key");
        seed.deserialize(Tracked {
            v,
            path: child(self.path, k),
        })
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.items.len())
    }
}

/// An externally tagged enum value: `"name"` or `{"name": value}`.
struct Variant<'a, 'p> {
    name: &'a str,
    value: Option<&'a Value>,
    path: &'p str,
}

impl<'de, 'p> de::EnumAccess<'de> for Variant<'de, 'p> {
    type Error = PathError;
    type Variant = Payload<'de>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Payload<'de>), PathError> {
        let key = de::value::BorrowedStrDeserializer::<PathError>::new(self.name);
        let tag = seed.deserialize(key).map_err(|e| e.at(self.path))?;
        Ok((
            tag,
            Payload {
                value: self.value,
                path: child(self.path, self.name),
            },
        ))
    }
}

struct Payload<'a> {
    value: Option<&'a Value>,
    path: String,
}

impl<'de> Payload<'de> {
    fn value(self, expected: &str) -> Result<Tracked<'de>, PathError> {
        match self.value {
            Some(v) => Ok(Tracked { v, path: self.path }),
            None => Err(de::Error::invalid_type(
                de::Unexpected::UnitVariant,
                &expected,
            )),
        }
    }
}

impl<'de> de::VariantAccess<'de> for Payload<'de> {
    type Error = PathError;

    fn unit_variant(self) -> Result<(), PathError> {
        match self.value {
            None | Some(Value::Null) => Ok(()),
            Some(v) => Err(
                <PathError as de::Error>::invalid_type(unexpected(v), &"unit variant")
                    .at(&self.path),
            ),
        }
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, PathError> {
        seed.deserialize(self.value("newtype variant")?)
    }

    fn tuple_variant<V: Visitor<'de>>(self, _: usize, visitor: V) -> Result<V::Value, PathError> {
        de::Deserializer::deserialize_seq(self.value("tuple variant")?, visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, PathError> {
        de::Deserializer::deserialize_map(self.value("struct variant")?, visitor)
    }
}
