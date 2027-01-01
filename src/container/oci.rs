// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The `process` of an [OCI runtime specification], which describes a process in
//! a Linux container.
//!
//! [OCI runtime specification]: https://github.com/opencontainers/runtime-spec/blob/main/config.md#process

use serde_json::{Value, json};

/// Where programs are, as in Docker and containerd.
pub(super) const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// The terminal that programs write for, as in Docker and containerd.
pub(super) const TERM: &str = "xterm";

/// What root can do in a container, as in Docker and containerd.
const CAPABILITIES: [&str; 14] = [
    "CAP_AUDIT_WRITE",
    "CAP_CHOWN",
    "CAP_DAC_OVERRIDE",
    "CAP_FOWNER",
    "CAP_FSETID",
    "CAP_KILL",
    "CAP_MKNOD",
    "CAP_NET_BIND_SERVICE",
    "CAP_NET_RAW",
    "CAP_SETFCAP",
    "CAP_SETGID",
    "CAP_SETPCAP",
    "CAP_SETUID",
    "CAP_SYS_CHROOT",
];

/// A shell that runs as root.
pub(crate) fn process() -> Value {
    json!({
        "args": ["/bin/sh"],
        "cwd": "/",
        "env": [format!("PATH={PATH}")],
        "user": { "uid": 0, "gid": 0 },
        "capabilities": {
            "bounding": CAPABILITIES,
            "effective": CAPABILITIES,
            "permitted": CAPABILITIES,
        },
        "noNewPrivileges": true,
    })
}

/// Sets a variable in the environment of `process`.
pub(super) fn set_env(process: &mut Value, name: &str, value: &str) {
    let mut env = process["env"].as_array().cloned().unwrap_or_default();
    env.retain(|variable| !is_variable(variable, name));
    env.push(format!("{name}={value}").into());
    process["env"] = env.into();
}

fn is_variable(variable: &Value, name: &str) -> bool {
    let pair = variable.as_str().and_then(|pair| pair.split_once('='));
    pair.is_some_and(|(found, _)| found == name)
}

/// Gives `process` a terminal of this size, in characters.
pub(super) fn set_console(process: &mut Value, width: u16, height: u16) {
    process["terminal"] = true.into();
    process["consoleSize"] = json!({ "height": height, "width": width });
    let env = process["env"].as_array();
    if !env.is_some_and(|env| env.iter().any(|variable| is_variable(variable, "TERM"))) {
        set_env(process, "TERM", TERM);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_variable_is_replaced() {
        let mut process = process();
        process["env"] = json!(["PATH=/bin", "PATHS=1", "A=1=2"]);
        set_env(&mut process, "PATH", "/sbin");
        set_env(&mut process, "A", "3=4");
        assert_eq!(process["env"], json!(["PATHS=1", "PATH=/sbin", "A=3=4"]));
    }

    #[test]
    fn a_console_has_a_kind() {
        let mut process = json!({});
        set_console(&mut process, 80, 25);
        assert_eq!(process["consoleSize"], json!({ "height": 25, "width": 80 }));
        assert_eq!(process["env"], json!(["TERM=xterm"]));
        set_env(&mut process, "TERM", "vt100");
        set_console(&mut process, 80, 25);
        assert_eq!(process["env"], json!(["TERM=vt100"]));
    }
}
