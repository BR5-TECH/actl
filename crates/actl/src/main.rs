use clap::Parser;

fn main() {
    let cli = actl::args::Cli::parse();
    let runtime = tokio::runtime::Runtime::new().expect("the async runtime starts");
    let code = runtime.block_on(actl::run(cli));
    // This ends the processes of agents that are left. A blocked read of the
    // standard input must not keep the program alive.
    runtime.shutdown_timeout(std::time::Duration::from_millis(200));
    std::process::exit(code.into());
}
