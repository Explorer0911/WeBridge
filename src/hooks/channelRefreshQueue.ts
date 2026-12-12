// One in-flight fetch, one merged waiting batch. No unbounded promise chain.
export type RefreshScope<T> = readonly T[] | undefined;
type Batch<T> = { full: boolean; ids: Set<T>; promise: Promise<void>; resolve: () => void; reject: (error: unknown) => void };

export function createRefreshQueue<T>(fetch: (scope: RefreshScope<T>) => Promise<void>) {
  let active = false;
  let queued: Batch<T> | undefined;

  const drain = async () => {
    if (active) return;
    active = true;
    try {
      while (queued) {
        const batch = queued;
        queued = undefined;
        try {
          await fetch(batch.full ? undefined : [...batch.ids]);
          batch.resolve();
        } catch (error) {
          batch.reject(error);
        }
      }
    } finally {
      active = false;
    }
  };

  return {
    request(scope?: RefreshScope<T>): Promise<void> {
      if (!queued) {
        let resolve!: () => void;
        let reject!: (error: unknown) => void;
        const promise = new Promise<void>((yes, no) => { resolve = yes; reject = no; });
        queued = { full: false, ids: new Set(), promise, resolve, reject };
      }
      if (!scope) {
        queued.full = true;
        queued.ids.clear();
      } else if (!queued.full) {
        for (const id of scope) queued.ids.add(id);
      }
      const promise = queued.promise;
      void drain();
      return promise;
    },
  };
}

export function classifyRevision(previous: number | undefined, next: number): "ignore" | "partial" | "full" {
  if (!Number.isSafeInteger(next) || next < 1) return "full";
  if (previous === undefined) return "full";
  if (next === previous) return "ignore";
  return next === previous + 1 ? "partial" : "full";
}
