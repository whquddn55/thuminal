import { expect, it } from "vitest";

import { newer } from "../src/version";

it("버전을 숫자로 견준다", () => {
  expect(newer("0.4.10", "0.4.9")).toBe(true);
  expect(newer("v0.5.0", "0.4.9")).toBe(true);
  expect(newer("0.4.0", "0.4.0")).toBe(false);
  expect(newer("0.3.9", "0.4.0")).toBe(false);
  // 읽지 못하면 업데이트하라고 하지 않는다
  expect(newer("0.4.1", null)).toBe(false);
  expect(newer("next", "0.4.0")).toBe(false);
});
