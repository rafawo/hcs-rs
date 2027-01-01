// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! A registry on this computer, with the images that a test makes.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use dkreg::{Client, Descriptor, Digest, ImageRef, media_type};
use serde_json::{Value, json};

/// Answers requests until the test program ends.
pub struct Registry {
    address: String,
    answers: Arc<Answers>,
}

/// The status and content for each tag and digest.
type Answers = Mutex<HashMap<String, (u16, Vec<u8>)>>;

impl Registry {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let answers = Arc::<Answers>::default();
        let shared = answers.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let answers = shared.clone();
                std::thread::spawn(move || answer(stream, &answers));
            }
        });
        Self { address, answers }
    }

    /// A client that gives up at the first error.
    pub fn client(&self) -> Client {
        let client = Client::builder().plain_http(&self.address).retries(0);
        client.build().unwrap()
    }

    /// Sets the answer for a tag or a digest.
    pub fn set(&self, name: &str, status: u16, content: &[u8]) {
        let mut answers = self.answers.lock().unwrap();
        answers.insert(name.to_owned(), (status, content.to_vec()));
    }

    /// The image with this tag.
    pub fn image(&self, tag: &str) -> ImageRef {
        format!("{}/image:{tag}", self.address).parse().unwrap()
    }

    /// Adds content, such as a layer's archive, and returns how manifests refer
    /// to it.
    pub fn add(&self, media_type: &str, content: &[u8]) -> Descriptor {
        let digest = Digest::of(content);
        self.set(&digest.to_string(), 200, content);
        Descriptor::new(media_type, digest, content.len() as u64)
    }

    pub fn add_image(&self, tag: &str, config: &Value, layers: &[Descriptor]) -> ImageRef {
        let config = config.to_string();
        let manifest = json!({
            "schemaVersion": 2,
            "mediaType": media_type::OCI_MANIFEST,
            "config": self.add("application/vnd.oci.image.config.v1+json", config.as_bytes()),
            "layers": layers,
        });
        self.set(tag, 200, manifest.to_string().as_bytes());
        self.image(tag)
    }
}

/// Answers one request. Returns `None` if the client is gone.
fn answer(mut stream: TcpStream, answers: &Answers) -> Option<()> {
    let mut lines = BufReader::new(stream.try_clone().ok()?).lines();
    let request = lines.next()?.ok()?;
    while !lines.next()?.ok()?.is_empty() {}
    let path = request.split(' ').nth(1)?;
    let name = path.rsplit('/').next()?;
    let answer = answers.lock().unwrap().get(name).cloned();
    let (status, content) = answer.unwrap_or((404, Vec::new()));
    let length = content.len();
    let head =
        format!("HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n");
    stream.write_all(head.as_bytes()).ok()?;
    stream.write_all(&content).ok()
}
