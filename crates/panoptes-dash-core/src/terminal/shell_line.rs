//! The command line that launches type into the user's login shell.
//!
//! iTerm2 and Terminal.app cannot start an argv directly: their AppleScript commands type a
//! line into whatever login shell the new tab runs. [`shell_command_line`] builds that line so
//! that `sh`, `bash`, `zsh` and `fish` (3.4 or later) all read back exactly the given values,
//! and so that no character in them is a key the shell's line editor acts on.

use super::error::TerminalError;

/// A tab that is safe to type: a real one is the completion key, even inside quotes.
const TYPED_TAB: &str = r#""$(printf '\t')""#;

/// Builds the line `cd <cwd> && <program> <args…>`, with every word quoted by [`shell_quote`].
///
/// # Errors
/// [`TerminalError::UntypableCharacter`] if a value holds a control character other than a
/// newline or a tab. Quotes do not stop a line editor from acting on such a character
/// (Ctrl+C would drop the quoted line and run what follows it), so it is never typed.
pub(super) fn shell_command_line(
    cwd: &str,
    program: &str,
    args: &[String],
) -> Result<String, TerminalError> {
    let mut line = format!(
        "cd {} && {}",
        typed_word("working directory", cwd)?,
        typed_word("program", program)?
    );
    for arg in args {
        line.push(' ');
        line.push_str(&typed_word("argument", arg)?);
    }
    Ok(line)
}

/// [`shell_quote`] for a `value` that can be typed; `what` names it in the error.
fn typed_word(what: &'static str, value: &str) -> Result<String, TerminalError> {
    match value
        .chars()
        .find(|&ch| ch.is_control() && ch != '\n' && ch != '\t')
    {
        Some(ch) => Err(TerminalError::UntypableCharacter { what, ch }),
        None => Ok(shell_quote(value)),
    }
}

