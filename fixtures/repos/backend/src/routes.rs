use shared_lib::{validate_name, Item};

/// One HTTP route exposed by the backend.
pub struct Route {
    pub method: &'static str,
    pub path: &'static str,
    pub operation_id: &'static str,
    pub summary: &'static str,
}

/// Every route the server exposes. The OpenAPI spec is generated from this list.
pub fn routes() -> Vec<Route> {
    vec![
        Route {
            method: "get",
            path: "/health",
            operation_id: "health",
            summary: "Liveness probe",
        },
        Route {
            method: "get",
            path: "/items",
            operation_id: "listItems",
            summary: "List all stock items",
        },
    ]
}

pub fn health() -> &'static str {
    "ok"
}

pub fn list_items() -> Vec<Item> {
    seed_items()
        .into_iter()
        .filter(|item| validate_name(&item.name).is_ok())
        .collect()
}

fn seed_items() -> Vec<Item> {
    vec![Item::new(1, "widget", 12), Item::new(2, "gadget", 0)]
}
