// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The command lines of Windows programs, and of `cmd.exe`, which runs batch
//! files.
//!
//! cmd first replaces the variables between percent signs, also in quotes. Then
//! it splits the line at characters like `&`, except in quotes and after a
//! caret. Nothing in a program's name or an argument may mean anything to it in
//! these steps.

use winerror_rs::Result;

use crate::error::invalid;

/// What ends a line for cmd, which ignores the rest. Ctrl+Z does in a batch file.
const LINE_BREAKS: [char; 4] = ['\0', '\r', '\n', '\u{1a}'];

/// The longest command that cmd takes, in UTF-16 units.
const MAX_LENGTH: usize = 8191;

/// The commands that are a part of cmd.
const BUILT_IN: &[&str] = &[
    "assoc", "break", "call", "cd", "chdir", "cls", "color", "copy", "date", "del", "dir", "dpath",
    "echo", "endlocal", "erase", "exit", "for", "ftype", "goto", "if", "keys", "md", "mkdir",
    "mklink", "move", "path", "pause", "popd", "prompt", "pushd", "rd", "rem", "ren", "rename",
    "rmdir", "set", "setlocal", "shift", "start", "time", "title", "type", "ver", "verify", "vol",
];

/// `path` with backslashes, and without `\\?\` if it is on a drive.
pub(super) fn usual_form(path: &str) -> String {
    let path = path.replace('/', r"\");
    match path.strip_prefix(r"\\?\") {
        Some(rest) if rest.get(1..2) == Some(":") => rest.to_owned(),
        _ => path,
    }
}

/// Adds `arg` to `line`, quoted so that the C runtime's parser, which most
/// programs use, gets it back unchanged.
pub(super) fn push_arg(line: &mut String, arg: &str) {
    if !line.is_empty() {
        line.push(' ');
    }
    if arg.is_empty() || arg.contains([' ', '\t', '\n', '\u{b}', '"']) {
        push_quoted(line, arg);
    } else {
        line.push_str(arg);
    }
}

/// Adds `arg` in quotes, as [`push_arg`] does if it has to.
pub(super) fn push_quoted(line: &mut String, arg: &str) {
    line.push('"');
    let mut backslashes = 0;
    for char in arg.chars() {
        match char {
            '\\' => backslashes += 1,
            // Backslashes only count before a quote, where they are doubled.
            '"' => {
                line.extend(std::iter::repeat_n('\\', backslashes + 1));
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
        line.push(char);
    }
    line.extend(std::iter::repeat_n('\\', backslashes));
    line.push('"');
}

pub(super) fn ends_in(program: &str, extensions: &[&str]) -> bool {
    let program = program.to_ascii_lowercase();
    extensions.iter().any(|end| program.ends_with(end))
}

/// Whether it takes cmd to run `program`.
pub(super) fn is_batch_file(program: &str) -> bool {
    ends_in(program, &[".bat", ".cmd"])
}

/// Whether `text` means itself to cmd and to the C runtime. A backslash at its
/// end doesn't, if a batch file puts quotes around it.
pub(super) fn is_plain(text: &str) -> bool {
    let plain = |char: char| char.is_ascii_alphanumeric() || r"-_./\:$#".contains(char);
    !text.is_empty() && text.chars().all(plain) && !text.ends_with('\\')
}

/// Keeps cmd from taking what follows a percent sign for a variable's name,
/// also in quotes. It replaces `%cd:~,%` with the first 0 characters of the
/// current folder, and doesn't look at the percent sign before that again.
pub(super) fn escape_percent(text: &str) -> String {
    text.replace('%', "%%cd:~,%")
}

/// Adds an argument for a batch file to a command, after a space. It means
/// nothing to cmd there, nor in the batch file's lines, which it becomes a part of.
pub(super) fn push_batch_arg(command: &mut String, arg: &str) {
    command.push(' ');
    if is_plain(arg) {
        command.push_str(arg);
        return;
    }
    let mut quoted = String::new();
    push_quoted(&mut quoted, arg);
    // It keeps its quotes, and a quote in it is doubled, since cmd would take the
    // one in `\"` for the end.
    let inner = quoted[1..quoted.len() - 1].replace(r#"\""#, r#""""#);
    command.push_str(&escape_percent(&format!("\"{inner}\"")));
}

/// How a command names the program or batch file that it begins with.
pub(super) fn program_in_command(program: &str) -> Result<String> {
    if program.contains('"') {
        return Err(invalid(format!("{program} can't be a program's name")));
    }
    // cmd never takes a name in quotes for a command of its own. But a batch
    // file that it finds in `PATH` by such a name gets a wrong `%~dp0`.
    let first = program.split(['.', '\\', ':']).next().unwrap_or_default();
    let built_in = BUILT_IN.contains(&first.to_ascii_lowercase().as_str());
    if is_batch_file(program) && is_plain(program) && !first.is_empty() && !built_in {
        Ok(program.to_owned())
    } else {
        Ok(format!("\"{}\"", escape_percent(program)))
    }
}

/// The command line of a `cmd.exe` that runs `command`, without what a user or the
/// registry can set cmd up to do.
pub(super) fn cmd_line(command: &str) -> Result<String> {
    if command.contains(LINE_BREAKS) {
        return Err(invalid(
            "cmd.exe can't take a command with line breaks, null characters or Ctrl+Z",
        ));
    }
    // With /s, it removes only the outer quotes. For a batch file, Windows itself
    // starts cmd without them, and then the quotes in the command end elsewhere.
    let line = format!(r#"cmd.exe /d /e:on /v:off /s /c "{command}""#);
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
    use super::*;

    #[test]
    fn arguments_are_quoted_when_needed() {
        for (arg, expected) in [
            ("plain", "plain"),
            ("", r#""""#),
            ("two words", r#""two words""#),
            (r"C:\a\", r"C:\a\"),
            (r"C:\a b\", r#""C:\a b\\""#),
            (r#"say "hi""#, r#""say \"hi\"""#),
            (r#"a\"b"#, r#""a\\\"b""#),
        ] {
            let mut line = String::new();
            push_arg(&mut line, arg);
            assert_eq!(line, expected);
        }
    }
}
