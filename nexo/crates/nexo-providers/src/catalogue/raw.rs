use std::collections::BTreeMap;
use std::fmt;

use serde::de::value::MapAccessDeserializer;
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;

/// One JSON scalar of any kind; an array or object reads as `Other`.
#[derive(Default)]
pub enum Scalar {
    #[default]
    Absent,
    Bool(bool),
    Uint(u64),
    Int(i64),
    Float(f64),
    Str(String),
    /// null, an array or an object: present, but none of the above.
    Other,
}

impl Scalar {
    pub fn present(&self) -> bool {
        !matches!(self, Scalar::Absent)
    }
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Scalar::Uint(n) => Some(n as f64),
            Scalar::Int(n) => Some(n as f64),
            Scalar::Float(n) => Some(n),
            _ => None,
        }
    }
    /// Only a non-negative integer, as `Value::as_u64` (a float such as `1e5` is not one).
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Scalar::Uint(n) => Some(n),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Scalar::Bool(b) => Some(b),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Scalar::Str(s) => Some(s),
            _ => None,
        }
    }
}

fn drain_map<'de, A: MapAccess<'de>>(mut m: A) -> Result<(), A::Error> {
    while m.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
    Ok(())
}

fn drain_seq<'de, A: SeqAccess<'de>>(mut s: A) -> Result<(), A::Error> {
    while s.next_element::<IgnoredAny>()?.is_some() {}
    Ok(())
}

impl<'de> Deserialize<'de> for Scalar {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Scalar;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_bool<E>(self, v: bool) -> Result<Scalar, E> {
                Ok(Scalar::Bool(v))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Scalar, E> {
                Ok(Scalar::Uint(v))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Scalar, E> {
                Ok(Scalar::Int(v))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Scalar, E> {
                Ok(Scalar::Float(v))
            }
            fn visit_str<E>(self, v: &str) -> Result<Scalar, E> {
                Ok(Scalar::Str(v.to_string()))
            }
            fn visit_unit<E>(self) -> Result<Scalar, E> {
                Ok(Scalar::Other)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, s: A) -> Result<Scalar, A::Error> {
                drain_seq(s).map(|_| Scalar::Other)
            }
            fn visit_map<A: MapAccess<'de>>(self, m: A) -> Result<Scalar, A::Error> {
                drain_map(m).map(|_| Scalar::Other)
            }
        }
        d.deserialize_any(V)
    }
}

/// A list of scalars; None when the value is not an array.
#[derive(Default)]
pub struct List(pub Option<Vec<Scalar>>);

