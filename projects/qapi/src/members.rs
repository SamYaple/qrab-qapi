//! The members a flattened struct buffers: only those that it, its bases or
//! its union branches name, so that an unknown member, which a peer such as
//! an untrusted guest agent may pad a reply with, is skipped as it is read
//! instead of becoming a `serde_json::Value` tree several times its size.
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::{Map, Value};
use std::fmt;

/// The wire names a type decodes from a JSON object. The `qapi` macro
/// implements it for every struct and enum it expands; a union branch enum
/// knows the members of each of its branches. A type without it, such as a
/// free-form map or a handwritten payload, keeps every member: the
/// expansion asks through [`Probe`], which falls back to [`KnowsAll`].
#[doc(hidden)]
pub trait QapiMembers {
    fn knows(wire: &str) -> bool;
}

impl<T: QapiMembers + ?Sized> QapiMembers for Box<T> {
    fn knows(wire: &str) -> bool {
        T::knows(wire)
    }
}

impl<T: QapiMembers> QapiMembers for Option<T> {
    fn knows(wire: &str) -> bool {
        T::knows(wire)
    }
}

/// Scalar branch payloads, which only the `data` member of a historical
/// simple union holds.
macro_rules! no_members {
    ($($ty:ty),*) => {
        $(impl QapiMembers for $ty {
            fn knows(_: &str) -> bool {
                false
            }
        })*
    };
}
no_members!(bool, i8, i16, i32, i64, u8, u16, u32, u64, f32, f64, String);

/// Asks whether `T` knows a wire name, at a call site where `T` is a
/// concrete type: `(&Probe::<T>::NEW).knows(wire)` with [`KnowsSome`] and
/// [`KnowsAll`] in scope takes `T`'s [`QapiMembers`] when it has one, and
/// otherwise keeps every member. The receiver's type, `&Probe<T>`, is the
/// `&self` of [`KnowsSome`]'s impl for `Probe<T>`, which method resolution
/// tries first and which applies when `T: QapiMembers`; [`KnowsAll`]'s
/// impl for `&Probe<T>` takes `&&Probe<T>`, which resolution reaches only
/// by auto-referencing, when the first does not apply. A receiver of
/// another type would pick one impl for every `T`: the test
/// `a_union_knows_its_members_and_each_branch_s` fails if it is
/// [`KnowsAll`].
#[doc(hidden)]
pub struct Probe<T: ?Sized>(std::marker::PhantomData<T>);

impl<T: ?Sized> Probe<T> {
    pub const NEW: Self = Probe(std::marker::PhantomData);
}

#[doc(hidden)]
pub trait KnowsSome {
    fn knows(&self, wire: &str) -> bool;
}

impl<T: QapiMembers + ?Sized> KnowsSome for Probe<T> {
    fn knows(&self, wire: &str) -> bool {
        T::knows(wire)
    }
}

#[doc(hidden)]
pub trait KnowsAll {
    fn knows(&self, _wire: &str) -> bool {
        true
    }
}

impl<T: ?Sized> KnowsAll for &Probe<T> {}

/// The members of the JSON object that `deserializer` holds that `knows`
/// names, in a map; the others are skipped unparsed. Anything but an object
/// fails with "`name`: expected an object, found ...".
#[doc(hidden)]
pub fn deserialize_object<'de, D: Deserializer<'de>>(
    deserializer: D,
    name: &'static str,
    knows: fn(&str) -> bool,
) -> Result<Map<String, Value>, D::Error> {
    deserializer.deserialize_any(Object { name, knows })
}

struct Object {
    name: &'static str,
    knows: fn(&str) -> bool,
}

impl Object {
    fn not_object<E: de::Error>(&self, found: impl fmt::Display) -> E {
        E::custom(format_args!(
            "{}: expected an object, found {}",
            self.name,
            ::qapi::__private::Bounded(&found)
        ))
    }
}

impl<'de> Visitor<'de> for Object {
    type Value = Map<String, Value>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} as an object", self.name)
    }

    fn visit_map<A: MapAccess<'de>>(
        self,
        mut access: A,
    ) -> Result<Self::Value, A::Error> {
        let mut map = Map::new();
        while let Some(key) =
            access.next_key::<::qapi::__private::Key<'de>>()?
        {
            if (self.knows)(key.as_str()) {
                let value = access.next_value::<Value>()?;
                map.insert(key.0.into_owned(), value);
            } else {
                access.next_value::<IgnoredAny>()?;
            }
        }
        Ok(map)
    }

    fn visit_seq<A: de::SeqAccess<'de>>(
        self,
        mut access: A,
    ) -> Result<Self::Value, A::Error> {
        // Skipped like an unknown member: only its kind is shown.
        while access.next_element::<IgnoredAny>()?.is_some() {}
        Err(self.not_object("an array"))
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
        Err(self.not_object(Value::Bool(v)))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Err(self.not_object(Value::from(v)))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Err(self.not_object(Value::from(v)))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Err(self.not_object(Value::from(v)))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Err(self.not_object(format_args!("{v:?}")))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(self.not_object(Value::Null))
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(self.not_object(Value::Null))
    }
}
