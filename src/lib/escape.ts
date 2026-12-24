// Whom an Escape is for. Several things listen to it on the window at once: a
// panel over the mixer, a dialog over that, and another dialog over both. No
// DOM of its own and no React here: tested by node.

/** Where Escape has a meaning of its own: giving up what was typed, closing the theme editor. */
const OWN = "input, textarea, select, .theme-editor";

/** Whether an Escape pressed at `target` is for `box`, a dialog or a panel of
 * the main window. `dialogs`: the open ones, the one on top last. */
export function escapeIsFor(box: Element | null, target: EventTarget | null, dialogs: ArrayLike<Element>): boolean {
  if (!box) return false;
  if (dialogs.length) return dialogs[dialogs.length - 1].contains(box);
  const own = (target as Element | null)?.closest?.(OWN);
  return !own || box.contains(own);
}
