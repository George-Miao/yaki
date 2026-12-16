use std::{
    env,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

mod status;

const USAGE: &str = "Usage: yaki status\n\n  status    Show power flow for each system battery.";

fn main() -> ExitCode {
    run().unwrap_or_else(|error| {
        eprintln!("yaki: Cannot write output: {error}");
        ExitCode::FAILURE
    })
}

fn run() -> io::Result<ExitCode> {
    let mut args = env::args_os().skip(1);
    let command = args.next();
    if let Some(extra) = args.next() {
        eprintln!("yaki: Unexpected argument {extra:?}\n{USAGE}");
        return Ok(ExitCode::from(2));
    }

    let mut out = io::stdout().lock();
    match command {
        Some(cmd) if cmd == "status" => status::show(
            Path::new("/sys/class/power_supply"),
            out,
            io::stderr().lock(),
        ),
        Some(cmd) if cmd != "--help" && cmd != "-h" => {
            eprintln!("yaki: Unknown command {cmd:?}\n{USAGE}");
            Ok(ExitCode::from(2))
        }
        _ => {
            writeln!(out, "{USAGE}")?;
            Ok(ExitCode::SUCCESS)
        }
    }
}
