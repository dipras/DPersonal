/**
 * The phone's file picker covers the browser, so the page counts as hidden while it is open. The rule that
 * shows the library whenever the page is hidden (App.tsx) must not take that for leaving the app.
 *
 * `beginPick` when the picker is opened; `endPick` when it closes (a choice, a cancel, or the page is back).
 * The mark also runs out after a few seconds: a browser that doesn't say when a picker was dismissed must not
 * leave it up, or leaving the app later would keep showing Private.
 */
const WINDOW_MS = 5000;
let since = 0;

export const beginPick = (now = Date.now()) => { since = now; };
export const endPick = () => { since = 0; };
export const isPicking = (now = Date.now()) => since > 0 && now - since < WINDOW_MS;
