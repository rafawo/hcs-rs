// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The command line of `cmd.exe`, which starts a container's programs.

use winerror_rs::Result;

use super::super::quoting::{
    cmd_line, ends_in, escape_percent, is_batch_file, is_plain, program_in_command, push_batch_arg,
    push_quoted, usual_form,
};
use crate::error::invalid;

/// What cmd exits with if it can't go to the folder. No program is likely to
/// have this code.
pub(super) const NO_FOLDER: u32 = 0x4843_5346;

/// The path of `program`, with its extension. Without one, cmd may find a batch
/// file, whose arguments need other quotes.
pub(super) fn program_path(program: &str) -> String {
    let mut path = usual_form(program);
    if !is_batch_file(&path) && !ends_in(&path, &[".com", ".exe"]) {
        path.push_str(".exe");
    }
    path
}

/// Adds an argument for `program` to a command line, after a space.
pub(super) fn push_shell_arg(line: &mut String, program: &str, arg: &str) {
    if is_batch_file(program) {
        return push_batch_arg(line, arg);
    }
    line.push(' ');
    if is_plain(arg) {
        line.push_str(arg);
        return;
    }
    let mut quoted = String::new();
    push_quoted(&mut quoted, arg);
    let mut escaped = String::new();
    for char in quoted.chars() {
        if "()!^\"<>&|".contains(char) {
            escaped.push('^');
        }
        escaped.push(char);
    }
    line.push_str(&escape_percent(&escaped));
}

/// The line that goes to `folder`, and starts `program` with `arguments` there.
pub(super) fn shell_line(folder: &str, program: &str, arguments: &str) -> Result<String> {
    // cmd can't go to others. For a wildcard, it goes to the first that matches.
    if folder.get(1..3) != Some(r":\") || folder.contains(['"', '*', '?', '<', '>']) {
        return Err(invalid(format!("{folder} isn't a folder on a drive")));
    }

    let (folder, program) = (escape_percent(folder), program_in_command(program)?);
    cmd_line(&format!(
        r#"cd /d "{folder}" || exit {NO_FOLDER} & {program}{arguments}"#
    ))
}

#[cfg(test)]
mod tests {
    use winerror_rs::codes;

    use super::*;

    #[test]
    fn arguments_mean_nothing_to_cmd() {
        for (arg, to_program, to_batch_file) in [
            (r"/plain:C:\1.txt", r"/plain:C:\1.txt", r"/plain:C:\1.txt"),
            ("", r#"^"^""#, r#""""#),
            ("two words", r#"^"two words^""#, r#""two words""#),
            (r"ends in\", r#"^"ends in\\^""#, r#""ends in\\""#),
            (r#"" & calc"#, r#"^"\^" ^& calc^""#, r#"""" & calc""#),
            (r#"\" & calc"#, r#"^"\\\^" ^& calc^""#, r#""\\"" & calc""#),
            ("100%", r#"^"100%%cd:~,%^""#, r#""100%%cd:~,%""#),
            ("^", r#"^"^^^""#, r#""^""#),
            ("*", r#"^"*^""#, r#""*""#),
            ("ñ", r#"^"ñ^""#, r#""ñ""#),
        ] {
            for (program, expected) in [("x.exe", to_program), ("x.Bat", to_batch_file)] {
                let mut line = String::new();
                push_shell_arg(&mut line, program, arg);
                assert_eq!(line, format!(" {expected}"));
            }
        }
    }

    #[test]
    fn cmd_goes_to_the_folder_and_runs_one_program() {
        let start =
            r#"cmd.exe /d /e:on /v:off /s /c "cd /d "C:\1%%cd:~,% & 2" || exit 1212371782 & "#;
        for (program, expected) in [
            ("ipconfig", r#""ipconfig.exe""#),
            ("bin/tool.EXE", r#""bin\tool.EXE""#),
            (r"\\?\C:\a & b\1%.com", r#""C:\a & b\1%%cd:~,%.com""#),
            // cmd has a `date` of its own.
            ("date", r#""date.exe""#),
            ("Date.cmd", r#""Date.cmd""#),
            ("npm.cmd", "npm.cmd"),
            ("a&b.cmd", r#""a&b.cmd""#),
            (r".\a.cmd", r#"".\a.cmd""#),
        ] {
            let line = shell_line(r"C:\1% & 2", &program_path(program), " /all").unwrap();
            assert_eq!(line, format!("{start}{expected} /all\""));
        }
    }

    #[test]
    fn what_cmd_cant_do_is_refused() {
        for (folder, program, arguments) in [
            (r"C:\", "x.exe", " two\nlines"),
            (r"C:\", "x.exe", " \u{1a}"),
            (r"C:\", "x\0.exe", ""),
            (r"C:\", r#"" & calc & ".exe"#, ""),
            (r#"C:\" & calc & ""#, "x.exe", ""),
            (r"C:\a*", "x.exe", ""),
            (r"\\server\share", "x.exe", ""),
            ("C:", "x.exe", ""),
        ] {
            let error = shell_line(folder, program, arguments).unwrap_err();
            assert_eq!(error.code(), codes::E_INVALIDARG, "{error:?}");
        }

        let rest = shell_line(r"C:\", "x.exe", "").unwrap().len();
        let longest = "a".repeat(8191 - rest);
        assert!(shell_line(r"C:\", "x.exe", &longest).is_ok());
        assert!(shell_line(r"C:\", "x.exe", &(longest + "a")).is_err());
    }
}