impl<'de> Deserialize<'de> for List {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = List;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_bool<E>(self, _: bool) -> Result<List, E> {
                Ok(List(None))
            }
            fn visit_u64<E>(self, _: u64) -> Result<List, E> {
                Ok(List(None))
            }
            fn visit_i64<E>(self, _: i64) -> Result<List, E> {
                Ok(List(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<List, E> {
                Ok(List(None))
            }
            fn visit_str<E>(self, _: &str) -> Result<List, E> {
                Ok(List(None))
            }
            fn visit_unit<E>(self) -> Result<List, E> {
                Ok(List(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, m: A) -> Result<List, A::Error> {
                drain_map(m).map(|_| List(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut s: A) -> Result<List, A::Error> {
                let mut v = Vec::new();
                while let Some(x) = s.next_element::<Scalar>()? {
                    v.push(x);
                }
                Ok(List(Some(v)))
            }
        }
        d.deserialize_any(V)
    }
}

impl List {
    /// Whether the list holds the string `s`; None when the value was not a list.
    pub fn has(&self, s: &str) -> Option<bool> {
        self.0.as_ref().map(|v| v.iter().any(|x| x.as_str() == Some(s)))
    }
}

/// A JSON object read as `T`; None when the value is anything else.
pub struct Obj<T>(pub Option<T>);

impl<T> Default for Obj<T> {
    fn default() -> Self {
        Obj(None)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Obj<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = Obj<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_bool<E>(self, _: bool) -> Result<Obj<T>, E> {
                Ok(Obj(None))
            }
            fn visit_u64<E>(self, _: u64) -> Result<Obj<T>, E> {
                Ok(Obj(None))
            }
            fn visit_i64<E>(self, _: i64) -> Result<Obj<T>, E> {
                Ok(Obj(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Obj<T>, E> {
                Ok(Obj(None))
            }
            fn visit_str<E>(self, _: &str) -> Result<Obj<T>, E> {
                Ok(Obj(None))
            }
            fn visit_unit<E>(self) -> Result<Obj<T>, E> {
                Ok(Obj(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, s: A) -> Result<Obj<T>, A::Error> {
                drain_seq(s).map(|_| Obj(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, m: A) -> Result<Obj<T>, A::Error> {
                T::deserialize(MapAccessDeserializer::new(m)).map(|t| Obj(Some(t)))
            }
        }
        d.deserialize_any(V(std::marker::PhantomData))
    }
}

/// A struct read from a JSON object by hand: a key it does not know is skipped and a repeated key
/// keeps its last value, as the old `Value` walk did (a derived `Deserialize` fails the whole file on
/// a repeated key, with `duplicate field`). The key is matched without allocating.
macro_rules! lenient_struct {
        ($(#[$meta:meta])* pub struct $name:ident { $(pub $field:ident: $ty:ty),* $(,)? }) => {
            $(#[$meta])*
            #[derive(Default)]
            pub struct $name {
                $(pub $field: $ty),*
            }

            impl<'de> Deserialize<'de> for $name {
                fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                    /// The name of a known key, or "" for any other.
                    struct Key(&'static str);
                    impl<'de> Deserialize<'de> for Key {
                        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                            struct KV;
                            impl<'de> Visitor<'de> for KV {
                                type Value = Key;
                                fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                                    f.write_str("a key")
                                }
                                fn visit_str<E>(self, v: &str) -> Result<Key, E> {
                                    $(if v == stringify!($field) {
                                        return Ok(Key(stringify!($field)));
                                    })*
                                    Ok(Key(""))
                                }
                            }
                            d.deserialize_identifier(KV)
                        }
                    }

                    struct V;
                    impl<'de> Visitor<'de> for V {
                        type Value = $name;
                        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                            f.write_str("an object")
                        }
                        fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<$name, A::Error> {
                            let mut out = $name::default();
                            while let Some(Key(k)) = m.next_key()? {
                                $(if k == stringify!($field) {
                                    out.$field = m.next_value()?;
                                    continue;
                                })*
                                m.next_value::<IgnoredAny>()?;
                            }
                            Ok(out)
                        }
                    }
                    d.deserialize_map(V)
                }
            }
        };
    }

lenient_struct! {
    pub struct Provider {
        pub models: Obj<BTreeMap<String, Obj<Model>>>,
    }
}

lenient_struct! {
    pub struct Model {
        pub name: Scalar,
        pub cost: Obj<Cost>,
        pub limit: Obj<Limit>,
        pub reasoning: Scalar,
        pub tool_call: Scalar,
        pub modalities: Obj<Modalities>,
        pub release_date: Scalar,
        pub status: Scalar,
    }
}

lenient_struct! {
    pub struct Cost {
        pub input: Scalar,
        pub output: Scalar,
        pub cache_read: Scalar,
        pub cache_write: Scalar,
        pub context_over_200k: Obj<Tier>,
    }
}

lenient_struct! {
    pub struct Tier {
        pub input: Scalar,
        pub output: Scalar,
        pub cache_read: Scalar,
        pub cache_write: Scalar,
    }
}

lenient_struct! {
    pub struct Limit {
        pub context: Scalar,
        pub output: Scalar,
    }
}

lenient_struct! {
    pub struct Modalities {
        pub input: List,
        pub output: List,
    }
}
