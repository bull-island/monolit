/** Types mirroring the backend's OpenAPI spec (see ../../openapi.json). */
export type ItemId = number;

export interface Item {
  id: ItemId;
  name: string;
  quantity: number;
}
