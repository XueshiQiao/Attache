//! The daemon on the host and the command that reaches it. Design and the
//! reasons for it: `docs/phone-connection.md`; the protocol a client
//! speaks: `host/README.md`, "The daemon".

mod connect;
mod device;
pub mod frame;
mod kinds;
pub mod outbox;
pub mod proto;
mod server;

/// `attache-host daemon [stop]`.
pub fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        None => server::serve(),
        Some("stop") => connect::stop(),
        Some(other) => {
            eprintln!("attache-host daemon: unknown argument {other}\nUsage: attache-host daemon [stop]");
            2
        }
    }
}

/// `attache-host connect`.
pub fn run_connect(args: &[String]) -> i32 {
    if !args.is_empty() {
        eprintln!("Usage: attache-host connect");
        return 2;
    }
    connect::run()
}

/// `attache-host device …`.
pub fn run_device(args: &[String]) -> i32 {
    device::run(args)
}
