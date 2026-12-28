// A command with its own SELinux entry point must never dispatch another tool.
use bare::cli;
bare::program!(main);

fn main(argv: bare::rt::Args) -> i32 {
    let name = env!("CARGO_BIN_NAME").as_bytes();
    let args = argv.iter().collect::<bare::prelude::Vec<_>>();
    let arg = args.first().copied().unwrap_or_default();
    if cli::base(arg) != name || !cli::locale() {
        cli::set_name(name);
        cli::original(&args);
    }
    cli::set_name(arg);
    run(&args)
}
