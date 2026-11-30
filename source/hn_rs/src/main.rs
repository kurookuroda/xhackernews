mod api;
mod cli;
mod models;
mod text;

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    cli::dispatch(&argv);
}
