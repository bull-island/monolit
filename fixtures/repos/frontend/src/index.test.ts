import { expect, test } from "bun:test";
import { formatItem } from "./index";

test("formats an out-of-stock item", () => {
  expect(formatItem({ id: 2, name: "gadget", quantity: 0 })).toBe("gadget (out of stock)");
});
