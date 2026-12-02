import json
from typing import Any
from urllib.request import urlopen

from py_client.models import Item

DEFAULT_BASE_URL = "http://127.0.0.1:8080"


class Client:
    """Client for the backend API (see ../../openapi.json)."""

    def __init__(self, base_url: str = DEFAULT_BASE_URL) -> None:
        self._base_url = base_url.rstrip("/")

    def health(self) -> str:
        return self._get("/health")

    def list_items(self) -> list[Item]:
        return [Item(**raw) for raw in self._get("/items")]

    def _get(self, path: str) -> Any:
        with urlopen(f"{self._base_url}{path}") as response:
            return json.load(response)


def parse_items(payload: str) -> list[Item]:
    """Decode the JSON body of `GET /items`."""
    return [Item(**raw) for raw in json.loads(payload)]
