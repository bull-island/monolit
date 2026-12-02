/// Identifier of an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemId(pub u64);

/// A stock item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: ItemId,
    pub name: String,
    pub quantity: u32,
}

impl Item {
    pub fn new(id: u64, name: &str, quantity: u32) -> Self {
        Self {
            id: ItemId(id),
            name: name.to_string(),
            quantity,
        }
    }

    pub fn is_in_stock(&self) -> bool {
        self.quantity > 0
    }
}