/// Quotes `value` as one word that means the same in `sh`, `bash`, `zsh` and `fish`.
///
/// Everything goes in single quotes except `'` and `\`, which are written as `\'` and `\\`
/// between them, and tabs, which become [`TYPED_TAB`]. A backslash must stay outside because
/// the shells disagree about it inside single quotes: it is literal in POSIX shells, but in
/// fish `\'` and `\\` are escapes there. A newline is literal inside single quotes everywhere,
/// and typing one there only continues the line.
fn shell_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".into();
    }
    let mut quoted = String::with_capacity(value.len() + 2);
    let mut in_quotes = false;
    for ch in value.chars() {
        let bare = matches!(ch, '\'' | '\\' | '\t');
        // Open the quotes before the first quoted character, close them before a bare one.
        if bare == in_quotes {
            quoted.push('\'');
            in_quotes = !in_quotes;
        }
        match ch {
            '\'' => quoted.push_str(r"\'"),
            '\\' => quoted.push_str(r"\\"),
            '\t' => quoted.push_str(TYPED_TAB),
            _ => quoted.push(ch),
        }
    }
    if in_quotes {
        quoted.push('\'');
    }
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{CommandRunner, CommandSpec, SystemRunner};
    use proptest::prelude::*;
    use rstest::rstest;
    use std::path::Path;
    use tempfile::TempDir;

    /// Values that a wrong quoting rule changes, splits, or runs.
    const NASTY_VALUES: &[&str] = &[
        "",
        " ",
        "plain",
        "two  words ",
        "'",
        "'''",
        "it's",
        "\\",
        "\\\\\\",
        "ends in \\",
        "\\d+ and \\\\n",
        "\\'",
        "'\\",
        "a\\'; echo INJECTED #",
        "a'; echo INJECTED #",
        "\"double\" \\\"",
        "$HOME ${HOME} $(echo INJECTED) `echo INJECTED` (echo INJECTED)",
        "; echo INJECTED | cat & echo INJECTED > /dev/null",
        "!! !$ hey! \\!x",
        "100% %s %d %%",
        "~ ~root *? [a-z] {a,b} #c ^a^b =ls",
        "-n",
        "--flag=x",
        "line 1\nline 2\n\n  line 4\\\n",
        "\n",
        "\t",
        "\ttabs\t\there\t",
        "README.m\t; echo INJECTED #",
        "é 日本語 🦀 \u{a0}\u{200d}",
    ];

    #[rstest]
    #[case::plain("agent-cli", "'agent-cli'")]
    #[case::spaces("/tmp/my repo", "'/tmp/my repo'")]
    #[case::metachars("$(rm -rf /) `id`; !! % ~", "'$(rm -rf /) `id`; !! % ~'")]
    #[case::leading_dash("-n", "'-n'")]
    #[case::newline("a\nb", "'a\nb'")]
    #[case::unicode("é 🦀", "'é 🦀'")]
    #[case::empty("", "''")]
    #[case::single_quote("it's", r"'it'\''s'")]
    #[case::only_quotes("''", r"\'\'")]
    #[case::backslash(r"a\d", r"'a'\\'d'")]
    #[case::trailing_backslash(r"a\", r"'a'\\")]
    #[case::only_backslashes(r"\\", r"\\\\")]
    #[case::escaped_quote(r"a\'b", r"'a'\\\''b'")]
    #[case::tab("a\tb", r#"'a'"$(printf '\t')"'b'"#)]
    fn quotes_every_value_as_one_word(#[case] raw: &str, #[case] expected: &str) {
        assert_eq!(shell_quote(raw), expected);
    }

    #[test]
    fn command_line_quotes_cwd_program_and_args() {
        let line = shell_command_line(
            "/tmp/a'b",
            "agy",
            &["--prompt-interactive".into(), r"$(whoami) \d".into()],
        )
        .unwrap();
        assert_eq!(
            line,
            r"cd '/tmp/a'\''b' && 'agy' '--prompt-interactive' '$(whoami) '\\'d'"
        );
    }

    #[rstest]
    #[case::ctrl_c_in_cwd("/tmp/a\u{3}b", "agy", "x", "working directory", '\u{3}')]
    #[case::escape_in_program("/tmp", "a\u{1b}gy", "x", "program", '\u{1b}')]
    #[case::carriage_return_in_arg("/tmp", "agy", "a\rb", "argument", '\r')]
    #[case::delete_in_arg("/tmp", "agy", "a\u{7f}", "argument", '\u{7f}')]
    #[case::c1_control_in_arg("/tmp", "agy", "\u{9b}", "argument", '\u{9b}')]
    fn command_line_refuses_control_characters(
        #[case] cwd: &str,
        #[case] program: &str,
        #[case] arg: &str,
        #[case] refused: &str,
        #[case] refused_ch: char,
    ) {
        let err = shell_command_line(cwd, program, &[arg.to_string()]).unwrap_err();
        assert!(
            matches!(
                err,
                TerminalError::UntypableCharacter { what, ch } if what == refused && ch == refused_ch
            ),
            "{err:?}"
        );
    }

    #[derive(Debug, Clone, Copy)]
    enum Rules {
        Posix,
        Fish,
    }

    /// What `word` means under a shell's quoting rules, or `None` if it uses any syntax beyond
    /// single quotes, backslash-escaped punctuation and [`TYPED_TAB`].
    fn read_word(rules: Rules, word: &str) -> Option<String> {
        let mut value = String::new();
        let mut rest = word;
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix(TYPED_TAB) {
                value.push('\t');
                rest = after;
            } else if let Some(after) = rest.strip_prefix('\\') {
                let ch = after.chars().next().filter(char::is_ascii_punctuation)?;
                value.push(ch);
                rest = &after[ch.len_utf8()..];
            } else {
                rest = read_single_quoted(rules, rest.strip_prefix('\'')?, &mut value)?;
            }
        }
        Some(value)
    }

    /// Reads up to the closing quote into `value` and returns what follows it.
    fn read_single_quoted<'a>(rules: Rules, text: &'a str, value: &mut String) -> Option<&'a str> {
        let mut chars = text.chars();
        while let Some(ch) = chars.next() {
            let next = chars.clone().next();
            match (rules, ch, next) {
                (_, '\'', _) => return Some(chars.as_str()),
                (Rules::Fish, '\\', Some(escaped @ ('\'' | '\\'))) => {
                    value.push(escaped);
                    chars.next();
                }
                _ => value.push(ch),
            }
        }
        None
    }

    /// Strings rich in the characters the quoting treats specially.
    fn any_value() -> impl Strategy<Value = String> {
        let ch = prop_oneof![
            4 => prop::sample::select(vec!['\'', '\\', '\t', '\n', '"', '$', '(', ')', '`', '!']),
            1 => any::<char>(),
        ];
        prop::collection::vec(ch, 0..24).prop_map(String::from_iter)
    }

    proptest! {
        #[test]
        fn posix_and_fish_rules_read_back_the_original(value in any_value()) {
            let quoted = shell_quote(&value);
            prop_assert_eq!(read_word(Rules::Posix, &quoted), Some(value.clone()));
            prop_assert_eq!(read_word(Rules::Fish, &quoted), Some(value));
        }

        #[test]
        fn a_tab_is_never_typed(value in any_value()) {
            prop_assert!(!shell_quote(&value).contains('\t'));
        }
    }

    /// The shells on this machine, each with the options that skip the user's configuration.
    /// `/bin/sh` is always included, so its absence fails the test.
    fn installed_shells() -> Vec<Vec<&'static str>> {
        let mut shells = vec![vec!["/bin/sh"]];
        for shell in [
            vec!["bash", "--noprofile", "--norc"],
            vec!["zsh", "-f"],
            vec!["fish", "--no-config"],
        ] {
            let found = SystemRunner::new()
                .run(&CommandSpec::new("/bin/sh").args(["-c", "command -v \"$1\"", "sh", shell[0]]))
                .unwrap();
            if found.success {
                shells.push(shell);
            } else {
                eprintln!("skipping {}: not installed", shell[0]);
            }
        }
        shells
    }

    /// What `shell` prints when it runs `line`, with `home` as its home directory.
    fn run_line(shell: &[&str], home: &Path, line: &str) -> String {
        let home = home.to_str().unwrap();
        let spec = CommandSpec::new("env")
            .args([
                format!("HOME={home}"),
                format!("XDG_CONFIG_HOME={home}"),
                format!("XDG_DATA_HOME={home}"),
                format!("XDG_CACHE_HOME={home}"),
            ])
            .args(shell.iter().copied())
            .args(["-c", line]);
        let output = SystemRunner::new().run(&spec).unwrap();
        assert!(
            output.success,
            "{shell:?} failed on {line:?}: {}",
            output.stderr_text()
        );
        String::from_utf8(output.stdout).unwrap()
    }

    #[test]
    fn every_installed_shell_reads_back_the_original() {
        let home = TempDir::new().unwrap();
        for shell in installed_shells() {
            eprintln!("checking {}", shell[0]);
            for value in NASTY_VALUES {
                let line = format!("printf '%s' {}", shell_quote(value));
                assert_eq!(&run_line(&shell, home.path(), &line), value, "{shell:?}");
            }
        }
    }

    #[test]
    fn every_installed_shell_runs_the_command_line_with_exact_argv_and_cwd() {
        let home = TempDir::new().unwrap();
        let cwd = home
            .path()
            .canonicalize()
            .unwrap()
            .join("it's \\'; echo INJECTED\t$(x)\n#\\");
        std::fs::create_dir(&cwd).unwrap();
        let cwd = cwd.to_str().unwrap();

        // `sh -c <script> sh <values…>` prints its working directory, then each argument.
        let mut args = vec![
            "-c".to_string(),
            r#"pwd -P; for arg; do printf '<%s>\n' "$arg"; done"#.to_string(),
            "sh".to_string(),
        ];
        args.extend(NASTY_VALUES.iter().map(ToString::to_string));
        let line = shell_command_line(cwd, "/bin/sh", &args).unwrap();

        let mut expected = format!("{cwd}\n");
        for value in NASTY_VALUES {
            expected.push_str(&format!("<{value}>\n"));
        }
        for shell in installed_shells() {
            assert_eq!(run_line(&shell, home.path(), &line), expected, "{shell:?}");
        }
    }
}
