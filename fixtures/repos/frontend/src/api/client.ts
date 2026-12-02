import type { Item } from "./types";

export const DEFAULT_BASE_URL = "http://127.0.0.1:8080";

export class ApiClient {
  constructor(private readonly baseUrl: string = DEFAULT_BASE_URL) {}

  async health(): Promise<string> {
    return this.get<string>("/health");
  }

  async listItems(): Promise<Item[]> {
    return this.get<Item[]>("/items");
  }

  private async get<T>(path: string): Promise<T> {
    const response = await fetch(`${this.baseUrl}${path}`);
    if (!response.ok) {
      throw new Error(`GET ${path} failed: ${response.status}`);
    }
    return (await response.json()) as T;
  }
}
