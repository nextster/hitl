//! `hitl`: the Homebrew CLI for colleagues and external users — Mac check window + companion iPhone pairing/bridge.

const USAGE: &str = "hitl: a chat's plans, questions, results and requests, answered in one window on the Mac or on iPhone.

Usage:
  hitl setup --name NAME [--she]
                         Once, after `brew install`: the name the verdicts call you by, and the skill
                         `hitl` put where Claude Code and Codex find it. Run it again after an upgrade.
  hitl check ...         A check in the window: a plan before big work, a question, a result,
                         something only the person can do, an explanation. `hitl check --help`.
  hitl queue             What waits in the window, and the answers the calling chat has not read.
  hitl wait [ID|TAG]     Wait for a check and print its verdict; the caller's own newest when none is
                         named. A chat of the Codex app does not wait: the verdict comes as a message.
  hitl drop [ID|TAG]     Take the caller's own check back. --note TEXT says why.
  hitl phone [pair|relay]
                         Pair the companion iPhone app (TestFlight) by QR code (`hitl phone pair --qr`)
                         or clipboard link (`hitl phone pair --copy`), and manage an optional relay.
  hitl t3-connect        Connect T3 Code for automatic verdict delivery.
  hitl --version         Which build this is.

The window runs while checks wait and exits. Everything hitl keeps is in ~/.hitl.
";

fn main() {
    hitl::window::set_panel_hook(hitl_phone::bridge::ensure);
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let code = match arguments.first().map(String::as_str) {
        None | Some("-h" | "--help" | "help") => {
            print!("{USAGE}");
            0
        }
        Some("phone") => hitl_phone::commands::main(&arguments[1..]),
        _ => hitl::dispatch(arguments),
    };
    hitl::common::exit(code)
}
