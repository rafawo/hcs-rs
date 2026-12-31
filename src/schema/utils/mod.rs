// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Helpers of the schema's types.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use hex::FromHex;
use serde::Deserialize;

/// Whether `obj` has its type's default value, and can be left out of the
/// JSON.
pub fn is_default<T>(obj: &T) -> bool
where
    T: std::default::Default + std::cmp::PartialEq,
{
    *obj == T::default()
}

/// Serializes `buffer` to a lowercase hex string.
pub fn buffer_to_hex<T: AsRef<[u8]>, S>(buffer: &T, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(&hex::encode(buffer))
}

/// Deserializes a hex string to a `Vec<u8>`.
pub fn hex_to_buffer<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
where
    D: serde::de::Deserializer<'de>,
{
    use serde::de::Error;
    String::deserialize(deserializer)
        .and_then(|string| Vec::from_hex(&string).map_err(|err| Error::custom(err.to_string())))
}

/// Serializes `buffer` to base64.
pub fn as_base64<S>(buffer: &[u8], serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(&BASE64.encode(buffer))
}

/// Deserializes base64 to a `Vec<u8>`.
pub fn from_base64<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
where
    D: serde::de::Deserializer<'de>,
{
    use serde::de::Error;
    String::deserialize(deserializer).and_then(|string| {
        BASE64
            .decode(&string)
            .map_err(|err| Error::custom(err.to_string()))
    })
}

/// Serializes an optional buffer as base64, for `#[serde(with)]`.
pub mod optional_base64 {
    use serde::{Deserialize, Deserializer, Serializer};

    /// Serializes `buffer` to base64, or to `null`.
    pub fn serialize<S: Serializer>(
        buffer: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match buffer {
            Some(buffer) => super::as_base64(buffer, serializer),
            None => serializer.serialize_none(),
        }
    }

    /// Deserializes base64 or `null`.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        #[derive(Deserialize)]
        struct Buffer(#[serde(deserialize_with = "super::from_base64")] Vec<u8>);
        Ok(Option::<Buffer>::deserialize(deserializer)?.map(|buffer| buffer.0))
    }
}

/// The GUID type the schema uses. It serializes as a lowercase string such as
/// `db20fa3e-c476-447f-94a5-51b8322c4c4f`.
pub use winutils_rs::guid::Guid;

/// Kept for code written against 0.9; the schema now uses [`Guid`].
#[deprecated(since = "0.10.0", note = "use `Guid`")]
pub type GuidSerde = Guid;

/// A fixed GUID for tests.
pub const GUID_SERDE_TEST: Guid = Guid::from_fields(
    0xdb20fa3e,
    0xc476,
    0x447f,
    [0x94, 0xa5, 0x51, 0xb8, 0x32, 0x2c, 0x4c, 0x4f],
);

#[cfg(test)]
mod tests {
    use super::{GUID_SERDE_TEST, Guid};

    macro_rules! guid_null_string {
        () => {
            r#""00000000-0000-0000-0000-000000000000""#
        };
    }

    macro_rules! guid_test_string {
        () => {
            r#""db20fa3e-c476-447f-94a5-51b8322c4c4f""#
        };
    }

    #[test]
    fn guid_null_to_string() {
        assert_eq!(
            &serde_json::to_string(&Guid::NIL).unwrap(),
            guid_null_string!()
        );
    }

    #[test]
    fn string_to_guid_null() {
        let guid: Guid = serde_json::from_str(guid_null_string!()).unwrap();
        assert_eq!(guid, Guid::NIL);
    }

    #[test]
    fn guid_to_string() {
        assert_eq!(
            &serde_json::to_string(&GUID_SERDE_TEST).unwrap(),
            guid_test_string!()
        );
    }

    #[test]
    fn string_to_guid() {
        let guid: Guid = serde_json::from_str(guid_test_string!()).unwrap();
        assert_eq!(guid, GUID_SERDE_TEST);
    }
}
