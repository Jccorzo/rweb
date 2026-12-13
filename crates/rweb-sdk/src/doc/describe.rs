//! [`Document::describe`]: any serializable value as a document, for readers of pages whose
//! view is not a document (HTML and Markdown clients of a page that renders GPUI elements).
//!
//! The value is first serialized into a small tree ([`Shape`]) and the tree laid out as blocks:
//! a struct's plain fields become a two-column table, its nested values sections with a heading;
//! a list of records with the same plain fields becomes a table with one row each, a list of
//! plain values a bulleted list; an enum variant is its name, followed by its fields if it has
//! any.

use core::fmt::{self, Display};

use serde::ser::{self, Serialize};

use super::{DocBlock, Document, InlineSpan, ListBlock, TableBlock};

/// A serialized value.
#[derive(Clone, Debug, PartialEq)]
enum Shape {
    /// No value (`()`, `None`, a unit struct).
    Empty,
    /// A number, string, character or boolean, as text.
    Plain(String),
    /// A sequence or tuple.
    Seq(Vec<Shape>),
    /// A struct or map: names (or keys as text) and values.
    Record(Vec<(String, Shape)>),
    /// An enum variant and its content.
    Variant(&'static str, Box<Shape>),
}

impl Shape {
    /// Whether this fits in one table cell.
    fn is_plain(&self) -> bool {
        match self {
            Self::Empty | Self::Plain(_) => true,
            Self::Variant(_, inner) => matches!(**inner, Self::Empty),
            Self::Seq(_) | Self::Record(_) => false,
        }
    }

    /// The text of a plain shape.
    fn text(&self) -> String {
        match self {
            Self::Empty => "-".to_owned(),
            Self::Plain(text) => text.clone(),
            Self::Variant(name, _) => (*name).to_owned(),
            Self::Seq(items) => items.iter().map(Self::text).collect::<Vec<_>>().join(", "),
            Self::Record(fields) => fields
                .iter()
                .map(|(k, v)| format!("{k}: {}", v.text()))
                .collect::<Vec<_>>()
                .join(", "),
        }
    }
}

impl Document {
    /// Describes a value: a struct's plain fields become a two-column table and its nested
    /// values sections with a heading; a list of records with the same plain fields becomes a
    /// table with one row each, a list of plain values a bulleted list; an enum variant is its
    /// name, followed by its fields if it has any. A value that cannot be serialized is
    /// described by the error's text.
    ///
    /// ```
    /// use rweb::doc::{DocBlock, Document};
    ///
    /// #[derive(serde::Serialize)]
    /// struct Order { id: u64, customer: String }
    ///
    /// let doc = Document::describe(&Order { id: 42, customer: "Ada".into() });
    /// assert!(matches!(&doc.blocks[0], DocBlock::Table(t) if t.rows.len() == 2));
    /// ```
    pub fn describe<T: Serialize + ?Sized>(value: &T) -> Self {
        let blocks = match value.serialize(ShapeSerializer) {
            Ok(shape) => blocks(&shape, 2),
            Err(e) => vec![DocBlock::text(e.0)],
        };
        Document {
            title: None,
            blocks,
        }
    }
}

fn plain_table(rows: Vec<(String, String)>) -> DocBlock {
    rows.into_iter()
        .fold(TableBlock::new(["Field", "Value"]), |t, (k, v)| {
            t.row([k, v])
        })
        .into()
}

/// Blocks for a shape whose headings start at `level`.
fn blocks(shape: &Shape, level: u8) -> Vec<DocBlock> {
    match shape {
        Shape::Empty => Vec::new(),
        Shape::Plain(text) => vec![DocBlock::text(text.clone())],
        Shape::Variant(name, inner) => {
            let mut out = vec![DocBlock::paragraph([InlineSpan::strong(*name)])];
            out.extend(blocks(inner, level));
            out
        }
        Shape::Record(fields) => {
            let mut out = Vec::new();
            let mut rows = Vec::new();
            for (name, value) in fields {
                if value.is_plain() {
                    rows.push((name.clone(), value.text()));
                    continue;
                }
                if !rows.is_empty() {
                    out.push(plain_table(core::mem::take(&mut rows)));
                }
                out.push(DocBlock::heading(level, name.clone()));
                out.extend(blocks(value, (level + 1).min(6)));
            }
            if !rows.is_empty() {
                out.push(plain_table(rows));
            }
            out
        }
        Shape::Seq(items) => {
            if items.iter().all(Shape::is_plain) {
                return vec![ListBlock::bulleted(items.iter().map(Shape::text)).into()];
            }
            if let Some(Shape::Record(first)) = items.first() {
                let columns: Vec<&String> = first.iter().map(|(k, _)| k).collect();
                let tabular = items.iter().all(|item| match item {
                    Shape::Record(fields) => {
                        fields.len() == columns.len()
                            && fields
                                .iter()
                                .zip(&columns)
                                .all(|((k, v), c)| k == *c && v.is_plain())
                    }
                    _ => false,
                });
                if tabular {
                    let mut table = TableBlock::new(columns.iter().map(|c| c.as_str()));
                    for item in items {
                        if let Shape::Record(fields) = item {
                            table = table.row(fields.iter().map(|(_, v)| v.text()));
                        }
                    }
                    return vec![table.into()];
                }
            }
            let mut list = ListBlock::default();
            for item in items {
                list = list.item(blocks(item, (level + 1).min(6)));
            }
            vec![list.into()]
        }
    }
}

/// Why a value could not be described.
#[derive(Debug)]
struct DescribeError(String);

impl Display for DescribeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DescribeError {}

impl ser::Error for DescribeError {
    fn custom<T: Display>(msg: T) -> Self {
        Self(msg.to_string())
    }
}

struct ShapeSerializer;

type R = Result<Shape, DescribeError>;

macro_rules! plain {
    ($($method:ident($ty:ty),)*) => {$(
        fn $method(self, v: $ty) -> R {
            Ok(Shape::Plain(v.to_string()))
        }
    )*};
}

impl ser::Serializer for ShapeSerializer {
    type Ok = Shape;
    type Error = DescribeError;
    type SerializeSeq = SeqShape;
    type SerializeTuple = SeqShape;
    type SerializeTupleStruct = SeqShape;
    type SerializeTupleVariant = VariantShape<SeqShape>;
    type SerializeMap = MapShape;
    type SerializeStruct = RecordShape;
    type SerializeStructVariant = VariantShape<RecordShape>;

