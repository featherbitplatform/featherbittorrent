/**
 * Whether the person is driving the page with keys or with a pointer, and what the player's
 * arrows mean because of it: a person using a mouse keeps the seek and volume shortcuts, and a
 * person driving with keys - a TV remote's D-pad, or a keyboard - walks the player's controls.
 *
 * The answer starts TRUE: a TV remote never presses a pointer, so it is in key navigation from
 * the first press. A `pointerdown` sets it FALSE - the mouse is in use, and the arrows after a
 * click stay the shortcuts they were, right after the click. A `keydown` of `Tab` sets it TRUE
 * again: Tab is the keyboard's own walking key. No other key changes it - arrows, Enter, Space
 * and letters are input the player answers, not a claim on how the arrows mean.
 *
 * The watcher listens on `document` in the capture phase, so the answer is already updated when
 * any handler the page itself put on the event runs, the player's own `keydown` included: the
 * very first arrow press on a remote navigates, and the very first Tab is already keyboard.
 *
 * @module inputModality
 */

/** The answer itself: true until a pointer press, true again after a Tab. */
let lastInput = true
/** The stop function of the one watching pair of listeners, null while nobody watches. */
let stopWatching: (() => void) | null = null

/** True when the person is driving with keys (the default, and again after Tab); false after a pointer press. */
export function lastInputWasKeyboard(): boolean {
  return lastInput
}

/** Starts listening (document, capture phase: `keydown` of Tab, `pointerdown`). Safe to call twice. Returns the stop function. */
export function watchInputModality(): () => void {
  if (stopWatching !== null) return stopWatching
  const onKeyDown = (event: KeyboardEvent): void => {
    if (event.key === 'Tab') lastInput = true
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