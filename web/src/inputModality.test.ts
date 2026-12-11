// @vitest-environment jsdom
/**
 * The input modality watcher: whether the last thing the person did was press a key (not a
 * modifier alone) or press a pointer. Every case drives the real events - `keydown` and
 * `pointerdown` on the document, the way the browser hands them over - and reads the answer back
 * the way the player's handlers read it.
 *
 * @module inputModality.test
 */
import { fireEvent } from '@testing-library/dom'
import { afterEach, describe, expect, it } from 'vitest'
import { lastInputWasKeyboard, setInputModalityForTest, watchInputModality } from './inputModality'

afterEach(() => {
  setInputModalityForTest(false)
})

describe('the input modality', () => {
  it('a_key_press_means_keyboard', () => {
    const stop = watchInputModality()
    try {
      expect(lastInputWasKeyboard(), 'the answer before any input is not false').toBe(false)
      fireEvent.keyDown(document.body, { key: 'a' })
      expect(lastInputWasKeyboard(), 'a key press did not mean keyboard').toBe(true)
    } finally {
      stop()
    }
  })

  it('a_pointer_press_means_pointer', () => {
    const stop = watchInputModality()
    try {
      fireEvent.keyDown(document.body, { key: 'a' })
      expect(lastInputWasKeyboard(), 'the key press did not mean keyboard').toBe(true)
      fireEvent.pointerDown(document.body)
      expect(lastInputWasKeyboard(), 'a pointer press did not mean pointer').toBe(false)
    } finally {
      stop()
    }
  })

  it('a_modifier_alone_changes_nothing', () => {
    const stop = watchInputModality()
    try {
      for (const key of ['Shift', 'Control', 'Alt', 'Meta']) {
        fireEvent.keyDown(document.body, { key })
        expect(lastInputWasKeyboard(), `${key} alone changed the answer away from false`).toBe(false)
      }
      fireEvent.keyDown(document.body, { key: 'a' })
      expect(lastInputWasKeyboard(), 'the key press did not mean keyboard').toBe(true)
      for (const key of ['Shift', 'Control', 'Alt', 'Meta']) {
        fireEvent.keyDown(document.body, { key })
        expect(lastInputWasKeyboard(), `${key} alone changed the answer away from true`).toBe(true)
      }
    } finally {
      stop()
    }
  })

  it('the_answer_is_ready_for_the_same_key_press', () => {
    const stop = watchInputModality()
    try {
      const host = document.createElement('div')
      const child = document.createElement('button')
      host.appendChild(child)
      document.body.appendChild(host)
      const seen: boolean[] = []
      // The bubble-phase listener on the child element: the document's capture listener has
      // already run for this very key press, so the answer is ready when the child reads it -
      // the very first arrow press on a remote navigates.
      child.addEventListener('keydown', () => {
        seen.push(lastInputWasKeyboard())
      })
      fireEvent.keyDown(child, { key: 'ArrowRight' })
      expect(seen, 'the answer was not ready for the same key press').toEqual([true])
      host.remove()
    } finally {
      stop()
    }
  })
})