    plain! {
        serialize_bool(bool), serialize_i8(i8), serialize_i16(i16), serialize_i32(i32),
        serialize_i64(i64), serialize_i128(i128), serialize_u8(u8), serialize_u16(u16),
        serialize_u32(u32), serialize_u64(u64), serialize_u128(u128), serialize_f32(f32),
        serialize_f64(f64), serialize_char(char), serialize_str(&str),
    }

    fn serialize_bytes(self, v: &[u8]) -> R {
        Ok(Shape::Plain(format!("{} bytes", v.len())))
    }

    fn serialize_none(self) -> R {
        Ok(Shape::Empty)
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> R {
        value.serialize(self)
    }

    fn serialize_unit(self) -> R {
        Ok(Shape::Empty)
    }

    fn serialize_unit_struct(self, _: &'static str) -> R {
        Ok(Shape::Empty)
    }

    fn serialize_unit_variant(self, _: &'static str, _: u32, variant: &'static str) -> R {
        Ok(Shape::Variant(variant, Box::new(Shape::Empty)))
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &'static str, value: &T) -> R {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> R {
        Ok(Shape::Variant(variant, Box::new(value.serialize(self)?)))
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<SeqShape, DescribeError> {
        Ok(SeqShape(Vec::with_capacity(len.unwrap_or(0).min(64))))
    }

    fn serialize_tuple(self, len: usize) -> Result<SeqShape, DescribeError> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(
        self,
        _: &'static str,
        len: usize,
    ) -> Result<SeqShape, DescribeError> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<VariantShape<SeqShape>, DescribeError> {
        Ok(VariantShape(variant, self.serialize_seq(Some(len))?))
    }

    fn serialize_map(self, _: Option<usize>) -> Result<MapShape, DescribeError> {
        Ok(MapShape(Vec::new(), None))
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<RecordShape, DescribeError> {
        Ok(RecordShape(Vec::new()))
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<VariantShape<RecordShape>, DescribeError> {
        Ok(VariantShape(variant, RecordShape(Vec::new())))
    }
}

struct SeqShape(Vec<Shape>);
struct RecordShape(Vec<(String, Shape)>);
struct MapShape(Vec<(String, Shape)>, Option<String>);
struct VariantShape<T>(&'static str, T);

impl SeqShape {
    fn push<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), DescribeError> {
        self.0.push(value.serialize(ShapeSerializer)?);
        Ok(())
    }
}

impl ser::SerializeSeq for SeqShape {
    type Ok = Shape;
    type Error = DescribeError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), DescribeError> {
        self.push(value)
    }

    fn end(self) -> R {
        Ok(Shape::Seq(self.0))
    }
}

impl ser::SerializeTuple for SeqShape {
    type Ok = Shape;
    type Error = DescribeError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), DescribeError> {
        self.push(value)
    }

    fn end(self) -> R {
        Ok(Shape::Seq(self.0))
    }
}

impl ser::SerializeTupleStruct for SeqShape {
    type Ok = Shape;
    type Error = DescribeError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), DescribeError> {
        self.push(value)
    }

    fn end(self) -> R {
        Ok(Shape::Seq(self.0))
    }
}

impl ser::SerializeTupleVariant for VariantShape<SeqShape> {
    type Ok = Shape;
    type Error = DescribeError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), DescribeError> {
        self.1.push(value)
    }

