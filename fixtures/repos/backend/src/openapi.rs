use crate::routes::{routes, Route};

pub const API_VERSION: &str = "1.0.0";

/// Render the OpenAPI document as JSON. `gen-openapi` prints this; consumers commit a copy.
pub fn spec() -> String {
    let paths: Vec<String> = routes().iter().map(path_entry).collect();
    format!(
        "{{\n  \"openapi\": \"3.0.3\",\n  \"info\": {{ \"title\": \"backend\", \"version\": \"{API_VERSION}\" }},\n  \"paths\": {{\n{}\n  }}\n}}\n",
        paths.join(",\n")
    )
}

fn path_entry(route: &Route) -> String {
    format!(
        "    \"{}\": {{ \"{}\": {{ \"operationId\": \"{}\", \"summary\": \"{}\", \"responses\": {{ \"200\": {{ \"description\": \"OK\" }} }} }} }}",
        route.path, route.method, route.operation_id, route.summary
    )
}
