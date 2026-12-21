mod args;
mod backend;
mod clock;
mod config;
mod detect;
mod fmt;
mod host;
mod model;
mod probe;
mod procs;

fn main() {
    let _ = backend::load(&[model::Vendor::Nvidia]);
}
