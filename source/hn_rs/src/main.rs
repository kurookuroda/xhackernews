mod api;
mod cli;
mod md;
mod models;
mod text;
mod translate;

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    cli::dispatch(&argv);
}
