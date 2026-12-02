fn main() -> std::io::Result<()> {
    backend::server::run(backend::server::DEFAULT_ADDR)
}
