fn main() {
    std::process::exit(komga_plugin::compile_worker(std::env::args_os().skip(1)));
}
