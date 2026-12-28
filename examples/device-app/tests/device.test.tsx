import { expect, open, test } from "nsh/test";

test(
  "the real backend records on this system",
  async () => {
    const app = await open("../App.tsx");
    await app.waitFor("id:finished", { timeout: 600000 });
    const lines = app.texts().filter((line) => line.startsWith("ok ") || line.startsWith("FAIL "));
    console.log(lines.join("\n"));
    expect(lines.filter((line) => line.startsWith("FAIL "))).toEqual([]);
    expect(app.texts("id:finished")).toEqual(["finished, 0 failed"]);
    expect(lines.length).toBeGreaterThan(5);
  },
  660000,
);
