import { ApiClient } from "./api/client";
import type { Item } from "./api/types";

export function formatItem(item: Item): string {
  const stock = item.quantity > 0 ? `${item.quantity} in stock` : "out of stock";
  return `${item.name} (${stock})`;
}

export const renderItems = async (client: ApiClient): Promise<string> => {
  const items = await client.listItems();
  return items.map(formatItem).join("\n");
};
