// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Changes to a Windows guest's registry.

use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// A registry hive.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum RegistryHive {
    /// `HKEY_LOCAL_MACHINE\SYSTEM`.
    #[default]
    System,
    /// `HKEY_LOCAL_MACHINE\SOFTWARE`.
    Software,
    /// `HKEY_LOCAL_MACHINE\SECURITY`.
    Security,
    /// `HKEY_LOCAL_MACHINE\SAM`.
    Sam,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// The type of a registry value.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum RegistryValueType {
    /// No type (`REG_NONE`).
    #[default]
    None,
    /// Text (`REG_SZ`).
    String,
    /// Text with environment variables in it (`REG_EXPAND_SZ`).
    ExpandedString,
    /// Several texts (`REG_MULTI_SZ`).
    MultiString,
    /// Bytes (`REG_BINARY`).
    Binary,
    /// A 32-bit number (`REG_DWORD`).
    DWord,
    /// A 64-bit number (`REG_QWORD`).
    QWord,
    /// The type whose number is in [`RegistryValue::custom_type`].
    CustomType,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A registry key.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RegistryKey {
    /// The hive it is in.
    #[serde(rename = "Hive")]
    pub hive: RegistryHive,

    /// Its path in the hive.
    #[serde(rename = "Name")]
    pub name: String,

    /// Whether it goes away when the guest stops.
    #[serde(rename = "Volatile", skip_serializing_if = "is_default")]
    pub volatile: bool,
}

/// A registry value. Its data is in the field that goes with `value_type`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RegistryValue {
    /// The key it is in.
    #[serde(rename = "Key")]
    pub key: RegistryKey,

    /// Its name.
    #[serde(rename = "Name")]
    pub name: String,

    /// Its type.
    #[serde(rename = "Type")]
    pub value_type: RegistryValueType,

    /// The data of a `String`, an `ExpandedString` or a `MultiString`.
    #[serde(rename = "StringValue", skip_serializing_if = "is_default")]
    pub string_value: Option<String>,

    /// The data of a `Binary` or a `CustomType`.
    #[serde(
        rename = "BinaryValue",
        skip_serializing_if = "is_default",
        with = "crate::schema::utils::optional_base64_text"
    )]
    pub binary_value: Option<Vec<u8>>,

    /// The data of a `DWord`.
    #[serde(rename = "DWordValue", skip_serializing_if = "is_default")]
    pub dword_value: Option<u32>,

    /// The data of a `QWord`.
    #[serde(rename = "QWordValue", skip_serializing_if = "is_default")]
    pub qword_value: Option<u64>,

    /// The number of the type, for a `CustomType`.
    #[serde(rename = "CustomType", skip_serializing_if = "is_default")]
    pub custom_type: Option<u32>,
}

/// Changes to the registry.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RegistryChanges {
    /// Values to set. Their keys are created.
    #[serde(rename = "AddValues", skip_serializing_if = "is_default")]
    pub add_values: Vec<RegistryValue>,

    /// Keys to delete.
    #[serde(rename = "DeleteKeys", skip_serializing_if = "is_default")]
    pub delete_keys: Vec<RegistryKey>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, to_value};

    #[test]
    fn each_type_has_its_data() {
        let of_type = |value_type| RegistryValue {
            key: RegistryKey {
                hive: RegistryHive::Software,
                name: "Example".to_owned(),
                volatile: false,
            },
            name: "Setting".to_owned(),
            value_type,
            ..RegistryValue::default()
        };
        let text = RegistryValue {
            string_value: Some("text".to_owned()),
            ..of_type(RegistryValueType::String)
        };
        let binary = RegistryValue {
            binary_value: Some(vec![1, 2, 3, 4]),
            ..of_type(RegistryValueType::Binary)
        };
        let dword = RegistryValue {
            dword_value: Some(0),
            ..of_type(RegistryValueType::DWord)
        };
        let qword = RegistryValue {
            qword_value: Some(u64::MAX),
            ..of_type(RegistryValueType::QWord)
        };
        let custom = RegistryValue {
            binary_value: Some(vec![]),
            custom_type: Some(5),
            ..of_type(RegistryValueType::CustomType)
        };
        for (value, data) in [
            (of_type(RegistryValueType::None), json!({ "Type": "None" })),
            (text, json!({ "Type": "String", "StringValue": "text" })),
            (
                binary,
                json!({ "Type": "Binary", "BinaryValue": "AQIDBA==" }),
            ),
            (dword, json!({ "Type": "DWord", "DWordValue": 0 })),
            (qword, json!({ "Type": "QWord", "QWordValue": u64::MAX })),
            (
                custom,
                json!({ "Type": "CustomType", "BinaryValue": "", "CustomType": 5 }),
            ),
        ] {
            let mut document = data;
            document["Key"] = json!({ "Hive": "Software", "Name": "Example" });
            document["Name"] = json!("Setting");
            assert_eq!(to_value(&value).unwrap(), document);
            assert_eq!(from_value::<RegistryValue>(document).unwrap(), value);
        }
    }

    /// The value would be written without its data otherwise.
    #[test]
    fn data_of_the_wrong_type_is_an_error() {
        for data in [
            json!({ "StringValue": 1 }),
            json!({ "BinaryValue": "AQI" }),
            json!({ "DWordValue": "1" }),
            json!({ "DWordValue": -1 }),
            json!({ "DWordValue": 1u64 << 32 }),
            json!({ "QWordValue": 1.0 }),
        ] {
            let read = from_value::<RegistryValue>(data.clone());
            assert!(read.is_err(), "{data}: {read:?}");
        }
        // A null doesn't hide the data.
        let value: RegistryValue =
            from_value(json!({ "BinaryValue": null, "DWordValue": 1 })).unwrap();
        assert_eq!(value.dword_value, Some(1));
    }
}
