//! Decoding untrusted postcard bytes under [`DecodeLimits`]: a deserializer adapter that counts
//! every value and every level of nesting, failing cleanly instead of looping or overflowing
//! the stack.
//!
//! The adapter wraps the real deserializer and every visitor, sequence, map and enum access it
//! hands out, so the counts see every value, however the type's `Deserialize` impl asks for it.

use core::cell::Cell;
use core::fmt;

use serde::de::{
    self, DeserializeOwned, DeserializeSeed, Deserializer, EnumAccess, MapAccess, SeqAccess,
    VariantAccess, Visitor,
};

use crate::rpc::DecodeLimits;

/// The remaining allowance of one decode.
struct Budget {
    depth_left: Cell<u32>,
    values_left: Cell<u64>,
    /// Which limit was hit. Kept here because a format's error type may drop custom messages
    /// (postcard's does).
    exceeded: Cell<Option<&'static str>>,
}

const TOO_MANY: &str = "too many values (over the decode limit)";
const TOO_DEEP: &str = "nested too deeply (over the decode limit)";

impl Budget {
    fn fail<E: de::Error>(&self, why: &'static str) -> E {
        self.exceeded.set(Some(why));
        E::custom(why)
    }

    fn value<E: de::Error>(&self) -> Result<(), E> {
        match self.values_left.get().checked_sub(1) {
            Some(left) => {
                self.values_left.set(left);
                Ok(())
            }
            None => Err(self.fail(TOO_MANY)),
        }
    }

    fn enter<E: de::Error>(&self) -> Result<(), E> {
        match self.depth_left.get().checked_sub(1) {
            Some(left) => {
                self.depth_left.set(left);
                Ok(())
            }
            None => Err(self.fail(TOO_DEEP)),
        }
    }

    fn leave(&self) {
        self.depth_left.set(self.depth_left.get() + 1);
    }

    /// Runs `f` one level deeper.
    fn nested<T, E: de::Error>(&self, f: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        self.enter()?;
        let out = f();
        self.leave();
        out
    }
}

/// Decodes one value of `T` from all of `bytes` under `limits`.
pub(crate) fn from_postcard<T: DeserializeOwned>(
    bytes: &[u8],
    limits: DecodeLimits,
) -> Result<T, String> {
    let budget = Budget {
        depth_left: Cell::new(limits.max_depth),
        values_left: Cell::new(limits.max_values),
        exceeded: Cell::new(None),
    };
    let mut de = postcard::Deserializer::from_bytes(bytes);
    let value = T::deserialize(Limited {
        inner: &mut de,
        budget: &budget,
    })
    .map_err(|e| match budget.exceeded.get() {
        Some(why) => why.to_owned(),
        None => e.to_string(),
    })?;
    let rest = de.finalize().map_err(|e| e.to_string())?;
    if !rest.is_empty() {
        return Err(format!("{} unexpected bytes after the value", rest.len()));
    }
    Ok(value)
}

struct Limited<'b, D> {
    inner: D,
    budget: &'b Budget,
}

struct LimitedVisitor<'b, V> {
    inner: V,
    budget: &'b Budget,
}

struct LimitedSeed<'b, S> {
    inner: S,
    budget: &'b Budget,
}

struct LimitedAccess<'b, A> {
    inner: A,
    budget: &'b Budget,
}

impl<'de, S: DeserializeSeed<'de>> DeserializeSeed<'de> for LimitedSeed<'_, S> {
    type Value = S::Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<S::Value, D::Error> {
        self.inner.deserialize(Limited {
            inner: deserializer,
            budget: self.budget,
        })
    }
}

/// A value that holds others: counted, one level deeper, and its visitor wrapped.
macro_rules! nested {
    ($($method:ident($($arg:ident: $ty:ty),*);)*) => {$(
        fn $method<V: Visitor<'de>>(self, $($arg: $ty,)* visitor: V) -> Result<V::Value, D::Error> {
            self.budget.value()?;
            let budget = self.budget;
            budget.nested(|| self.inner.$method($($arg,)* LimitedVisitor { inner: visitor, budget }))
        }
    )*};
}

