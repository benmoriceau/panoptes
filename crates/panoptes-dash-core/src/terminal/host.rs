//! Deciding which terminal application hosts a process chain.

use super::process::ProcEntry;
use std::path::Path;

/// The terminal application (or other macOS app) a session runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostTerminal {
    /// Apple's Terminal.app.
    TerminalApp,
    /// iTerm2.
    ITerm2,
    /// WezTerm; `pid` is the WezTerm process found in the chain.
    WezTerm {
        /// PID of the WezTerm process.
        pid: u32,
    },
    /// kitty; `pid` is the kitty process found in the chain.
    Kitty {
        /// PID of the kitty process.
        pid: u32,
    },
    /// Some other macOS app bundle, e.g. an IDE's integrated terminal.
    AppBundle {
        /// Path of the `.app` bundle.
        bundle_path: String,
        /// PID of the app's process.
        pid: u32,
    },
    /// Nothing recognisable in the chain.
    Unknown,
}

/// The result of [`detect_host_terminal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDetection {
    /// The outermost recognised host.
    pub host: HostTerminal,
    /// Whether a `tmux` process sits between the session and its host.
    pub behind_tmux: bool,
}

/// Scans a process chain (nearest first) for a known terminal, noting any `tmux` on the way.
///
/// A known terminal wins as soon as it is seen; otherwise the first macOS app bundle is used.
pub fn detect_host_terminal(chain: &[ProcEntry]) -> HostDetection {
    let mut behind_tmux = false;
    let mut first_bundle: Option<HostTerminal> = None;

    for entry in chain {
        let lower = entry.comm.to_ascii_lowercase();
        let file_name = Path::new(&entry.comm)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        if file_name == "tmux" || lower.contains("/tmux") {
            behind_tmux = true;
        }
        if let Some(host) = known_terminal(entry, &lower, &file_name) {
            return HostDetection { host, behind_tmux };
        }
        if first_bundle.is_none()
            && let Some(bundle_path) = extract_macos_app_bundle(&entry.comm)
        {
            first_bundle = Some(HostTerminal::AppBundle {
                bundle_path,
                pid: entry.pid,
            });
        }
    }

    HostDetection {
        host: first_bundle.unwrap_or(HostTerminal::Unknown),
        behind_tmux,
    }
}

fn known_terminal(entry: &ProcEntry, lower: &str, file_name: &str) -> Option<HostTerminal> {
    let comm = entry.comm.as_str();
    if comm.contains("/Terminal.app/") || comm.ends_with("/Terminal") {
        Some(HostTerminal::TerminalApp)
    } else if comm.contains("/iTerm.app/")
        || comm.contains("/iTerm2.app/")
        || file_name.starts_with("iterm")
    {
        Some(HostTerminal::ITerm2)
    } else if lower.contains("wezterm") {
        Some(HostTerminal::WezTerm { pid: entry.pid })
    } else if lower.contains("/kitty.app/") || file_name == "kitty" {
        Some(HostTerminal::Kitty { pid: entry.pid })
    } else {
        None
    }
}

