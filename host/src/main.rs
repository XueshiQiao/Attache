//! attache-host: the host side of Attaché.
//!
//! One binary, one subcommand per job, each run as its own short process by
//! whoever needs it (see `fsutil` for how they share state without talking
//! to each other). Files go to the phone with `attache-host send`; the name
//! `attache-send` was dropped in 0.3.36 (issue #53): one program, one name.

mod agents;
mod ask;
mod agy_transcript;
mod chat;
mod config;
mod daemon;
mod claude_transcript;
mod folder;
mod follow;
mod fsutil;
mod github;
mod guard;
mod host;
mod input;
mod mermaid;
mod model;
mod panes;
mod paths;
mod prices;
mod screen;
mod send;
mod sftp;
mod setup;
mod show;
mod skill;
mod statusline;
mod storage;
mod time;
mod tmux;
mod usage;
#[cfg(target_os = "macos")]
mod watch;
mod projects;
mod split;
mod fork;
mod restore;
mod resume;
mod tags;
mod icons;

use serde_json::json;

/// The version of what other programs read from this one: the output of
/// every subcommand and the files under the state folder. Fields are only
/// ever added within one protocol; anything else raises it, and a client
/// that does not know the new number says so instead of misreading.
pub const PROTOCOL: u32 = 2;

fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    let rest: Vec<String> = args.split_off(1.min(args.len()));
    std::process::exit(dispatch(&rest));
}

fn dispatch(args: &[String]) -> i32 {
    let (cmd, rest) = match args.split_first() {
        Some((c, r)) => (c.as_str(), r),
        None => ("help", &[][..]),
    };
    match cmd {
        "version" | "--version" => {
            println!(
                "{}",
                json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "protocol": PROTOCOL,
                    "os": std::env::consts::OS,
                    "arch": std::env::consts::ARCH,
                })
            );
            0
        }
        "send" => send::run(rest),
        "sftp" => sftp::run(rest),
        "storage" => storage::run(rest),
        "daemon" => daemon::run(rest),
        "connect" => daemon::run_connect(rest),
        "device" => daemon::run_device(rest),
        "agents" => agents::run(rest, &host::RealHost),
        "seen" => agents::run_seen(rest),
        "rename" => agents::run_rename(rest),
        "follow" => follow::run(rest),
        "input" => input::run(rest),
        "screen" => screen::run(rest),
        "models" => model::run_list(rest),
        "model" => model::run(rest),
        "conversations" => resume::run_list(rest),
        "resume" => resume::run_resume(rest),
        "statusline" => statusline::run(rest),
        "usage" => usage::run(rest),
        "projects" => projects::run_list(rest),
        "project" => projects::run(rest),
        "folder" => folder::run(rest),
        "split" => split::run(rest),
        "fork" => fork::run(rest),
        "pane" => panes::run(rest),
        "ask" => ask::run(rest),
        "show" => show::run(rest),
        "tags" => tags::run_list(rest),
        "cards" => restore::run_cards(),
        "restore" => restore::run(rest),
        "tag" => tags::run(rest),
        "icons" => icons::run(rest),
        "mermaid" => mermaid::run(rest),
        "github" => github::run(rest),
        "prices" => prices::run(rest),
        "guard" => guard::run(rest),
        "setup" => setup::run_setup(),
        "uninstall" => setup::run_uninstall(),
        _ => {
            eprintln!(
                "attache-host {}\n\nFor an agent, panes to work in beside its own: attache-host pane help\n\nUsage:\n  attache-host version\n  attache-host send <file>...\n  attache-host agents [--pane %N]\n  attache-host seen <kind> <conversation>\n  attache-host rename <%pane> --name <base64>\n  attache-host follow <claude|agy> <transcript> [--before <offset>]\n  attache-host input <%pane> --text <base64> [--enter] | --key <name> --if <approval:<fingerprint>|panel|working>\n  attache-host screen <%pane>\n  attache-host models <claude|agy>\n  attache-host model <%pane> --set <base64 id> [--effort <level>] [--reread]\n  attache-host conversations <%pane>\n  attache-host resume <%pane> --to <conversation>\n  attache-host usage [--watch]\n  attache-host projects\n  attache-host project save [--id <id>] --name <base64> --path <base64> --command <base64>\n  attache-host project remove <id>\n  attache-host project open <id> --session <$N>\n  attache-host project draft <@window>\n  attache-host project commands [--set <base64>]\n  attache-host folder create --name <base64> --in <base64> --command <base64> --session <$N>\n  attache-host split <%pane> [--down] [--shell]\n  attache-host fork <%pane> [--before <key> | --through <key>] [--right | --down | --window <$N>]\n  attache-host pane open|list|say|wait|read|close ...   (for agents)\n  attache-host ask --prompt <text|-> [--text <text|-> | --clipboard] ...   (from other apps; `ask help`)\n  attache-host show <@window>\n  attache-host restore [record | resume <card>]\n  attache-host icons [--data]\n  attache-host mermaid --source <base64> [--dark] [--scale <1-4>] [--inline]\n  attache-host github prs|issues --path <base64> [--state <state>] [--limit N] [--after <cursor>]\n  attache-host github pr|issue <number> --path <base64>\n  attache-host prices [update]\n  attache-host guard <mask|restore|run|hook|test|rules|events|reveal|vault|status|install|uninstall|pause> ...\n  attache-host setup | uninstall\n  attache-host daemon [stop] | connect\n  attache-host sftp   (an SFTP server on stdin and stdout)\n  attache-host storage setup | status | test [--page <file.html>] | test --clean\n  attache-host device list | logs|timings [--device ID] [-n N] [--follow] | call <kind> [--args JSON] [--device ID]\n  attache-host statusline claude   (run by Claude Code)",
                env!("CARGO_PKG_VERSION")
            );
            if cmd == "help" || cmd == "--help" {
                0
            } else {
                2
            }
        }
    }
}
