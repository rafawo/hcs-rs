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
    /// The type in [`RegistryValue::custom_type`].
    CustomType,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

impl std::default::Default for RegistryValueData {
    fn default() -> Self {
        RegistryValueData::StringValue(String::new())
    }
}

/// The data of a registry value. Its type says which one to use.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub enum RegistryValueData {
    /// Text, for the three text types.
    StringValue(String),
    /// Bytes.
    #[serde(with = "crate::schema::utils::base64_text")]
    BinaryValue(Vec<u8>),
    /// A 32-bit number.
    DWordValue(u32),
    /// A 64-bit number.
    QWordValue(u64),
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

/// A registry value.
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

    /// Its data.
    #[serde(flatten, skip_serializing_if = "is_default")]
    pub value_data: Option<RegistryValueData>,

    /// Only used if RegistryValueType is CustomType
    /// The data is in BinaryValue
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

    fn get_sample_regkey() -> RegistryKey {
        RegistryKey {
            hive: RegistryHive::Software,
            name: String::from("RegistryName"),
            volatile: false,
        }
    }

    #[test]
    fn registry_value_none() {
        assert_eq!(
            &serde_json::to_string(&RegistryValue {
                key: get_sample_regkey(),
                name: String::from("OtherRegistryName"),
                value_type: RegistryValueType::None,
                value_data: None,
                custom_type: None,
            })
            .unwrap(),
            r#"{"Key":{"Hive":"Software","Name":"RegistryName"},"Name":"OtherRegistryName","Type":"None"}"#
        )
    }

    #[test]
    fn registry_value_string() {
        assert_eq!(
            &serde_json::to_string(&RegistryValue {
                key: get_sample_regkey(),
                name: String::from("OtherRegistryName"),
                value_type: RegistryValueType::String,
                value_data: Some(RegistryValueData::StringValue(String::from("string_val"))),
                custom_type: None,
            })
            .unwrap(),
            r#"{"Key":{"Hive":"Software","Name":"RegistryName"},"Name":"OtherRegistryName","Type":"String","StringValue":"string_val"}"#
        )
    }

    #[test]
    fn registry_value_expanded_string() {
        assert_eq!(
            &serde_json::to_string(&RegistryValue {
                key: get_sample_regkey(),
                name: String::from("OtherRegistryName"),
                value_type: RegistryValueType::ExpandedString,
                value_data: Some(RegistryValueData::StringValue(String::from("string_val"))),
                custom_type: None,
            })
            .unwrap(),
            r#"{"Key":{"Hive":"Software","Name":"RegistryName"},"Name":"OtherRegistryName","Type":"ExpandedString","StringValue":"string_val"}"#
        )
    }

    #[test]
    fn registry_value_multi_string() {
        assert_eq!(
            &serde_json::to_string(&RegistryValue {
                key: get_sample_regkey(),
                name: String::from("OtherRegistryName"),
                value_type: RegistryValueType::MultiString,
                value_data: Some(RegistryValueData::StringValue(String::from(
                    "string_val1\0string_val2"
                ))),
                custom_type: None,
            })
            .unwrap(),
            r#"{"Key":{"Hive":"Software","Name":"RegistryName"},"Name":"OtherRegistryName","Type":"MultiString","StringValue":"string_val1\u0000string_val2"}"#
        )
    }

    #[test]
    fn registry_value_binary() {
        assert_eq!(
            &serde_json::to_string(&RegistryValue {
                key: get_sample_regkey(),
                name: String::from("OtherRegistryName"),
                value_type: RegistryValueType::Binary,
                value_data: Some(RegistryValueData::BinaryValue(vec![1, 2, 3, 4])),
                custom_type: None,
            })
            .unwrap(),
            r#"{"Key":{"Hive":"Software","Name":"RegistryName"},"Name":"OtherRegistryName","Type":"Binary","BinaryValue":"AQIDBA=="}"#
        )
    }

    #[test]
    fn registry_value_dword() {
        assert_eq!(
            &serde_json::to_string(&RegistryValue {
                key: get_sample_regkey(),
                name: String::from("OtherRegistryName"),
                value_type: RegistryValueType::DWord,
                value_data: Some(RegistryValueData::DWordValue(56)),
                custom_type: None,
            })
            .unwrap(),
            r#"{"Key":{"Hive":"Software","Name":"RegistryName"},"Name":"OtherRegistryName","Type":"DWord","DWordValue":56}"#
        )
    }

    #[test]
    fn registry_value_qword() {
        assert_eq!(
            &serde_json::to_string(&RegistryValue {
                key: get_sample_regkey(),
                name: String::from("OtherRegistryName"),
                value_type: RegistryValueType::QWord,
                value_data: Some(RegistryValueData::QWordValue(5665)),
                custom_type: None,
            })
            .unwrap(),
            r#"{"Key":{"Hive":"Software","Name":"RegistryName"},"Name":"OtherRegistryName","Type":"QWord","QWordValue":5665}"#
        )
    }

    #[test]
    fn registry_value_custom() {
        assert_eq!(
            &serde_json::to_string(&RegistryValue {
                key: get_sample_regkey(),
                name: String::from("OtherRegistryName"),
                value_type: RegistryValueType::CustomType,
                value_data: Some(RegistryValueData::BinaryValue(vec![1, 2, 3, 4, 5])),
                custom_type: Some(5),
            })
            .unwrap(),
            r#"{"Key":{"Hive":"Software","Name":"RegistryName"},"Name":"OtherRegistryName","Type":"CustomType","BinaryValue":"AQIDBAU=","CustomType":5}"#
        )
    }
}
