// The one clock of the pages a site runs: every expiry and time bound is read from it, so a
// test turns time by hand.

/** Time that only goes forward, in milliseconds from some start, and calls made when it gets somewhere. */
export interface Clock {
  now(): number;
  /** Calls `f` once, `ms` from now; the function returned calls it off. */
  after(ms: number, f: () => void): () => void;
}

/** The system's monotonic clock. Its timers do not keep the process running. */
export const systemClock: Clock = {
  now: () => performance.now(),
  after: (ms, f) => {
    const timer = setTimeout(f, ms);
    timer.unref();
    return () => clearTimeout(timer);
  },
};

/** A clock that stands still until it is told to go on, for tests. */
export class ManualClock implements Clock {
  private time = 0;
  private timers: { readonly at: number; readonly f: () => void }[] = [];

  now(): number {
    return this.time;
  }

  after(ms: number, f: () => void): () => void {
    const timer = { at: this.time + ms, f };
    this.timers.push(timer);
    return () => {
      this.timers = this.timers.filter((t) => t !== timer);
    };
  }

  /** Goes `ms` further, making the calls that fall due in their order. */
  advance(ms: number): void {
    const end = this.time + ms;
    for (;;) {
      const next = this.timers.filter((t) => t.at <= end).sort((a, b) => a.at - b.at)[0];
      if (next === undefined) break;
      this.timers = this.timers.filter((t) => t !== next);
      this.time = Math.max(this.time, next.at);
      next.f();
    }
    this.time = end;
  }
}
