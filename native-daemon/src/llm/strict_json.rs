use serde::{Deserialize, Deserializer, de};
use serde_json::{Map, Value};

pub(super) fn parse(data: &[u8]) -> serde_json::Result<Value> {
    serde_json::from_slice::<UniqueValue>(data).map(|value| value.0)
}

struct UniqueValue(Value);
struct UniqueVisitor;

impl<'de> Deserialize<'de> for UniqueValue {
    fn deserialize<Source: Deserializer<'de>>(source: Source) -> Result<Self, Source::Error> {
        source.deserialize_any(UniqueVisitor).map(Self)
    }
}

impl<'de> de::Visitor<'de> for UniqueVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("JSON with unique field names")
    }

    fn visit_map<Fields: de::MapAccess<'de>>(
        self,
        mut fields: Fields,
    ) -> Result<Value, Fields::Error> {
        let mut object = Map::new();
        while let Some((name, UniqueValue(value))) = fields.next_entry::<String, UniqueValue>()? {
            if object.insert(name, value).is_some() {
                return Err(de::Error::custom("duplicate JSON field"));
            }
        }
        Ok(Value::Object(object))
    }

    fn visit_seq<Items: de::SeqAccess<'de>>(self, mut items: Items) -> Result<Value, Items::Error> {
        let mut array = Vec::new();
        while let Some(UniqueValue(value)) = items.next_element()? {
            array.push(value);
        }
        Ok(Value::Array(array))
    }

    fn visit_unit<Error>(self) -> Result<Value, Error> {
        Ok(Value::Null)
    }

    fn visit_bool<Error>(self, value: bool) -> Result<Value, Error> {
        Ok(value.into())
    }

    fn visit_str<Error>(self, value: &str) -> Result<Value, Error> {
        Ok(value.into())
    }

    fn visit_i64<Error>(self, value: i64) -> Result<Value, Error> {
        Ok(value.into())
    }

    fn visit_u64<Error>(self, value: u64) -> Result<Value, Error> {
        Ok(value.into())
    }

    fn visit_f64<Error>(self, value: f64) -> Result<Value, Error> {
        Ok(value.into())
    }
}
