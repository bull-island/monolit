use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};

use crate::routes;

pub const DEFAULT_ADDR: &str = "127.0.0.1:8080";

/// Serve requests until the process is stopped.
pub fn run(addr: &str) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr)?;
    for stream in listener.incoming() {
        handle(stream?)?;
    }
    Ok(())
}

fn handle(mut stream: TcpStream) -> std::io::Result<()> {
    let mut request_line = String::new();
    BufReader::new(&stream).read_line(&mut request_line)?;
    let path = request_line.split_whitespace().nth(1).unwrap_or("/");
    let (status, body) = respond(path);
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

/// Map a request path to a status line and JSON body.
pub fn respond(path: &str) -> (&'static str, String) {
    match path {
        "/health" => ("200 OK", format!("\"{}\"", routes::health())),
        "/items" => ("200 OK", items_json()),
        _ => ("404 Not Found", "\"not found\"".to_string()),
    }
}

fn items_json() -> String {
    let items: Vec<String> = routes::list_items()
        .iter()
        .map(|item| {
            format!(
                "{{\"id\":{},\"name\":\"{}\",\"quantity\":{}}}",
                item.id.0, item.name, item.quantity
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}
