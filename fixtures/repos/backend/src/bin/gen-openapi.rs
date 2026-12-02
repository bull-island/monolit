//! Prints the OpenAPI spec. Usage: `cargo run --bin gen-openapi > openapi.json`.

fn main() {
    print!("{}", backend::openapi::spec());
}