/// A value that holds nothing: counted.
macro_rules! leaf {
    ($($method:ident,)*) => {$(
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
            self.budget.value()?;
            self.inner.$method(LimitedVisitor { inner: visitor, budget: self.budget })
        }
    )*};
}

impl<'de, D: Deserializer<'de>> Deserializer<'de> for Limited<'_, D> {
    type Error = D::Error;

    leaf! {
        deserialize_any, deserialize_bool, deserialize_i8, deserialize_i16, deserialize_i32,
        deserialize_i64, deserialize_i128, deserialize_u8, deserialize_u16, deserialize_u32,
        deserialize_u64, deserialize_u128, deserialize_f32, deserialize_f64, deserialize_char,
        deserialize_str, deserialize_string, deserialize_bytes, deserialize_byte_buf,
        deserialize_unit, deserialize_identifier, deserialize_ignored_any,
    }

    nested! {
        deserialize_option();
        deserialize_seq();
        deserialize_map();
        deserialize_tuple(len: usize);
        deserialize_unit_struct(name: &'static str);
        deserialize_newtype_struct(name: &'static str);
        deserialize_tuple_struct(name: &'static str, len: usize);
        deserialize_struct(name: &'static str, fields: &'static [&'static str]);
        deserialize_enum(name: &'static str, variants: &'static [&'static str]);
    }

    fn is_human_readable(&self) -> bool {
        self.inner.is_human_readable()
    }
}

macro_rules! forward_visit {
    ($($method:ident($ty:ty),)*) => {$(
        fn $method<E: de::Error>(self, v: $ty) -> Result<Self::Value, E> {
            self.inner.$method(v)
        }
    )*};
}

impl<'de, V: Visitor<'de>> Visitor<'de> for LimitedVisitor<'_, V> {
    type Value = V::Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.expecting(f)
    }

    forward_visit! {
        visit_bool(bool), visit_i8(i8), visit_i16(i16), visit_i32(i32), visit_i64(i64),
        visit_i128(i128), visit_u8(u8), visit_u16(u16), visit_u32(u32), visit_u64(u64),
        visit_u128(u128), visit_f32(f32), visit_f64(f64), visit_char(char), visit_str(&str),
        visit_borrowed_str(&'de str), visit_string(String), visit_bytes(&[u8]),
        visit_borrowed_bytes(&'de [u8]), visit_byte_buf(Vec<u8>),
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        self.inner.visit_none()
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        self.inner.visit_unit()
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        self.inner.visit_some(Limited {
            inner: deserializer,
            budget: self.budget,
        })
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        self.inner.visit_newtype_struct(Limited {
            inner: deserializer,
            budget: self.budget,
        })
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
        self.inner.visit_seq(LimitedAccess {
            inner: seq,
            budget: self.budget,
        })
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        self.inner.visit_map(LimitedAccess {
            inner: map,
            budget: self.budget,
        })
    }

    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<Self::Value, A::Error> {
        self.inner.visit_enum(LimitedAccess {
            inner: data,
            budget: self.budget,
        })
    }
}

impl<'de, A: SeqAccess<'de>> SeqAccess<'de> for LimitedAccess<'_, A> {
    type Error = A::Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, A::Error> {
        self.inner.next_element_seed(LimitedSeed {
            inner: seed,
            budget: self.budget,
        })
    }

    fn size_hint(&self) -> Option<usize> {
        self.inner.size_hint()
    }
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for LimitedAccess<'_, A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, A::Error> {
        self.inner.next_key_seed(LimitedSeed {
            inner: seed,
            budget: self.budget,
        })
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, A::Error> {
        self.inner.next_value_seed(LimitedSeed {
            inner: seed,
            budget: self.budget,
        })
    }

    fn size_hint(&self) -> Option<usize> {
        self.inner.size_hint()
    }
}

impl<'de, 'b, A: EnumAccess<'de>> EnumAccess<'de> for LimitedAccess<'b, A> {
    type Error = A::Error;
    type Variant = LimitedAccess<'b, A::Variant>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), A::Error> {
        let budget = self.budget;
        let (value, variant) = self.inner.variant_seed(LimitedSeed {
            inner: seed,
            budget,
        })?;
        Ok((
            value,
            LimitedAccess {
                inner: variant,
                budget,
            },
        ))
    }
}

impl<'de, A: VariantAccess<'de>> VariantAccess<'de> for LimitedAccess<'_, A> {
    type Error = A::Error;

    fn unit_variant(self) -> Result<(), A::Error> {
        self.inner.unit_variant()
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, A::Error> {
        let budget = self.budget;
        budget.nested(|| {
            self.inner.newtype_variant_seed(LimitedSeed {
                inner: seed,
                budget,
            })
        })
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, A::Error> {
        let budget = self.budget;
        budget.nested(|| {
            self.inner.tuple_variant(
                len,
                LimitedVisitor {
                    inner: visitor,
                    budget,
                },
            )
        })
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, A::Error> {
        let budget = self.budget;
        budget.nested(|| {
            self.inner.struct_variant(
                fields,
                LimitedVisitor {
                    inner: visitor,
                    budget,
                },
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    enum Tree {
        Leaf(u8),
        Node(Box<Tree>, Box<Tree>),
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Args {
        id: u64,
        name: String,
        tags: Vec<Option<String>>,
        tree: Tree,
    }

    #[test]
    fn decodes_what_postcard_encodes() {
        let args = Args {
            id: u64::MAX,
            name: "x".into(),
            tags: vec![None, Some("t".into())],
            tree: Tree::Node(Box::new(Tree::Leaf(1)), Box::new(Tree::Leaf(2))),
        };
        let bytes = postcard::to_allocvec(&args).unwrap();
        assert_eq!(
            from_postcard::<Args>(&bytes, DecodeLimits::DEFAULT).unwrap(),
            args
        );
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(
            from_postcard::<Args>(&longer, DecodeLimits::DEFAULT)
                .unwrap_err()
                .contains("unexpected bytes")
        );
    }

    #[test]
    fn deep_nesting_fails_cleanly() {
        // A million nested `Node` tags: without the limit this would overflow the stack.
        let mut bytes = vec![1u8; 1_000_000];
        bytes.extend([0, 0, 0, 0]);
        let err = from_postcard::<Tree>(&bytes, DecodeLimits::DEFAULT).unwrap_err();
        assert!(err.contains("nested too deeply"), "{err}");
        let shallow = postcard::to_allocvec(&Tree::Node(
            Box::new(Tree::Leaf(1)),
            Box::new(Tree::Leaf(2)),
        ))
        .unwrap();
        assert!(from_postcard::<Tree>(&shallow, DecodeLimits::DEFAULT.with_max_depth(2)).is_err());
        assert!(from_postcard::<Tree>(&shallow, DecodeLimits::DEFAULT.with_max_depth(4)).is_ok());
    }

    #[test]
    fn values_that_take_no_bytes_are_counted() {
        // `Vec<()>` of length 2^32 - 1 in five bytes.
        let bytes = [0xff, 0xff, 0xff, 0xff, 0x0f];
        let err = from_postcard::<Vec<()>>(&bytes, DecodeLimits::DEFAULT).unwrap_err();
        assert!(err.contains("too many values"), "{err}");
        let ok = postcard::to_allocvec(&vec![(); 10]).unwrap();
        assert_eq!(
            from_postcard::<Vec<()>>(&ok, DecodeLimits::DEFAULT.with_max_values(11))
                .unwrap()
                .len(),
            10
        );
        assert!(from_postcard::<Vec<()>>(&ok, DecodeLimits::DEFAULT.with_max_values(10)).is_err());
    }
}
