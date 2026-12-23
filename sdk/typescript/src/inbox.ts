// What waits for a page's handler, in order. One set of rules, the same as in a browser where the
// events wait to be sent (`docs/VIEW.md`, section 14, "What waits to be sent"):
//
// | What comes | What waits already | What becomes of it |
// |---|---|---|
// | a text input's value | an older value of the same input, and no submit carrying the input after it | takes its place, there: one report, the newest value, its edit count |
// | the rows a list needs | the rows the same list needed before | takes their place, there: one question, for where the user is now |
// | a timer's time | the same timer's time | takes its place, there: a page that is behind is called once |
// | anything else | anything | goes last; never merged, never dropped |
//
// A browser sends what it has folded; these rules hold for a client that did not, and for what
// comes with later requests while a handler runs.

import type { ViewEvent } from "./events.js";
import type { PageRequest } from "./live.js";

/** An event that waits: how many bytes it takes, and the request that brought it. */
export interface Queued {
  readonly event: ViewEvent;
  readonly bytes: number;
  readonly request: PageRequest;
}

/** The events that wait. */
export class Inbox {
  /** Each by its place: they wait in the order the places were first taken in. */
  private readonly places = new Map<number, Queued>();
  private next = 0;
  private held = 0;
  /** The place of each text input's value, while a newer one may take it. */
  private readonly values = new Map<number, number>();
  /** The place of the rows each list needs. */
  private readonly rows = new Map<number, number>();
  /** The place of the time of each timer, by the timer's number. */
  private readonly timers = new Map<number, number>();

  get length(): number {
    return this.places.size;
  }

  /** The bytes of all that waits. */
  get bytes(): number {
    return this.held;
  }

  /** Puts `q` where it waits: the one place the rules above are applied. */
  push(q: Queued): void {
    const { event } = q;
    let place: number | undefined;
    switch (event.event) {
      case "viewport":
        place = this.rows.get(event.node) ?? this.next;
        this.rows.set(event.node, place);
        break;
      case "value": {
        const waits = this.values.get(event.node);
        const older = waits === undefined ? undefined : this.places.get(waits)!.event;
        place = older?.event === "value" && older.edits < event.edits ? waits! : this.next;
        this.values.set(event.node, place);
        break;
      }
      case "timer":
        place = this.timers.get(event.timer) ?? this.next;
        this.timers.set(event.timer, place);
        break;
      case "submit":
        // A page that heard a newer value first would take the submit's older one for the newest.
        for (const f of event.fields) this.values.delete(f.node);
        break;
    }
    place ??= this.next;
    if (place === this.next) this.next += 1;
    this.held += q.bytes - (this.places.get(place)?.bytes ?? 0);
    this.places.set(place, q);
  }

  /** Takes the first. */
  shift(): Queued | undefined {
    for (const [place, q] of this.places) {
      this.places.delete(place);
      this.held -= q.bytes;
      const { event } = q;
      if (event.event === "timer") this.timers.delete(event.timer);
      else for (const known of [this.values, this.rows]) if (known.get(event.node) === place) known.delete(event.node);
      return q;
    }
    return undefined;
  }

  clear(): void {
    this.places.clear();
    this.values.clear();
    this.rows.clear();
    this.timers.clear();
    this.held = 0;
  }
}