/// `"/Applications/X.app/Contents/MacOS/x"` → `"/Applications/X.app"`.
pub fn extract_macos_app_bundle(comm: &str) -> Option<String> {
    if let Some(idx) = comm.find(".app/") {
        Some(comm[..idx + 4].to_string())
    } else if comm.ends_with(".app") {
        Some(comm.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::testing::proc;
    use rstest::rstest;

    fn detection(host: HostTerminal, behind_tmux: bool) -> HostDetection {
        HostDetection { host, behind_tmux }
    }

    fn app(pid: u32, comm: &str) -> ProcEntry {
        proc(pid, 1, None, comm)
    }

    #[test]
    fn detects_terminal_app_above_the_shell() {
        let chain = [
            proc(75076, 75055, Some("/dev/ttys005"), "agent-cli"),
            proc(75055, 704, Some("/dev/ttys005"), "-fish"),
            app(
                704,
                "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal",
            ),
        ];
        assert_eq!(
            detect_host_terminal(&chain),
            detection(HostTerminal::TerminalApp, false)
        );
    }

    #[test]
    fn notes_tmux_between_the_session_and_iterm2() {
        let chain = [
            proc(500, 400, Some("/dev/ttys010"), "agent-cli"),
            proc(400, 300, None, "/opt/homebrew/bin/tmux"),
            app(300, "/Applications/iTerm.app/Contents/MacOS/iTerm2"),
        ];
        assert_eq!(
            detect_host_terminal(&chain),
            detection(HostTerminal::ITerm2, true)
        );
    }

    #[test]
    fn falls_back_to_the_app_bundle_of_an_ide_behind_tmux() {
        let chain = [
            proc(500, 400, Some("/dev/ttys010"), "agent-cli"),
            proc(400, 300, None, "/opt/homebrew/bin/tmux"),
            app(
                300,
                "/Applications/Visual Studio Code.app/Contents/MacOS/Electron",
            ),
        ];
        assert_eq!(
            detect_host_terminal(&chain),
            detection(
                HostTerminal::AppBundle {
                    bundle_path: "/Applications/Visual Studio Code.app".into(),
                    pid: 300,
                },
                true
            )
        );
    }

    #[test]
    fn falls_back_to_an_ide_app_bundle() {
        let chain = [
            proc(900, 79875, Some("/dev/ttys009"), "agent-cli"),
            app(
                79875,
                "/Applications/Example IDE.app/Contents/MacOS/Electron",
            ),
        ];
        assert_eq!(
            detect_host_terminal(&chain),
            detection(
                HostTerminal::AppBundle {
                    bundle_path: "/Applications/Example IDE.app".into(),
                    pid: 79875,
                },
                false
            )
        );
    }

    #[rstest]
    #[case::wezterm_gui(
        "/Applications/WezTerm.app/Contents/MacOS/wezterm-gui",
        HostTerminal::WezTerm { pid: 10 }
    )]
    #[case::kitty_app("/Applications/kitty.app/Contents/MacOS/kitty", HostTerminal::Kitty { pid: 10 })]
    #[case::kitty_bare("kitty", HostTerminal::Kitty { pid: 10 })]
    #[case::terminal_binary("/usr/local/bin/Terminal", HostTerminal::TerminalApp)]
    #[case::iterm2_app("/Applications/iTerm2.app/Contents/MacOS/iTerm2", HostTerminal::ITerm2)]
    #[case::iterm2_bare("iterm2", HostTerminal::ITerm2)]
    fn recognises_each_terminal(#[case] comm: &str, #[case] expected: HostTerminal) {
        assert_eq!(
            detect_host_terminal(&[app(10, comm)]),
            detection(expected, false)
        );
    }

    #[test]
    fn reports_unknown_behind_tmux_when_nothing_matches() {
        let chain = [app(16, "tmux"), app(17, "/bin/zsh")];
        assert_eq!(
            detect_host_terminal(&chain),
            detection(HostTerminal::Unknown, true)
        );
    }

    #[test]
    fn prefers_the_nearest_app_bundle() {
        let chain = [
            app(20, "/Applications/First.app/Contents/MacOS/first"),
            app(21, "/Applications/Second.app/Contents/MacOS/second"),
        ];
        assert_eq!(
            detect_host_terminal(&chain).host,
            HostTerminal::AppBundle {
                bundle_path: "/Applications/First.app".into(),
                pid: 20,
            }
        );
    }

    #[rstest]
    #[case::inside_bundle(
        "/Applications/Ghostty.app/Contents/MacOS/ghostty",
        Some("/Applications/Ghostty.app")
    )]
    #[case::bundle_itself("/Applications/Warp.app", Some("/Applications/Warp.app"))]
    #[case::plain_binary("/usr/bin/zsh", None)]
    fn extracts_app_bundles(#[case] comm: &str, #[case] expected: Option<&str>) {
        assert_eq!(extract_macos_app_bundle(comm).as_deref(), expected);
    }
}
