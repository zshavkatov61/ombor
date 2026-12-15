use clap::Parser;

fn main() -> anyhow::Result<()> {
    // Потоков Tokio по числу ядер; блокирующих (запросы к базе, пароли) с запасом к размеру пула.
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().max_blocking_threads(64).build()?;
    runtime.block_on(ombor::cli::run(ombor::cli::Cli::parse()))
}
