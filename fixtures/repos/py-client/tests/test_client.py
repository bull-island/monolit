from py_client.client import parse_items


def test_parse_items() -> None:
    items = parse_items('[{"id": 1, "name": "widget", "quantity": 12}]')
    assert items[0].name == "widget"
    assert items[0].in_stock
