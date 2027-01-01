// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! How HCS identifies a layer: a name-based GUID of its folder name.

use std::path::Path;

use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA1_ALG_HANDLE, BCryptHash};
use winerror_rs::Result;
use winutils_rs::guid::Guid;

use crate::error::{check_nt, invalid};
use crate::json::host_path;
use crate::schema::common::resources::{Layer, PathType};
use crate::schema::layer_management::LayerData;

/// The namespace HCS makes layer IDs in.
const LAYER_NAMESPACE: Guid = Guid::from_fields(
    0x8008_72c5,
    0x909c,
    0x403a,
    [0x89, 0xc9, 0x93, 0x1f, 0xe5, 0xe2, 0xfd, 0x08],
);

/// The ID HCS gives the layer at `path`: a version 5 (SHA-1) GUID of its
/// folder name. The same folder name always gives the same ID, so don't rename
/// the folder of a layer that others, or sandboxes, are built on. Its case
/// counts: `Layer` and `layer` are one folder with two IDs.
pub fn layer_id(path: &Path) -> Result<Guid> {
    let name = path.file_name().and_then(|name| name.to_str());
    let name =
        name.ok_or_else(|| invalid(format!("{} has no usable folder name", path.display())))?;
    let mut input = LAYER_NAMESPACE.to_u128().to_be_bytes().to_vec();
    input.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
    let mut hash = [0u8; 20];
    // SAFETY: the buffers have the lengths passed, and SHA-1 needs no key.
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA1_ALG_HANDLE,
            core::ptr::null(),
            0,
            input.as_ptr(),
            input.len() as u32,
            hash.as_mut_ptr(),
            hash.len() as u32,
        )
    };
    check_nt(status, || "could not hash the layer's name".to_owned())?;
    let mut id: [u8; 16] = hash[..16].try_into().expect("16 of 20 bytes");
    id[6] = (id[6] & 0x0f) | 0x50;
    id[8] = (id[8] & 0x3f) | 0x80;
    Ok(Guid::from_u128(u128::from_be_bytes(id)))
}

/// Describes `layers` for HCS, from the topmost down to the base layer, such
/// as to mount a [`Sandbox`](super::Sandbox) on them. Each gets its
/// [`layer_id`], the same one that
/// [`layers::import_layer`](crate::layers::import_layer) uses.
pub fn layer_data<P: AsRef<Path>>(layers: &[P]) -> Result<LayerData> {
    let layers = layers
        .iter()
        .map(|path| {
            let path = path.as_ref();
            Ok(Layer {
                id: layer_id(path)?,
                path: host_path(path),
                path_type: PathType::AbsolutePath,
                cache: None,
            })
        })
        .collect::<Result<_>>()?;
    Ok(LayerData {
        layers,
        ..LayerData::default()
    })
}
