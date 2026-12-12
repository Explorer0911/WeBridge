import { describe, expect, it } from "vitest";
import { classifyRevision, createRefreshQueue, type RefreshScope } from "../hooks/channelRefreshQueue";

describe("bounded channel refresh scheduler", () => {
  it("merges 1000 notifications during one blocked query into a single following batch", async () => {
    const scopes: RefreshScope<string>[] = [];
    const releases: (() => void)[] = [];
    const queue = createRefreshQueue<string>((scope) => {
      scopes.push(scope);
      return new Promise<void>((resolve) => releases.push(resolve));
    });
    const first = queue.request(["web"]);
    const pending = Array.from({ length: 1000 }, (_, i) => queue.request([i % 2 ? "studio" : "gpt"]));
    expect(scopes).toEqual([["web"]]);
    expect(new Set(pending).size).toBe(1);
    releases.shift()!();
    await first;
    expect(scopes).toEqual([["web"], ["gpt", "studio"]]);
    releases.shift()!();
    await Promise.all(pending);
    expect(scopes.length).toBe(2);
  });
  it("full reconciliation dominates partial requests and continues after failure", async () => {
    const scopes: RefreshScope<string>[] = [];
    const controls: { resolve: () => void; reject: (reason: unknown) => void }[] = [];
    const queue = createRefreshQueue<string>((scope) => {
      scopes.push(scope);
      return new Promise<void>((resolve, reject) => controls.push({ resolve, reject }));
    });
    const first = queue.request(["web"]);
    const caught = expect(first).rejects.toThrow("temporary");
    const pending = queue.request(["gpt"]);
    expect(queue.request()).toBe(pending);
    expect(queue.request(["deepseek"])).toBe(pending);
    controls.shift()!.reject(new Error("temporary"));
    await caught;
    expect(scopes).toEqual([["web"], undefined]);
    controls.shift()!.resolve();
    await pending;
  });
  it("requires full repair for lost or reordered notifications", () => {
    expect(classifyRevision(undefined, 4)).toBe("full");
    expect(classifyRevision(4, 5)).toBe("partial");
    expect(classifyRevision(5, 5)).toBe("ignore");
    expect(classifyRevision(5, 7)).toBe("full");
    expect(classifyRevision(7, 6)).toBe("full");
    expect(classifyRevision(7, NaN)).toBe("full");
  });
});
