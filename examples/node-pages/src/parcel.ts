// A page that changes by itself: where the parcel of an order is, for as long as somebody looks.
// Whoever moves it on, a button here or the clock, every open page that shows it says so, with
// no event of its user. It is the page of the orders example of the same address.

import { box, button, heading, LoadError, livePage, px, text } from "../../../sdk/typescript/dist/src/index.js";

/** How far a parcel can be. It only moves on. */
const STEPS = ["Waiting to be packed.", "Packed.", "On its way.", "Delivered."] as const;
const LAST = STEPS.length - 1;

/** An order's parcel: how far it is, and who is to hear when it moves. */
interface Parcel {
  step: number;
  readonly listeners: Set<() => void>;
}

/** The highest number of an order whose parcel is followed. Asking for a parcel makes it, so this bounds how many there are. */
const MAX_PARCEL = 999;
const parcels = new Map<number, Parcel>();

function parcelOf(id: number): Parcel {
  let parcel = parcels.get(id);
  if (parcel === undefined) {
    parcel = { step: 0, listeners: new Set() };
    parcels.set(id, parcel);
  }
  return parcel;
}

/** Moves a parcel one step on, unless it is delivered, and gives how far it is then. */
function moveOn(parcel: Parcel): number {
  if (parcel.step < LAST) {
    parcel.step += 1;
    for (const moved of parcel.listeners) moved();
  }
  return parcel.step;
}

/** Moves on every parcel somebody looks at: what the people who pack and carry them would do. */
export function moveWatchedParcels(): void {
  for (const parcel of parcels.values()) {
    if (parcel.listeners.size > 0) moveOn(parcel);
  }
}

interface Shown {
  readonly id: number;
  readonly step: number;
}

export const parcel = livePage<Shown>({
  route: "/orders/{id}/parcel",
  start: ({ param }) => {
    const id = Number(param("id"));
    if (!Number.isInteger(id) || id < 1 || id > MAX_PARCEL) throw new LoadError(404, `there is no order ${param("id")}`);
    return { id, step: parcelOf(id).step };
  },
  watch: {
    start: ({ state, wake, done }) => {
      const parcel = parcelOf(state.id);
      const moved = () => {
        wake();
        // Nothing comes after the last step.
        if (parcel.step === LAST) done();
      };
      parcel.listeners.add(moved);
      moved();
      return () => parcel.listeners.delete(moved);
    },
    changed: (s) => ({ ...s, step: parcelOf(s.id).step }),
  },
  render: ({ id, step }) =>
    box(
      { key: "parcel", flow: "column", padding_top: px(16), padding_right: px(16), padding_bottom: px(16), padding_left: px(16), gap: px(8) },
      heading({ key: "title", heading_level: 1 }, text(`The parcel of order #${id}`)),
      box({ key: "step" }, text(STEPS[step] ?? "")),
      button({ key: "move", clickable: true, role: "button", ...(step === LAST ? { disabled: true } : {}) }, text("Move it on")),
    ),
  on: {
    click: {
      move: (s) => ({ ...s, step: moveOn(parcelOf(s.id)) }),
    },
  },
});
