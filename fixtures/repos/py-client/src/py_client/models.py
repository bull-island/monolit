from dataclasses import dataclass


@dataclass(frozen=True)
class Item:
    """A stock item, mirroring the backend's `Item` schema."""

    id: int
    name: str
    quantity: int

    @property
    def in_stock(self) -> bool:
        return self.quantity > 0
