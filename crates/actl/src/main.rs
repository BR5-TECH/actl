use clap::Parser;

fn main() {
    let cli = actl::args::Cli::parse();
    let runtime = tokio::runtime::Runtime::new().expect("the async runtime starts");
    let code = runtime.block_on(actl::run(cli));
    // A blocked read of the standard input must not keep the process alive.
    runtime.shutdown_background();
    std::process::exit(code.into());
}