    fn end(self) -> R {
        Ok(Shape::Variant(self.0, Box::new(Shape::Seq(self.1.0))))
    }
}

impl ser::SerializeStruct for RecordShape {
    type Ok = Shape;
    type Error = DescribeError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), DescribeError> {
        self.0
            .push((key.to_owned(), value.serialize(ShapeSerializer)?));
        Ok(())
    }

    fn end(self) -> R {
        Ok(Shape::Record(self.0))
    }
}

impl ser::SerializeStructVariant for VariantShape<RecordShape> {
    type Ok = Shape;
    type Error = DescribeError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), DescribeError> {
        ser::SerializeStruct::serialize_field(&mut self.1, key, value)
    }

    fn end(self) -> R {
        Ok(Shape::Variant(self.0, Box::new(Shape::Record(self.1.0))))
    }
}

impl ser::SerializeMap for MapShape {
    type Ok = Shape;
    type Error = DescribeError;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), DescribeError> {
        self.1 = Some(key.serialize(ShapeSerializer)?.text());
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), DescribeError> {
        let key = self
            .1
            .take()
            .ok_or_else(|| DescribeError("a map value without a key".into()))?;
        self.0.push((key, value.serialize(ShapeSerializer)?));
        Ok(())
    }

    fn end(self) -> R {
        Ok(Shape::Record(self.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(serde::Serialize)]
    struct Line {
        sku: &'static str,
        qty: u32,
    }

    #[derive(serde::Serialize)]
    enum Status {
        Open,
        Shipped { tracking: String },
    }

    #[derive(serde::Serialize)]
    struct Order {
        id: u64,
        note: Option<String>,
        status: Status,
        lines: Vec<Line>,
        tags: Vec<&'static str>,
        totals: BTreeMap<u8, f64>,
        nested: Vec<Vec<u8>>,
    }

    fn table(block: &DocBlock) -> &TableBlock {
        match block {
            DocBlock::Table(t) => t,
            other => panic!("expected a table, got {other:?}"),
        }
    }

    #[test]
    fn structs_lists_and_variants() {
        let doc = Document::describe(&Order {
            id: 42,
            note: None,
            status: Status::Open,
            lines: vec![Line { sku: "A", qty: 2 }, Line { sku: "B", qty: 1 }],
            tags: vec!["x", "y"],
            totals: BTreeMap::from([(1, 2.5)]),
            nested: vec![vec![1], vec![]],
        });
        let first = table(&doc.blocks[0]);
        assert_eq!(
            first.rows.len(),
            3,
            "id, note and the unit variant are plain"
        );
        assert_eq!(first.rows[0][1], vec![InlineSpan::text("42")]);
        assert_eq!(first.rows[1][1], vec![InlineSpan::text("-")]);
        assert_eq!(first.rows[2][1], vec![InlineSpan::text("Open")]);
        assert_eq!(doc.blocks[1], DocBlock::heading(2, "lines"));
        let lines = table(&doc.blocks[2]);
        assert_eq!(lines.header.len(), 2);
        assert_eq!(lines.rows.len(), 2);
        assert_eq!(doc.blocks[3], DocBlock::heading(2, "tags"));
        assert!(matches!(&doc.blocks[4], DocBlock::List(l) if l.items.len() == 2));
        assert_eq!(doc.blocks[5], DocBlock::heading(2, "totals"));
        assert_eq!(
            table(&doc.blocks[6]).rows[0][0],
            vec![InlineSpan::text("1")]
        );
        assert_eq!(doc.blocks[7], DocBlock::heading(2, "nested"));

        let shipped = Document::describe(&Status::Shipped {
            tracking: "T1".into(),
        });
        assert_eq!(
            shipped.blocks[0],
            DocBlock::paragraph([InlineSpan::strong("Shipped")])
        );
        assert_eq!(table(&shipped.blocks[1]).rows.len(), 1);
        assert!(Document::describe(&()).blocks.is_empty());
        assert_eq!(
            Document::describe("plain").blocks,
            [DocBlock::text("plain")]
        );
    }

    #[test]
    fn serialization_errors_are_described() {
        struct Broken;
        impl Serialize for Broken {
            fn serialize<S: ser::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(ser::Error::custom("cannot"))
            }
        }
        assert_eq!(
            Document::describe(&Broken).blocks,
            [DocBlock::text("cannot")]
        );
    }
}
