/**
 * Whether the person is driving the page with keys or with a pointer, and what the player's
 * arrows mean because of it: the arrows keep their shortcut meaning (seek, volume) for a person
 * using a mouse, and they walk the player's controls for one driving with keys - a TV remote has
 * a D-pad and OK, no Tab.
 *
 * The watcher listens on `document` in the capture phase, so the answer is already updated when
 * any handler the page itself put on the event runs, the player's own `keydown` included: the
 * very first arrow press on a remote navigates. A `keydown` whose key is a modifier alone
 * (`Shift`, `Control`, `Alt`, `Meta`) is not input of its own: it changes nothing, because a
 * person holding Shift to reach a capital is still driving the way they were.
 *
 * @module inputModality
 */

/** The keys that are a modifier pressed alone, not input of their own. */
const MODIFIER_KEYS = new Set(['Shift', 'Control', 'Alt', 'Meta'])

/** The answer itself: true after a key press, false after a pointer press and before any input. */
let lastInput = false
/** The stop function of the one watching pair of listeners, null while nobody watches. */
let stopWatching: (() => void) | null = null

/** True when the last thing the person did was press a key (not a modifier alone); false after a pointer press. */
export function lastInputWasKeyboard(): boolean {
  return lastInput
}

/** Starts listening (document, capture phase: `keydown`, `pointerdown`). Safe to call twice. Returns the stop function. */
export function watchInputModality(): () => void {
  if (stopWatching !== null) return stopWatching
  const onKeyDown = (event: KeyboardEvent): void => {
    if (!MODIFIER_KEYS.has(event.key)) lastInput = true
  }
  const onPointerDown = (): void => {
    lastInput = false
  }
  document.addEventListener('keydown', onKeyDown, true)
  document.addEventListener('pointerdown', onPointerDown, true)
  const stop = (): void => {
    document.removeEventListener('keydown', onKeyDown, true)
    document.removeEventListener('pointerdown', onPointerDown, true)
    stopWatching = null
  }
  stopWatching = stop
  return stop
}

/** For tests: set the answer directly. */
export function setInputModalityForTest(keyboard: boolean): void {
  lastInput = keyboard
}