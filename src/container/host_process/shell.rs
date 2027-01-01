// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The command line of `cmd.exe`, which starts a container's programs.
//!
//! cmd first replaces the variables between percent signs, also in quotes. Then
//! it splits the line at characters like `&`, except in quotes and after a
//! caret. Nothing in a folder, a program's name or an argument may mean
//! anything to it in these steps.

use winerror_rs::Result;

use super::super::command::push_quoted;
use super::usual_form;
use crate::error::invalid;

/// What cmd exits with if it can't go to the folder. No program is likely to
/// have this code.
pub(super) const NO_FOLDER: u32 = 0x4843_5346;

/// The longest command that cmd takes, in UTF-16 units.
const MAX_LENGTH: usize = 8191;

/// The commands that are a part of cmd.
const BUILT_IN: &[&str] = &[
    "assoc", "break", "call", "cd", "chdir", "cls", "color", "copy", "date", "del", "dir", "dpath",
    "echo", "endlocal", "erase", "exit", "for", "ftype", "goto", "if", "keys", "md", "mkdir",
    "mklink", "move", "path", "pause", "popd", "prompt", "pushd", "rd", "rem", "ren", "rename",
    "rmdir", "set", "setlocal", "shift", "start", "time", "title", "type", "ver", "verify", "vol",
];

fn ends_in(program: &str, extensions: &[&str]) -> bool {
    let program = program.to_ascii_lowercase();
    extensions.iter().any(|end| program.ends_with(end))
}

fn is_batch_file(program: &str) -> bool {
    ends_in(program, &[".bat", ".cmd"])
}

/// The path of `program`, with its extension. Without one, cmd may find a batch
/// file, whose arguments need other quotes.
pub(super) fn program_path(program: &str) -> String {
    let mut path = usual_form(program);
    if !is_batch_file(&path) && !ends_in(&path, &[".com", ".exe"]) {
        path.push_str(".exe");
    }
    path
}

/// Whether `text` means itself to cmd and to the C runtime. A backslash at its
/// end doesn't, if a batch file puts quotes around it.
fn is_plain(text: &str) -> bool {
    let plain = |char: char| char.is_ascii_alphanumeric() || r"-_./\:$#".contains(char);
    !text.is_empty() && text.chars().all(plain) && !text.ends_with('\\')
}

/// Keeps cmd from taking what follows a percent sign for a variable's name,
/// also in quotes. It replaces `%cd:~,%` with the first 0 characters of the
/// current folder, and doesn't look at the percent sign before that again.
fn escape_percent(text: &str) -> String {
    text.replace('%', "%%cd:~,%")
}

/// Adds an argument for `program` to a command line, after a space.
pub(super) fn push_shell_arg(line: &mut String, program: &str, arg: &str) {
    line.push(' ');
    if is_plain(arg) {
        line.push_str(arg);
        return;
    }
    let mut quoted = String::new();
    push_quoted(&mut quoted, arg);
    let escaped = if is_batch_file(program) {
        // The argument becomes a part of the batch file's lines, and must mean
        // nothing to cmd there either. So it keeps its quotes, and a quote in
        // it is doubled, since cmd would take the one in `\"` for the end.
        let inner = quoted[1..quoted.len() - 1].replace(r#"\""#, r#""""#);
        format!("\"{inner}\"")
    } else {
        let mut escaped = String::new();
        for char in quoted.chars() {
            if "()!^\"<>&|".contains(char) {
                escaped.push('^');
            }
            escaped.push(char);
        }
        escaped
    };
    line.push_str(&escape_percent(&escaped));
}

/// The line that goes to `folder`, and starts `program` with `arguments` there.
pub(super) fn shell_line(folder: &str, program: &str, arguments: &str) -> Result<String> {
    let texts = [folder, program, arguments];
    // Ctrl+Z is a line break to cmd, at least in a batch file.
    let breaks = ['\0', '\r', '\n', '\u{1a}'];
    if texts.iter().any(|text| text.contains(breaks)) {
        return Err(invalid(
            "a command can't have line breaks, null characters or Ctrl+Z",
        ));
    }
    if program.contains('"') {
        return Err(invalid(format!("{program} can't be a program's name")));
    }
    // cmd can't go to others. For a wildcard, it goes to the first that matches.
    if folder.get(1..3) != Some(r":\") || folder.contains(['"', '*', '?', '<', '>']) {
        return Err(invalid(format!("{folder} isn't a folder on a drive")));
    }

    // cmd never takes a name in quotes for a command of its own. But a batch
    // file that it finds in `PATH` by such a name gets a wrong `%~dp0`.
    let first = program.split(['.', '\\', ':']).next().unwrap_or_default();
    let built_in = BUILT_IN.contains(&first.to_ascii_lowercase().as_str());
    let program = if is_batch_file(program) && is_plain(program) && !first.is_empty() && !built_in {
        program.to_owned()
    } else {
        format!("\"{}\"", escape_percent(program))
    };
    let folder = escape_percent(folder);
    // Without what a user or the registry can set cmd up to do. With /s, it
    // removes only the outer quotes.
    let line = format!(
        r#"cmd.exe /d /e:on /v:off /s /c "cd /d "{folder}" || exit {NO_FOLDER} & {program}{arguments}""#
    );
    let length = line.encode_utf16().count();
    if length > MAX_LENGTH {
        return Err(invalid(format!(
            "the command has {length} characters, and cmd.exe takes {MAX_LENGTH}"
        )));
    }
    Ok(line)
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
